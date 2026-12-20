import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { chmodSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import test from 'node:test';

const root = fileURLToPath(new URL('../', import.meta.url));
const read = path => readFileSync(join(root, path), 'utf8');
const verify = join(root, 'scripts/native-cli/verify.mjs');
const ci = read('.github/workflows/ci.yml');
const platform = read('.github/workflows/ci-platform.yml');

function job(workflow, id) {
  const jobs = [...workflow.matchAll(/^  ([\w-]+):\n([\s\S]*?)(?=^  [\w-]+:\s*$|(?![\s\S]))/gm)];
  const match = jobs.find(([, name]) => name === id);
  assert.ok(match, `Missing workflow job ${id}`);
  return match[2];
}

const env = { ...process.env, PEER_BROWSER_EXECUTABLE: '/fixture/chrome', PEER_NATIVE_REUSE_RELEASE_BINARIES: '0' };
const phases = execFileSync(process.execPath, [verify, '--list-phases'], { encoding: 'utf8' }).trim().split('\n');
const plan = (args, extraEnv = {}) => execFileSync(process.execPath, [verify, '--dry-run', ...args], {
  env: { ...env, ...extraEnv }, encoding: 'utf8',
}).trim().split('\n').map(line => JSON.parse(line));
const all = plan([]);
const planByPhase = Object.fromEntries(phases.filter(phase => phase !== 'all')
  .map(phase => [phase, plan(['--phase', phase])]));
const cargoTests = steps => steps.filter(({ command, args }) => command === 'cargo' && args[0] === 'test');
const packages = ({ args }) => args.flatMap((arg, i) => arg === '-p' ? [args[i + 1]] : []);

test('every workspace member has exactly one all-targets and one doctest shard', () => {
  const members = read('Cargo.toml').match(/^members\s*=\s*\[([\s\S]*?)\]/m);
  assert.ok(members, 'Cargo workspace members are missing');
  const memberPaths = [...members[1].matchAll(/"([^"]+)"/g)].map(([, path]) => path);
  assert.ok(memberPaths.length > 0, 'Cargo workspace is empty');
  const workspacePackages = memberPaths.map(path => read(`${path}/Cargo.toml`).match(/^name\s*=\s*"([^"]+)"/m)[1]).sort();
  const shardJob = job(platform, 'native-rust-tests');
  const matrix = shardJob.match(/^        phase: \[([^\]]+)\]$/m)[1].split(', ');
  assert.deepEqual(matrix.sort(), phases.filter(phase => phase.startsWith('rust-')).sort());
  assert.match(shardJob, /fail-fast: false/);
  assert.match(shardJob, /if: inputs\.rust \|\| inputs\.l2/);
  assert.doesNotMatch(shardJob, /^    needs:/m);
  assert.ok(shardJob.includes('verify.mjs --phase "$NATIVE_PHASE"'));
  for (const selector of ['--all-targets', '--doc']) {
    const tests = matrix.flatMap(phase => cargoTests(planByPhase[phase]).filter(({ args }) => args.includes(selector)));
    assert.equal(tests.length, matrix.length, selector);
    assert.deepEqual(tests.flatMap(packages).sort(), workspacePackages, selector);
    assert.ok(tests.every(({ args, env }) => args.includes('--locked') && env.NO_PROXY === '*'));
    const defaults = cargoTests(all).filter(({ args }) => args.includes(selector));
    assert.equal(defaults.length, 1);
    assert.ok(defaults[0].args.includes('--workspace'));
  }
  assert.deepEqual(plan(['--phase', 'all']), all);
});

const vaultExample = ({ command, args }) => command === 'cargo' && args[0] === 'build' && args.includes('vault-fixture');
const evidenceReader = ({ command, args }) => command === 'node' && args[0] === 'scripts/native-cli/verify-evidence.mjs';

test('the RPC shard runs the ADR 151 broadcast benchmark once in isolation', () => {
  const benchmark = 'bot_bus::tests::adr151_p01_p02';
  const steps = cargoTests(planByPhase['rust-integration-rpc']);
  assert.deepEqual(steps.filter(step => step.args.includes(benchmark)).map(step => step.args), [
    ['test', '--locked', '-p', 'peer-project-agent', '--lib', '--features', 'peer-project-agent/test-fixtures',
      benchmark, '--', '--exact', '--nocapture', '--test-threads=1'],
    ['test', '--locked', '-p', 'peer-core-rpc', '-p', 'peer-project-agent', '--all-targets',
      '--features', 'peer-project-agent/test-fixtures', '--', '--skip', benchmark],
  ]);
});

