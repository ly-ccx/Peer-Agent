import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { afterEach, beforeEach, test } from 'node:test';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { createAutomationStore } from './automation-store.mjs';

let root;
let store;

beforeEach(() => {
  root = mkdtempSync(path.join(os.tmpdir(), 'peer-automation-store-'));
  store = createAutomationStore({ storeDir: root });
});

afterEach(() => rmSync(root, { recursive: true, force: true }));

function definitionInput(overrides = {}) {
  return {
    name: 'Daily CI review',
    prompt: 'Inspect failed CI and report evidence.',
    workspacePath: '/tmp/workspace',
    schedule: { kind: 'weekdays', timezone: 'Asia/Shanghai', hour: 9, minute: 0 },
    grant: {
      preset: 'observe',
      workspacePath: '/tmp/workspace',
      allowedCapabilityIds: [],
      askCapabilityIds: [],
      blockedCapabilityIds: [],
      confirmedAt: '2026-08-04T00:00:00.000Z',
      version: 1,
    },
    notifications: { needsAttention: 'system_and_badge', failed: true, succeeded: false },
    budget: { timeoutMs: 3_600_000 },
    missedRunPolicy: 'run_latest',
    overlapPolicy: 'skip',
    status: 'active',
    ...overrides,
  };
}

function runInput(definition, overrides = {}) {
  return {
    automationId: definition.automationId,
    idempotencyKey: `${definition.automationId}:2026-08-05T01:00:00.000Z`,
    triggerSource: 'scheduled',
    status: 'scheduled',
    scheduledAt: '2026-08-05T01:00:00.000Z',
    snapshot: {
      definitionVersion: definition.version,
      name: definition.name,
      prompt: definition.prompt,
      workspacePath: definition.workspacePath,
      schedule: definition.schedule,
      grant: definition.grant,
      budget: definition.budget,
    },
    ...overrides,
  };
}

test('persists definitions and enforces optimistic versions', () => {
  const definition = store.createDefinition(definitionInput(), {
    automationId: 'automation-1',
    now: '2026-08-04T00:00:00.000Z',
  });
  assert.equal(definition.version, 1);
  assert.equal(store.getDefinition('automation-1').name, 'Daily CI review');

  const updated = store.updateDefinition('automation-1', 1, { name: 'CI health' }, {
    now: '2026-08-04T01:00:00.000Z',
  });
  assert.equal(updated.version, 2);
  assert.equal(updated.name, 'CI health');
  assert.throws(() => store.updateDefinition('automation-1', 1, { name: 'stale' }), /version_conflict/);

  const reopened = createAutomationStore({ storeDir: root });
  assert.equal(reopened.getDefinition('automation-1').version, 2);
});

test('creates immutable run snapshots and rejects duplicate idempotency keys', () => {
  const definition = store.createDefinition(definitionInput(), {
    automationId: 'automation-1',
    now: '2026-08-04T00:00:00.000Z',
  });
  const run = store.createRun(runInput(definition), {
    runId: 'run-1',
    now: '2026-08-05T01:00:01.000Z',
  });
  store.updateDefinition('automation-1', 1, { prompt: 'Changed prompt' }, {
    now: '2026-08-04T02:00:00.000Z',
  });
  assert.equal(store.getRun('run-1').snapshot.prompt, 'Inspect failed CI and report evidence.');
  assert.throws(() => store.createRun(runInput(definition), { runId: 'run-2' }), /idempotency_conflict/);
  assert.equal(run.attentionVersion, 0);
});

test('isolates corrupt run records and persists runtime state', () => {
  const definition = store.createDefinition(definitionInput(), { automationId: 'automation-1' });
  store.createRun(runInput(definition), { runId: 'run-1' });
  writeFileSync(path.join(root, 'runs', 'broken.json'), '{bad', 'utf8');
  assert.deepEqual(store.listRuns({ automationId: 'automation-1' }).map((run) => run.runId), ['run-1']);

  store.setRuntimeState({ globallyPaused: true, pausedAt: '2026-08-04T03:00:00.000Z', activeRunIds: ['run-1', 'run-1'] }, {
    now: '2026-08-04T03:00:00.000Z',
  });
  const reopened = createAutomationStore({ storeDir: root });
  assert.deepEqual(reopened.getRuntimeState(), {
    globallyPaused: true,
    pausedAt: '2026-08-04T03:00:00.000Z',
    activeRunIds: ['run-1'],
    updatedAt: '2026-08-04T03:00:00.000Z',
  });
  assert.match(readFileSync(path.join(root, 'runtime.json'), 'utf8'), /"schemaVersion": 1/);
});

test('emits structured change events without exposing mutable store state', () => {
  const events = [];
  store.setOnChange((event) => events.push(event));
  const definition = store.createDefinition(definitionInput(), { automationId: 'automation-1' });
  const run = store.createRun(runInput(definition), { runId: 'run-1' });
  store.updateRun(run.runId, { status: 'running', startedAt: '2026-08-05T01:00:02.000Z' });
  assert.deepEqual(events.map((event) => event.type), ['definition_changed', 'run_changed', 'run_changed']);
});

