import test from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { readFileSync } from 'node:fs';

const governanceScript = new URL('./check-architecture-governance.mjs', import.meta.url);

test('architecture governance gate passes for pure-Rust NSH desktop scope', () => {
  const result = spawnSync(process.execPath, [governanceScript.pathname, 'desktop-main'], {
    cwd: new URL('..', import.meta.url),
    encoding: 'utf8',
  });

  assert.equal(result.status, 0, result.stderr || result.stdout);
  assert.match(result.stdout, /Architecture governance check passed\./);
});

test('architecture governance gate passes full repository audit and locks 4 anti-backflow rules', () => {
  const result = spawnSync(process.execPath, [governanceScript.pathname, 'all'], {
    cwd: new URL('..', import.meta.url),
    encoding: 'utf8',
  });

  assert.equal(result.status, 0, result.stderr || result.stdout);
  assert.match(result.stdout, /Architecture governance check passed\./);

  const source = readFileSync(governanceScript, 'utf8');
  for (const ruleToken of [
    'apps/desktop',
    'playwright-core',
    'rquickjs',
    'allow-unsigned-executable-memory',
  ]) {
    assert.ok(source.includes(ruleToken), `governance script missing permanent anti-backflow rule: ${ruleToken}`);
  }
});

test('ADR 167 D8 rejects oversize files, polling and compatibility backflow', async (t) => {
  // Use the gate itself with in-memory source mutations. No working tree writes.
  const script = readFileSync(governanceScript, 'utf8');
  const body = script.slice(script.indexOf('const projectRoot ='), script.indexOf('function assertWaveFourTree'));
  const gate = await import('data:text/javascript;base64,' + Buffer.from(
    'const errors = []; const fail = message => errors.push(message);\n' + body +
    '\nexport function run(file, code) { errors.length = 0; assertWaveFour(file, code); return [...errors]; }'
  ).toString('base64'));
  const project = 'crates/peer-project-agent/src/';
  const core = 'crates/peer-core-rpc/src/';
  const worker = 'crates/peer-runtime/src/harness/worker.rs';
  for (const [file, limit] of [['runner', 1499], ['supervisor', 1499], ['host', 1199],
    ['directory', 1199], ['matter/primitives', 1199], ['runner/native_loop', 1999]]) {
    await t.test(file + ' physical line ceiling', () => {
      const path = project + file + '.rs';
      const source = readFileSync(new URL('../' + path, import.meta.url), 'utf8');
      const atLimit = source + '\n'.repeat(limit - source.split('\n').length + 1);
      assert.deepEqual(gate.run(path, atLimit), []);
      assert.deepEqual(gate.run(path, atLimit + 'x'), [path + ' D8 physical lines ' + (limit + 1) + ' > ' + limit]);
    });
  }
  for (const [file, addition, reason] of [
    [project + 'host.rs', 'include!("other.rs");', 'requires real Rust modules'],
    [project + 'runner/dispatch.rs', 'tokio::time::interval(Duration::from_millis(100));', '100ms guard polling'],
    [worker, 'let delay = std::time::Duration::from_millis(100); tokio::time::sleep(delay).await;', '100ms guard polling'],
    [core + 'project_host.rs', 'loop { tokio::time::sleep(Duration::from_millis(100)).await; }', '100ms guard polling'],
    [project + 'supervisor/plan_dispatch.rs', 'use peer_store::matter::v10::legacy_migrator::upgrade;', 'private legacy_migrator dependency'],
    [project + 'matter/primitives.rs', 'use peer_store::matter::v10::importer::Registration;', 'migration reverse dependency'],
    [core + 'project_host.rs', 'use crate::classic_compat::routes;', 'private classic_compat dependency'],
    [project + 'runner/native_loop.rs', 'use peer_core_rpc::classic::ModelLoader;', 'Classic reverse dependency'],
    [core + 'server.rs', 'use crate::classic as hidden;', 'Classic reverse dependency'],
    [project + 'vnext/offline.rs', 'use peer_store::matter::v10::{importer as hidden};', 'migration reverse dependency'],
  ]) {
    await t.test(file + ' ' + reason, () => {
      const source = readFileSync(new URL('../' + file, import.meta.url), 'utf8');
      assert.deepEqual(gate.run(file, source), []);
      assert.deepEqual(gate.run(file, addition + '\n' + source), [file + ' D8 ' + reason]);
    });
  }
});