test('phase union matches the default contract and PTY command inventory', () => {
  const nonTestCommands = steps => steps
    .filter(step => !cargoTests([step]).length && !vaultExample(step))
    .map(step => JSON.stringify(step)).sort();
  const shards = Object.values(planByPhase).flat();
  assert.deepEqual(nonTestCommands(shards), nonTestCommands(all));
  assert.equal(shards.filter(vaultExample).length, 4, 'Contracts, Runtime, CLI, and RPC each need a local vault fixture');
  assert.equal(shards.filter(evidenceReader).length, 1, 'CLI receipts must be read on the producing shard');
  const contracts = planByPhase['contracts-and-pty'];
  assert.deepEqual(contracts.filter(({ command }) => command === 'python3').map(({ args }) => args[0]), [
    'scripts/native-cli/pty_checks.py',
    'scripts/native-cli/resume_pty.py',
    'scripts/native-cli/tui_e2e_pty.py',
    'scripts/native-cli/browser_approval_pty.py',
    'scripts/native-cli/browser_attach_pty.py',
  ]);
  const browserAttach = ({ args }) => args.includes('scripts/native-cli/browser_attach_pty.py');
  assert.deepEqual(plan(['--phase', 'contracts-and-pty'], { PEER_BROWSER_EXECUTABLE: '' }),
    contracts.filter(step => !browserAttach(step)));
  assert.ok(contracts.some(({ command, args }) => command === 'cargo' && args.join(' ') === 'fmt --all --check'));
  assert.ok(contracts.some(({ command, args }) => command === 'cargo' && args[0] === 'clippy' && args.slice(-2).join(' ') === '-D warnings'));
  assert.ok(contracts.some(({ args }) => args.includes('scripts/native-cli/check-boundaries.mjs')));
});

test('CLI fixture, Rust evidence producers, and native receipt checks run in dependency order', () => {
  const cli = planByPhase['rust-integration-cli'];
  const [testStep] = cargoTests(cli);
  const sourceIndex = cli.indexOf(testStep);
  assert.deepEqual(packages(testStep), ['peer-cli']);
  assert.equal(testStep.env.PEER_NATIVE_P3_EVIDENCE_ROOT, join(testStep.env.PEER_NATIVE_TEST_BINARY, '..', 'episodes'));
  const fixtureIndex = cli.findIndex(({ args }) => args.includes('--bins'));
  assert.ok(cli.findIndex(vaultExample) >= 0 && cli.findIndex(vaultExample) < sourceIndex);
  assert.ok(fixtureIndex >= 0 && fixtureIndex < sourceIndex);
  assert.deepEqual(cli.slice(fixtureIndex + 1, sourceIndex).map(({ args }) => args[0]), [
    'scripts/native-cli/shell-contracts.ts', 'scripts/native-cli/session-shell-contracts.ts',
  ]);
  for (const consumer of cli.slice(fixtureIndex + 1, sourceIndex)) {
    assert.equal(consumer.env.PEER_NATIVE_TEST_BINARY, testStep.env.PEER_NATIVE_TEST_BINARY);
  }
  for (const steps of [cli, all]) {
    const producer = steps.findIndex(step => step.args[0] === 'test' && step.args.includes('--all-targets'));
    assert.ok(producer >= 0 && steps[producer].args.includes('peer-cli/test-fixtures,peer-store/test-fixtures'));
    assert.ok(evidenceReader(steps[producer + 1]));
    assert.equal(steps[producer + 1].args[1], steps[producer].env.PEER_NATIVE_P3_EVIDENCE_ROOT);
    assert.ok(steps[producer + 2].args.includes('--doc'));
  }
  const unit = planByPhase['rust-unit'];
  assert.ok(unit.some(vaultExample) && unit.findIndex(vaultExample) < unit.indexOf(cargoTests(unit)[0]));
  const rpc = planByPhase['rust-integration-rpc'];
  assert.ok(rpc.some(vaultExample) && rpc.findIndex(vaultExample) < rpc.indexOf(cargoTests(rpc)[0]));
});

test('Release reuse suppresses both Release builds while retaining all consumers', () => {
  const contracts = planByPhase['contracts-and-pty'];
  const releaseBuild = ({ command, args }) => command === 'cargo' && args[0] === 'build' && args.includes('--release');
  assert.equal(contracts.filter(releaseBuild).length, 2);
  assert.deepEqual(plan(['--phase=contracts-and-pty'], { PEER_NATIVE_REUSE_RELEASE_BINARIES: '1' }),
    contracts.filter(step => !releaseBuild(step)));
});

