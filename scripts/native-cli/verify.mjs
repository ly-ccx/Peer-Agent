#!/usr/bin/env node
// Development verification replays native golden contracts and exercises the shared JS stores.
import { accessSync, constants, copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { createHash } from 'node:crypto';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';
import { runVerificationCommand } from './run-verification-command.mjs';

const workspaceFeatures = 'peer-cli/test-fixtures,peer-store/test-fixtures';
const rustShards = {
  'rust-unit': {
    packages: [
      'peer-browser', 'peer-client-core', 'peer-computer-use', 'peer-credential-helper',
      'peer-mobile-ffi', 'peer-protocol', 'peer-relay', 'peer-runtime', 'peer-sandbox',
      'peer-store', 'peer-tui',
    ],
    features: 'peer-credential-helper/test-fixtures,peer-runtime/test-fixtures,peer-store/test-fixtures',
  },
  'rust-integration-cli': {
    packages: ['peer-cli'],
    features: workspaceFeatures,
  },
  // Project Agent E2E and TS parity share this runner with RPC. The CLI
  // episode harness alone took 799s in the serial macOS baseline.
  'rust-integration-rpc': {
    packages: ['peer-core-rpc', 'peer-project-agent'],
    features: 'peer-project-agent/test-fixtures',
  },
};
const phases = ['all', 'contracts-and-pty', ...Object.keys(rustShards)];
const { values, positionals } = parseArgs({
  allowPositionals: true,
  options: {
    phase: { type: 'string', default: 'all' },
    'list-phases': { type: 'boolean' },
    'dry-run': { type: 'boolean' },
  },
});
const phase = values.phase;
if (!phases.includes(phase)) throw new Error(`Unknown phase ${phase}. Choose from: ${phases.join(', ')}`);
if (positionals.length > 1) throw new Error('Expected at most one output directory');
if (values['list-phases']) {
  writeFileSync(1, phases.join('\n') + '\n');
  process.exit(0);
}

const root = fileURLToPath(new URL('../../', import.meta.url));
const dryRun = values['dry-run'];
const output = resolve(positionals[0] ?? (dryRun
  ? join(tmpdir(), 'peer-native-check-dry-run')
  : mkdtempSync(join(tmpdir(), 'peer-native-check-'))));
const reuseRelease = process.env.PEER_NATIVE_REUSE_RELEASE_BINARIES === '1';
if (!dryRun) mkdirSync(output, { recursive: true });

const run = (command, args, extraEnv, { continueOnFailure = false, logName = 'verification-command.log' } = {}) => {
  if (dryRun) {
    writeFileSync(1, JSON.stringify({ command, args, env: extraEnv }) + '\n');
    return 0;
  }
  writeFileSync(1, `Running ${command} ${args.join(' ')}\n`);
  const status = runVerificationCommand(command, args, {
    cwd: root, env: { ...process.env, ...extraEnv }, logPath: join(output, logName),
  });
  if (status !== 0 && !continueOnFailure) process.exit(status);
  return status;
};

function verifyReleaseArtifacts() {
  for (const relative of ['peer-native', 'peer-credential-helper', 'examples/terminal-lifecycle']) {
    const path = join(root, 'target/release', relative);
    if (!existsSync(path) || !statSync(path).isFile()) throw new Error(`Missing prebuilt Release file: ${path}`);
    accessSync(path, constants.X_OK);
  }
  writeFileSync(1, 'Using prebuilt Release binaries from desktop-prep\n');
}

function buildJavaScriptReferences() {
  if (dryRun || !existsSync(join(root, 'packages/runtime-core/dist/index.js'))) {
    run('pnpm', ['--filter', '@peer-agent/runtime-core', 'build']);
  }
  run('pnpm',['--filter','@peer-agent/credential-helper','build']);
  run('pnpm',['--filter','@peer-agent/runtime-node','build']);
}

function buildVaultFixture() {
  run('cargo', ['build', '--locked', '-p', 'peer-credential-helper', '--features', 'test-fixtures', '--example', 'vault-fixture']);
}

function verifyContracts() {
  run('node', ['--test', 'scripts/native-cli/run-verification-command.test.mjs']);
  buildJavaScriptReferences();
  run('cargo', ['build', '--locked', '-p', 'peer-store', '--features', 'test-fixtures',
    '--example', 'model-config-conformance',
    '--example', 'terminal-conformance',
    '--example', 'usage-conformance',
    '--example', 'fence-conformance',
    '--example', 'resource-conformance',
    '--example', 'durable-conformance',
  ]);
  run('node', ['scripts/native-cli/model-config-store.mjs']);
  run('node', ['--test', 'packages/runtime-node/src/model-config-file.test.mjs', 'packages/runtime-node/src/shared-model-config.test.ts', 'apps/desktop/electron/main/llm-config-store.test.mjs']);
  buildVaultFixture();
  run('bun',['scripts/native-cli/credential-cas.ts']);
  run('bun',['scripts/native-cli/model-oauth-coordination.ts']);
  run('node',['--test','apps/desktop/electron/main/mcp-credential-store.test.mjs','apps/desktop/electron/main/mcp-client.test.mjs','apps/desktop/electron/main/mcp-oauth-ownership.test.mjs','apps/desktop/electron/main/mcp-application-service.test.mjs']);
  run('bun', ['scripts/native-cli/contracts.ts']);
  run('bun', ['scripts/native-cli/control-contracts.ts']);
  run('bun', ['scripts/native-cli/projection-contracts.ts']);
  run('node', ['scripts/native-cli/terminal-store-conformance.mjs']);
  run('bun', ['scripts/native-cli/native-process-contracts.ts']);
  run('bun', ['scripts/native-cli/work-hook-contracts.ts']);
  run('bun', ['scripts/native-cli/conversation-execution-contracts.ts']);
  run('pnpm', ['--filter', '@peer-agent/protocol', 'build']);
  run('cargo', ['build', '--locked', '-p', 'peer-store', '--example', 'conversation-execution-conformance']);
  run('node', ['scripts/native-cli/conversation-execution-conformance.mjs', 'target/debug/examples/conversation-execution-conformance', join(output, 'conversation-execution-interop')]);
  run('bun', ['scripts/native-cli/work-contracts.ts']);
  run('bun', ['scripts/native-cli/kernel-contracts.ts']);
  run('bun', ['scripts/native-cli/goal-contracts.ts']);
  run('bun', ['scripts/native-cli/goal-read-contracts.ts']);
  run('bun', ['scripts/native-cli/admission-contracts.ts']);
  run('bun', ['scripts/native-cli/history-plan-contracts.ts']);
  run('bun', ['scripts/native-cli/access-policy-contracts.ts']);
  run('bun', ['scripts/native-cli/context-contracts.ts']);
  run('bun', ['scripts/native-cli/ordinary-context-contracts.ts']);
  run('bun', ['scripts/native-cli/ordinary-exec-contracts.ts']);
  run('node', ['scripts/native-cli/file-operation-contracts.mjs']);
  run('node', ['scripts/native-cli/file-parent-contracts.mjs']);
  run('node', ['scripts/native-cli/batch-search-contracts.mjs']);
  run('node', ['scripts/native-cli/web-fetch-contracts.mjs']);
  run('node', ['scripts/native-cli/git-query-contracts.mjs']);
  run('node', ['scripts/native-cli/tool-artifact-contracts.mjs']);
  run('node', ['scripts/native-cli/model-tool-result-contracts.mjs']);
  run('node', ['scripts/native-cli/attachment-contracts.mjs']);
  run('bun', ['scripts/native-cli/compaction-contracts.ts']);
  run('bun', ['scripts/native-cli/mcp-inventory-contracts.ts']);
  run('bun', ['scripts/native-cli/wire-contracts.ts']);
  run('node', ['scripts/native-cli/channel-contracts.mjs']);
  run('bun', ['scripts/native-cli/model-oauth-contracts.ts']);
  run('bun', ['scripts/native-cli/model-catalog-contracts.ts']);
  run('bun', ['scripts/native-cli/network-contracts.ts']);
  run('bun', ['scripts/native-cli/count-contracts.ts']);
  run('bun', ['scripts/native-cli/context-accounting-contracts.ts']);
  run('bun', ['scripts/native-cli/stream-contracts.ts']);
  run('bun', ['scripts/native-cli/instruction-contracts.ts']);
  run('bun', ['scripts/native-cli/usage-contracts.ts']);
  run('node', ['scripts/native-cli/usage-ledger-contract.mjs']);
  run('node', ['--test', 'packages/conversation-store/src/usage-ledger.test.mjs']);
  run('node', ['scripts/native-cli/usage-ledger-conformance.mjs']);
  run('bun', ['scripts/native-cli/usage-ledger-conformance.mjs']);
  run('cargo', ['build', '--locked', '-p', 'peer-runtime', '--features', 'test-fixtures', '--example', 'instruction-conformance']);
  run('bun', ['scripts/native-cli/instruction-conformance.ts']);
  run('node', ['--test', 'packages/system-context/src/sources/project-instructions-unicode.test.mjs']);
  run('node', ['--test', 'apps/desktop/electron/main/provider-adapter.test.mjs']);
  run('node', ['--test', 'packages/runtime-node/src/provider-adapters/gemini-usage.test.mjs']);
  run('node', ['scripts/native-cli/check-boundaries.mjs']);
  run('cargo', ['fmt', '--all', '--check']);
  run('cargo', ['clippy', '--locked', '-p', 'peer-cli', '-p', 'peer-protocol', '-p', 'peer-tui', '-p', 'peer-store', '-p', 'peer-runtime', '-p', 'peer-project-agent', '-p', 'peer-core-rpc', '--all-targets', '--features', 'peer-cli/test-fixtures,peer-store/test-fixtures', '--', '-D', 'warnings']);
}

function prepareCliTests() {
  let episodes = join(output, 'episodes');
  if (!dryRun) {
    // Retain earlier fixture receipts when a local caller repeats its output directory.
    if (existsSync(episodes)) episodes = mkdtempSync(join(output, 'episodes-'));
    else mkdirSync(episodes);
    writeFileSync(join(episodes, '.native-cli-fixture'), 'isolated');
  }

  // Cargo's shared target/debug name can be relinked by a featureless build.
  // The CLI Host and shell contracts share this pinned fixture-enabled executable.
  run('cargo', ['build', '--locked', '-p', 'peer-cli', '--bins', '--features', workspaceFeatures]);
  const fixtureBinary = join(output, 'fixture-peer-native');
  if (!dryRun) {
    copyFileSync(join(root, 'target/debug/peer-native'), fixtureBinary);
    const sha256 = createHash('sha256').update(readFileSync(fixtureBinary)).digest('hex');
    writeFileSync(join(output, 'fixture-binary.json'), JSON.stringify({ path: fixtureBinary, sha256 }, null, 2) + '\n');
  }
  for (const script of ['shell-contracts.ts', 'session-shell-contracts.ts']) {
    run('bun', ['scripts/native-cli/' + script], { PEER_NATIVE_TEST_BINARY: fixtureBinary });
  }
  return { PEER_NATIVE_P3_EVIDENCE_ROOT: episodes, PEER_NATIVE_TEST_BINARY: fixtureBinary };
}

function buildCoordinationExample() {
  run('cargo', ['build', '--locked', '-p', 'peer-runtime', '--features', 'peer-runtime/test-fixtures,peer-store/test-fixtures', '--example', 'coordination-conformance']);
}

function verifyCliEvidence(episodes) {
  // native_episode owns roots.jsonl and the absolute fixture paths it contains.
  // Other CLI targets also write sidecar evidence here. Consume it on this runner.
  buildCoordinationExample();
  run('bun', ['scripts/native-cli/mcp-runtime-contracts.ts']);
  run('bun', ['scripts/native-cli/episode-conformance.ts', episodes]);
}

function runRustTests(selection, targetSelector, env, testArgs = []) {
  const { packages, features } = rustShards[selection] ?? { features: workspaceFeatures };
  const scope = packages ? packages.flatMap(name => ['-p', name]) : ['--workspace'];
  run('cargo', ['test', '--locked', ...scope, targetSelector, '--features', features, ...testArgs], { NO_PROXY: '*', ...env });
}

function verifyReleaseAndPty() {
  if (!reuseRelease) {
    run('cargo', ['build', '--release', '--locked', '-p', 'peer-cli', '--bins', '--examples']);
    run('cargo', ['build', '--release', '--locked', '-p', 'peer-credential-helper', '--bin', 'peer-credential-helper']);
  }
  run('bun', ['test', 'scripts/native-cli/cli-result.integration.test.ts'], {PEER_TEST_NATIVE_RESULT_BINARY:join(root,'target/release/peer-native')});
  run('cargo', ['build', '--locked', '-p', 'peer-store', '--example', 'conformance']);
  run('bun', ['scripts/native-cli/store-conformance.ts', 'target/debug/examples/conformance']);
  run('bun', ['scripts/native-cli/policy-initialization.ts', 'target/debug/examples/conformance']);
  run('cargo', ['build', '--locked', '-p', 'peer-store', '--example', 'lease-conformance']);
  run('bun', ['scripts/native-cli/lease-conformance.ts', 'target/debug/examples/lease-conformance']);
  run('cargo', ['build', '--locked', '-p', 'peer-store', '--example', 'transcript-conformance']);
  run('bun', ['scripts/native-cli/transcript-conformance.ts', 'target/debug/examples/transcript-conformance']);
  run('bun', ['scripts/native-cli/fence-conformance.ts', 'target/debug/examples/fence-conformance']);
  run('bun', ['scripts/native-cli/resource-conformance.ts', 'target/debug/examples/resource-conformance']);
  run('node', ['--test', 'packages/runtime-node/src/project-agent/execution-resources.test.mjs']);
  run('bun', ['scripts/native-cli/durable-conformance.ts', 'target/debug/examples/durable-conformance']);
  run('node',['scripts/native-cli/context-store-conformance.mjs']);
  run('bun',['scripts/native-cli/context-store-conformance.mjs']);
  run('node', ['--test', 'packages/runtime-node/src/project-agent/approval-store.test.mjs']);
  run('node', ['--test', 'packages/runtime-node/src/goal-plan-evidence.native-lock.test.mjs', 'packages/runtime-node/src/goal-plan-store.desktop-preview-evidence.test.mjs', 'packages/runtime-node/src/goal-plan-store.ui-completion.test.mjs', 'packages/runtime-node/src/project-agent/tool-result-evidence-preview.test.mjs']);
  run('bun', ['scripts/native-cli/coordination-conformance.ts', 'target/debug/examples/coordination-conformance']);
  run('node', ['scripts/native-cli/native-process-conformance.mjs', 'target/debug/examples/coordination-conformance']);
  run('bun', ['scripts/native-cli/kernel-store-conformance.ts', 'target/debug/examples/coordination-conformance']);
  run('cargo', ['build', '--locked', '-p', 'peer-runtime', '--features', 'test-fixtures', '--example', 'goal-conformance']);
  run('bun', ['scripts/native-cli/goal-store-conformance.ts', 'target/debug/examples/goal-conformance']);
  run('cargo', ['build', '--locked', '-p', 'peer-runtime', '--features', 'test-fixtures', '--example', 'goal-mirror-conformance']);
  run('bun', ['scripts/native-cli/goal-mirror-conformance.ts', 'target/debug/examples/goal-mirror-conformance']);
  run('cargo', ['build', '--locked', '-p', 'peer-project-agent', '--example', 'project-agent-conformance']);
  run('node', ['scripts/native-cli/project-agent-conformance.mjs', 'target/debug/examples/project-agent-conformance']);
  run('node', ['--test', 'packages/runtime-node/src/goal-plan-transactions.test.mjs', 'packages/runtime-node/src/goal-plan-closure-mirror.test.mjs']);
  run('cargo', ['build', '--locked', '-p', 'peer-credential-helper', '--bin', 'peer-credential-helper']);
  run('cargo', ['build', '--locked', '-p', 'peer-runtime', '--example', 'helper-probe']);
  run(join(root, 'target/debug/examples/helper-probe'), [join(root, 'target/debug/peer-credential-helper')], { PATH: '/nonexistent' });
  run(join(root, 'target/debug/examples/helper-probe'), [join(root, 'target/release/peer-credential-helper')], { PATH: '/nonexistent' });
  run('python3', ['scripts/native-cli/pty_checks.py', '--binary', 'target/release/peer-native',
    '--fixture', 'target/release/examples/terminal-lifecycle', '--output', join(output, 'pty')]);
  run('python3', ['scripts/native-cli/resume_pty.py', '--binary', 'target/release/peer-native',
    '--output', join(output, 'resume-pty')]);
  run('python3', ['scripts/native-cli/tui_e2e_pty.py', '--binary', 'target/release/peer-native',
    '--output', join(output, 'tui-e2e-pty')]);
  run('python3', ['scripts/native-cli/browser_approval_pty.py', 'target/release/peer-native'],
    { PYTHONDONTWRITEBYTECODE: '1' });
  if (process.env.PEER_BROWSER_EXECUTABLE) {
    run('python3', ['scripts/native-cli/browser_attach_pty.py', 'target/release/peer-native', process.env.PEER_BROWSER_EXECUTABLE],
      { PYTHONDONTWRITEBYTECODE: '1' });
  }
}

if (reuseRelease && !dryRun && (phase === 'all' || phase === 'contracts-and-pty')) verifyReleaseArtifacts();

switch (phase) {
  case 'all': {
    verifyContracts();
    const fixtureEnv = prepareCliTests();
    runRustTests(phase, '--all-targets', fixtureEnv);
    verifyCliEvidence(fixtureEnv.PEER_NATIVE_P3_EVIDENCE_ROOT);
    runRustTests(phase, '--doc');
    verifyReleaseAndPty();
    break;
  }
  case 'contracts-and-pty':
    verifyContracts();
    buildCoordinationExample();
    verifyReleaseAndPty();
    break;
  case 'rust-unit':
    // The Runtime model-OAuth unit test launches this example by path.
    buildVaultFixture();
    runRustTests(phase, '--all-targets');
    runRustTests(phase, '--doc');
    break;
  case 'rust-integration-cli': {
    // Native MCP and model OAuth fixtures launch this example by path.
    buildVaultFixture();
    const fixtureEnv = prepareCliTests();
    runRustTests(phase, '--all-targets', fixtureEnv);
    verifyCliEvidence(fixtureEnv.PEER_NATIVE_P3_EVIDENCE_ROOT);
    runRustTests(phase, '--doc');
    break;
  }
  case 'rust-integration-rpc': {
    // Measure durable broadcast latency in its own test process before the
    // rest of the RPC shard starts its disk and CPU workloads.
    const broadcastBenchmark = 'bot_bus::tests::adr151_p01_p02';
    const benchmarkStatus = run('cargo', ['test', '--locked', '-p', 'peer-project-agent', '--lib', '--features', rustShards[phase].features,
      broadcastBenchmark, '--', '--exact', '--nocapture', '--test-threads=1'], { NO_PROXY: '*' },
    { continueOnFailure: true, logName: 'broadcast-benchmark.log' });
    runRustTests(phase, '--all-targets', undefined, ['--', '--skip', broadcastBenchmark]);
    runRustTests(phase, '--doc');
    if (benchmarkStatus !== 0) process.exit(benchmarkStatus);
    break;
  }
}
if (!dryRun) writeFileSync(1, `Native verification passed (${phase}). Evidence: ${output}\n`);