test('listRuns reuses in-memory cache until a run mutation invalidates it', () => {
  const alpha = store.createDefinition(definitionInput({ name: 'Alpha' }), { automationId: 'automation-a' });
  const beta = store.createDefinition(definitionInput({ name: 'Beta' }), { automationId: 'automation-b' });
  store.createRun(runInput(alpha, { idempotencyKey: 'a-1' }), {
    runId: 'run-a1',
    now: '2026-08-05T01:00:00.000Z',
  });
  store.createRun(runInput(beta, { idempotencyKey: 'b-1' }), {
    runId: 'run-b1',
    now: '2026-08-05T02:00:00.000Z',
  });

  const firstAll = store.listRuns();
  const secondAll = store.listRuns();
  assert.deepEqual(firstAll.map((run) => run.runId), ['run-b1', 'run-a1']);
  assert.deepEqual(secondAll.map((run) => run.runId), ['run-b1', 'run-a1']);
  assert.notEqual(firstAll[0], secondAll[0]);

  const beforeMutation = store.listRuns({ automationId: 'automation-a', limit: 1 });
  assert.deepEqual(beforeMutation.map((run) => run.runId), ['run-a1']);

  store.createRun(runInput(alpha, { idempotencyKey: 'a-2' }), {
    runId: 'run-a2',
    now: '2026-08-05T03:00:00.000Z',
  });
  assert.deepEqual(
    store.listRuns({ automationId: 'automation-a', limit: 1 }).map((run) => run.runId),
    ['run-a2'],
  );
  assert.deepEqual(store.listRuns().map((run) => run.runId), ['run-a2', 'run-b1', 'run-a1']);
});

test('every legacy writer preserves fenced and corrupt files byte for byte', () => {
  const file = path.join(root, 'definitions.json');
  const definition = store.createDefinition(definitionInput(), { automationId: 'pre-cutover' });
  const run = store.createRun(runInput(definition), { runId: 'existing' });
  store.setRuntimeState({ globallyPaused: true });
  const before = JSON.parse(readFileSync(file, 'utf8'));
  const runFile = path.join(root, 'runs', 'existing.json');
  const runtimeFile = path.join(root, 'runtime.json');
  const originalRun = readFileSync(runFile);
  const originalRuntime = readFileSync(runtimeFile);
  for (const [bytes, code] of [
    [JSON.stringify({ ...before, schemaVersion: 2, minimumWriterVersion: 2 }), 'AUTOMATION_WRITER_VERSION_UNSUPPORTED'],
    [JSON.stringify({ ...before, minimumWriterVersion: 2 }), 'AUTOMATION_WRITER_VERSION_UNSUPPORTED'],
    [JSON.stringify({ ...before, schemaVersion: 3 }), 'AUTOMATION_WRITER_VERSION_UNSUPPORTED'],
    ['{broken', 'AUTOMATION_DEFINITIONS_CORRUPT'],
    ['null', 'AUTOMATION_DEFINITIONS_CORRUPT'],
  ]) {
    writeFileSync(file, bytes);
    for (const write of [
      () => store.createDefinition(definitionInput(), { automationId: 'post-cutover' }),
      () => store.replaceDefinition({ ...definition, version: 2 }),
      () => store.updateDefinition(definition.automationId, 1, { name: 'edited' }),
      () => store.updateDefinitionRuntimeFacts(definition.automationId, { status: 'paused' }),
      () => store.createRun(runInput(definition)),
      () => store.updateRun(run.runId, { status: 'failed' }),
      () => store.deleteRun(run.runId),
      () => store.setRuntimeState({ globallyPaused: false }),
    ]) assert.throws(write, { code });
    assert.equal(readFileSync(file, 'utf8'), bytes);
    assert.deepEqual(readFileSync(runFile), originalRun);
    assert.deepEqual(readFileSync(runtimeFile), originalRuntime);
  }
});

test('writer waiting behind cutover observes the new floor after lock acquisition', async () => {
  store.createDefinition(definitionInput(), { automationId: 'A' });
  const file = path.join(root, 'definitions.json');
  const fenced = JSON.stringify({ ...JSON.parse(readFileSync(file, 'utf8')), schemaVersion: 2, minimumWriterVersion: 2 });
  const holder = spawn(process.execPath, ['--input-type=module', '-e', `
    import { writeFileSync } from 'node:fs';
    import { withRecoverableDirectoryLock } from ${JSON.stringify(new URL('./model-config-file.mjs', import.meta.url).href)};
    const [file, contents] = process.argv.slice(1);
    withRecoverableDirectoryLock(file, () => {
      process.stdout.write('holding');
      Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 150);
      writeFileSync(file, contents);
    });
  `, file, fenced], { stdio: ['ignore', 'pipe', 'inherit'] });
  const exited = once(holder, 'exit');
  await Promise.race([once(holder.stdout, 'data'), exited.then(() => { throw new Error('cutover exited before locking'); })]);
  assert.throws(() => store.createDefinition(definitionInput(), { automationId: 'B' }),
    { code: 'AUTOMATION_WRITER_VERSION_UNSUPPORTED' });
  assert.equal((await exited)[0], 0);
  assert.equal(readFileSync(file, 'utf8'), fenced);
});