test('Release reuse validates all three executable files before calling a verifier', { skip: process.platform === 'win32' }, t => {
  const fixture = mkdtempSync(join(tmpdir(), 'peer-ci-coverage-'));
  t.after(() => rmSync(fixture, { recursive: true, force: true }));
  mkdirSync(join(fixture, 'scripts/native-cli'), { recursive: true });
  mkdirSync(join(fixture, 'target/release/examples'), { recursive: true });
  copyFileSync(verify, join(fixture, 'scripts/native-cli/verify.mjs'));
  // Exit at the first command. These checks exercise the real preflight and
  // avoid starting the full suite with synthetic binaries.
  writeFileSync(join(fixture, 'scripts/native-cli/run-verification-command.mjs'),
    'export function runVerificationCommand() { return 73; }\n');
  const run = () => spawnSync(process.execPath, [
    join(fixture, 'scripts/native-cli/verify.mjs'), '--phase', 'contracts-and-pty', join(fixture, 'evidence'),
  ], { encoding: 'utf8', env: { ...env, PEER_NATIVE_REUSE_RELEASE_BINARIES: '1' } });
  for (const name of ['peer-native', 'peer-credential-helper', 'examples/terminal-lifecycle']) {
    const file = join(fixture, 'target/release', name);
    assert.match(run().stderr, new RegExp(`Missing prebuilt Release file: .*target/release/${name}`));
    writeFileSync(file, '', { mode: 0o755 });
  }
  const terminal = join(fixture, 'target/release/examples/terminal-lifecycle');
  chmodSync(terminal, 0o644);
  assert.match(run().stderr, /EACCES.*terminal-lifecycle/);
  chmodSync(terminal, 0o755);
  const result = run();
  assert.equal(result.status, 73, result.stderr);
  assert.match(result.stdout, /Using prebuilt Release binaries/);
});

test('invalid phase arguments fail before touching output', t => {
  const temporary = mkdtempSync(join(tmpdir(), 'peer-ci-coverage-'));
  t.after(() => rmSync(temporary, { recursive: true, force: true }));
  const output = join(temporary, 'evidence');
  const result = spawnSync(process.execPath, [verify, '--phase', 'missing', output], { encoding: 'utf8' });
  assert.notEqual(result.status, 0);
  assert.match(result.stderr, /Unknown phase missing/);
  assert.equal(existsSync(output), false);
});

test('CI keeps stable check names and pinned Rust on each platform', () => {
  for (const [id, name, needs] of [
    ['ci-macos-14', 'ci-macos-14', 'changes, docs-check, macos'],
    ['ci-ubuntu-latest', 'ci-ubuntu-latest', 'changes, docs-check, ubuntu'],
    ['windows-rust', 'ci-windows-rust', 'changes, windows-rust-tests, windows-release-and-g08, windows-nsh-desktop'],
  ]) {
    const aggregate = job(ci, id);
    assert.ok(aggregate.includes(`name: ${name}\n`));
    assert.ok(aggregate.includes(`needs: [${needs}]\n`));
    assert.ok(aggregate.includes('if: always()'));
    assert.ok(aggregate.includes('toJSON(needs.*.result)'));
    assert.ok(aggregate.includes('length > 0 and all(.[]; . == "success" or . == "skipped")'));
  }
  assert.match(job(ci, 'docs-check'), /node --test scripts\/ci-native-coverage\.test\.mjs/);
  assert.match(job(ci, 'changes'), /node scripts\/ci-changes\.mjs/);
  const installs = [...(ci + platform).matchAll(/uses: dtolnay\/rust-toolchain@(\S+)\n\s+with:\n\s+toolchain: '(\d+\.\d+\.\d+)'/g)];
  assert.equal(installs.length, (ci + platform).match(/uses: dtolnay\/rust-toolchain@/g).length);
  assert.ok(installs.length >= 7);
  assert.equal(new Set(installs.map(([, action]) => action)).size, 1);
  assert.ok(installs.every(([, action, version]) => /^[0-9a-f]{40}$/.test(action) && version === '1.100.1'));
});