test('Layer 2-B rejects duplicated policy backflow and oversize approval bridges', async (t) => {
  const script = readFileSync(governanceScript, 'utf8');
  const body = script.slice(script.indexOf('const approvalBridgeLimits ='), script.indexOf('function assertApprovalKernelTree'));
  const gate = await import('data:text/javascript;base64,' + Buffer.from(
    'const errors = []; const fail = message => errors.push(message);\n' + body +
    '\nexport function run(file, code) { errors.length = 0; assertApprovalKernel(file, code); return [...errors]; }'
  ).toString('base64'));
  for (const [file, addition, reason] of [
    ['crates/peer-runtime/src/harness/acp_approval.rs', 'fn vote() {}', 'forbidden duplicated approval policy: fn vote('],
    ['crates/peer-runtime/src/harness/acp_approval.rs', 'fn protected_acp_path() {}', 'forbidden duplicated approval policy: fn protected_acp_path'],
    ['crates/peer-runtime/src/harness/codex_approval.rs', 'const S: &str = ".ssh";', 'forbidden duplicated approval policy: private secret path blacklist'],
    ['crates/peer-runtime/src/harness/claude/approval.rs', 'let _ = peer_policy::command_references_protected_path("");', 'forbidden duplicated approval policy: private command_references_protected_path'],
    ['crates/peer-runtime/src/harness/claude/approval.rs', 'fn is_mutating_command_verb() {}', 'forbidden duplicated approval policy: fn is_mutating_command_verb'],
  ]) {
    await t.test(file + ' ' + reason, () => {
      const source = readFileSync(new URL('../' + file, import.meta.url), 'utf8');
      assert.deepEqual(gate.run(file, source), []);
      // Exercise policy independently of the production line ceiling.
      const [prod] = source.split(/#\[cfg\(test\)\]\s+mod (?:shell_)?tests\b/, 1);
      const injected = prod.replace(/^[ \t]*(?=\r?\n)/m, () => addition);
      assert.notEqual(injected, prod, file + ' has no blank production line for policy injection');
      assert.equal(injected.split('\n').length, prod.split('\n').length);
      assert.deepEqual(gate.run(file, injected + source.slice(prod.length)), [file + ' Layer 2-B ' + reason]);
    });
  }
  await t.test('Codex approval bridge enforces the line ceiling before reporting duplicated policy', () => {
    const file = 'crates/peer-runtime/src/harness/codex_approval.rs';
    const atLimit = 'use super::approval_kernel;\n' + '\n'.repeat(754);
    const oversize = file + ' Layer 2-B prod lines 756 > 755';
    const blacklist = file + ' Layer 2-B forbidden duplicated approval policy: private secret path blacklist';
    assert.deepEqual(gate.run(file, atLimit), []);
    assert.deepEqual(gate.run(file, atLimit + '\n'), [oversize]);
    assert.deepEqual(gate.run(file, atLimit + 'const S: &str = ".ssh";\n'), [oversize, blacklist]);
  });
  await t.test('bypassing approval_kernel fails', () => {
    const file = 'crates/peer-runtime/src/harness/claude/approval.rs';
    const stripped = readFileSync(new URL('../' + file, import.meta.url), 'utf8').replaceAll('approval_kernel', 'bypass');
    assert.ok(gate.run(file, stripped).some((e) => e.includes('must delegate policy decisions to approval_kernel')));
  });
  await t.test('external_worker line ceiling fails when exceeded', () => {
    const file = 'crates/peer-project-agent/src/supervisor/external_worker.rs';
    const source = readFileSync(new URL('../' + file, import.meta.url), 'utf8');
    const bloated = source + '\n'.repeat(1400 - source.split('\n').length);
    assert.ok(gate.run(file, bloated).some((e) => e.includes('Layer 2-B line ceiling')));
  });
});