test('workspace-prep, pure-Rust NSH desktop gates, and Rust-only fallback stay wired without Electron', () => {
  assert.doesNotMatch(ci + platform, /electron-builder|playwright|smoke:bots|apps\/desktop\//);
  const prep = job(platform, 'workspace-prep');
  const nshDesktop = job(platform, 'nsh-desktop');
  const contracts = job(platform, 'native-contracts-and-pty');
  const prepRoute = 'inputs.ts || inputs.desktop || inputs.l2';
  const binaries = 'ci-core-binaries-${{ inputs.os }}';
  assert.ok(prep.includes(`if: ${prepRoute}\n`));
  assert.ok(prep.includes(`name: ${binaries}\n`));
  assert.ok(prep.includes('cargo build --locked --release -p peer-cli -p peer-credential-helper --bins --examples'));
  assert.match(prep, /core-binaries\.tar.*target\/release\/\{peer-native,peer-credential-helper,examples\/terminal-lifecycle,examples\/bot-history-fixture\} target\/debug\/examples\/vault-fixture/);
  assert.ok(nshDesktop.includes('if: inputs.desktop || inputs.l2\n'));
  for (const gate of [
    'check-nsh-ui-conventions.py',
    'sbom_audit.py',
    'private_api.py',
    'contrast.py',
    'package-desktop-nsh.test.mjs',
    'generate-nsh-update-manifests.test.mjs',
    'cargo test --manifest-path apps/desktop-nsh/Cargo.toml --locked',
  ]) assert.ok(nshDesktop.includes(gate), gate);
  assert.ok(contracts.includes('needs: workspace-prep'));
  assert.ok(contracts.includes("always() && (inputs.rust || inputs.l2) && needs.workspace-prep.result != 'failure' && needs.workspace-prep.result != 'cancelled'"));
  assert.ok(contracts.includes(`if: ${prepRoute}\n        with:\n          name: ${binaries}\n`));
  assert.ok(contracts.includes('tar -xf "$RUNNER_TEMP/core-binaries.tar"'));
  assert.ok(contracts.includes(`PEER_NATIVE_REUSE_RELEASE_BINARIES: \${{ (${prepRoute}) && '1' || '0' }}`));
  assert.match(contracts, /components: rustfmt, clippy/);
  assert.match(contracts, /run-properties\.py fixed/);
  assert.match(contracts, /node scripts\/adr140-rc46-fixture\.mjs/);
  const ciNode = read('.github/actions/ci-node/action.yml');
  assert.ok(ciNode.includes('pattern: ci-*-${{ inputs.platform-build }}'));
  assert.ok(ciNode.includes('tar -xf "$RUNNER_TEMP/core-binaries.tar"'));
  const jsTests = job(platform, 'js-tests');
  assert.ok(jsTests.includes('needs: workspace-prep'));
  assert.ok(jsTests.includes('platform-build: ${{ inputs.os }}'));
});

test('Windows runs the original debug gates, Release gates, and pure-Rust NSH desktop via distinct caches', () => {
  const tests = job(ci, 'windows-rust-tests');
  const release = job(ci, 'windows-release-and-g08');
  const winNsh = job(ci, 'windows-nsh-desktop');
  for (const worker of [tests, release]) {
    assert.ok(worker.includes('needs: changes\n'));
    assert.ok(worker.includes("if: needs.changes.outputs.l2_full == 'true' || needs.changes.outputs.rust == 'true'"));
    assert.ok(worker.includes('runs-on: windows-latest'));
    assert.ok(worker.includes('ref: ${{ needs.changes.outputs.sha }}'));
  }
  assert.ok(winNsh.includes("if: needs.changes.outputs.l2_full == 'true' || needs.changes.outputs.desktop == 'true'"));
  assert.ok(winNsh.includes('cargo test --manifest-path apps/desktop-nsh/Cargo.toml --locked'));
  assert.ok(winNsh.includes('peer-desktop-nsh.exe'));
  assert.ok(tests.includes('shared-key: ci-windows-rust-tests'));
  assert.ok(release.includes('shared-key: ci-windows-release'));
  for (const gate of [
    'check-boundaries.mjs', 'cargo check --locked --workspace', 'published_500_topics_cold_rebuild_and_hot_lookup',
    'memory_migration_io::tests', 'verified_source_changes_and_full_read_fallback', 'memory::eval_harness -- --skip',
    'model-config-store.mjs --locks-only', 'run-properties.py fixed', '--test completions', '--example vault-fixture',
    '--skip memory::eval_harness --test-threads=2', '--test project_domains --test daemon_shared --test classic_domains',
    'project_agent_e2e adr143_', 'autonomy_worker_technical_question_wakes_parent_and_continues_same_conversation',
    'adr143_coordination_rpc_paginates_and_commits_the_user_receipt', '--test memory_markdown', '--test memory_wire',
    '--test adr140_policy adr140_g02',
  ]) assert.ok(tests.includes(gate), gate);
  const newCrates = ['peer-client-core', 'peer-computer-use', 'peer-mobile-ffi', 'peer-relay', 'peer-sandbox'];
  const windowsCargoTests = tests.split('\n').filter(line => line.trimStart().startsWith('run: cargo test '));
  for (const selector of ['--all-targets', '--doc']) {
    const windowsPackages = windowsCargoTests
      .filter(line => line.split(' ').includes(selector))
      .flatMap(line => packages({ args: line.trim().split(' ') }));
    for (const crate of newCrates) assert.equal(windowsPackages.filter(name => name === crate).length, 1, `${crate} ${selector}`);
  }
  for (const gate of [
    'cargo build --locked --release', 'adr140-rc46-fixture.mjs', 'peer-native.exe --version',
    'peer-native.exe --help', 'peer-credential-helper.exe ping', 'local_core_client_e2e',
  ]) assert.ok(release.includes(gate), gate);
});
