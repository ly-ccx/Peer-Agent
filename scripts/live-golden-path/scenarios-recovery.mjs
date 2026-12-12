import assert from 'node:assert/strict';
import { appendFile, readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { until } from './core.mjs';
import { peerBinding } from './provider.mjs';
import { createMatter, externalLead, matter, projections } from './scenarios-matters.mjs';
import { assertCircuitClosed, exactReply, transcript } from './turns.mjs';

const dbPath = box => join(box.dataHome, 'project-runtime', 'matters.sqlite');

function withDatabase(box, read) {
  const database = new DatabaseSync(dbPath(box));
  try {
    return read(database);
  } finally {
    database.close();
  }
}

async function dispatch(context, scenario) {
  const { project, fixtures } = context;
  await externalLead(project, fixtures);
  await createMatter(project, 'Gate cancellation target');
  exactReply(await project.run(`[gate:${scenario}]`), 'Worker dispatched');
  const dispatch = (await fixtures.observations()).findLast(row => row.dispatch)?.dispatch;
  assert.ok(dispatch);
  return dispatch;
}

export async function leaseRecovery(context) {
  const { box, project, fixtures, restart } = context;
  const { matterId, sessionId } = await dispatch(context, 'matter-crash');
  const worker = await until('real external worker stalled mid-turn', async () =>
    (await fixtures.observations()).find(row => row.held));
  const before = await projections(project, matterId, { sessionId });
  assert.equal(before.run.state, 'running');
  assert.equal(before.detail.matter.activeRunId, sessionId);
  await restart(() => {
    withDatabase(box, database => {
      const lease = database.prepare('SELECT state, heartbeat_at_ms, ttl_ms FROM matter_run_leases WHERE run_id = ?').get(sessionId);
      assert.equal(lease.state, 'active');
      assert.ok(lease.ttl_ms > 0);
      const changed = database.prepare('UPDATE matter_run_leases SET heartbeat_at_ms = ? WHERE run_id = ? AND state = ?')
        .run(Date.now() - lease.ttl_ms - 1000, sessionId, 'active');
      assert.equal(changed.changes, 1);
    });
  }, { crash: true });
  const after = await until('expired worker lease to leave Working', async () => {
    const observed = await projections(project, matterId, { sessionId });
    return observed.run.state === 'unknown' && observed;
  }, 45_000);
  assert.equal(after.run.hostStatus, 'interrupted');
  assert.ok(after.run.endedAt);
  assert.ok(after.detail.matter.activeRunId == null);
  assert.equal(after.listed.lifecycleState, after.detail.matter.lifecycleState);
  assert.notEqual(after.detail.matter.lifecycleState.toLowerCase(), 'working');
  assert.equal(after.session.actionRight, 'paused');
  assert.equal(after.session.nextAction, 'resume');
  assert.equal(after.session.cancelable, true);
  const event = withDatabase(box, database => database.prepare(
    "SELECT payload_json FROM matter_outbox WHERE matter_id = ? AND json_extract(payload_json, '$.wakeKind') = ?",
  ).get(matterId, 'worker_lease_expired'));
  assert.ok(event);
  exactReply(await project.run(`[gate:matter-cancel] cancel=${matterId}`), 'Recovered Matter cancelled');
  const cancelled = await projections(project, matterId, { sessionId });
  assert.equal(cancelled.detail.matter.status, 'cancelled');
  return { workerPid: worker.pid, sessionId, matterId, runState: after.run.state, wakeKind: 'worker_lease_expired' };
}

async function queueAfterFailure({ box, project, provider }, matterId, sessionId) {
  await project.select(peerBinding);
  const queue = join(box.dataHome, 'project-runtime', project.workspaceId, 'input-queue.jsonl');
  const first = await project.submit('[gate:fail-once]');
  const row = (await readFile(queue, 'utf8')).trim().split('\n').map(JSON.parse).find(row => 'input-' + row.inputId === first);
  assert.ok(row);
  await appendFile(queue, JSON.stringify({ ...row, inputId: 'gate-poison', text: '\ufeff' }) + '\n');
  const second = await project.submit('[gate:queue-two]');
  const third = await project.submit('[gate:queue-three]');
  const failure = await project.turn(first, 'error');
  assert.ok(failure.failure);
  exactReply(await project.turn(second), 'peer:queue-two');
  exactReply(await project.turn(third), 'peer:queue-three');
  await assertCircuitClosed(box, project);
  const cursor = JSON.parse(await readFile(join(box.dataHome, 'project-runtime', project.workspaceId, 'input-cursor.json'), 'utf8'));
  assert.equal(cursor.quarantinedInputs['gate-poison'], 'EMPTY_INPUT');
  assert.ok((await transcript(box, project)).every(row => row.id !== 'input-gate-poison'));
  assert.equal(provider.observations.filter(row => row.command === 'fail-once').length, 1);
  const projected = await projections(project, matterId, { sessionId });
  assert.ok(!projected.main.deliveryBlocker);
  assert.ok(!JSON.stringify(projected.main).includes('heartbeat_paused_inputs'));
  return { failure: failure.failure.meta.errorCode, quarantine: 'EMPTY_INPUT', delivered: [second, third] };
}

export async function verificationAndQueue(context) {
  const { box, project, fixtures, restart } = context;
  const { matterId, sessionId } = await dispatch(context, 'matter-timeout');
  await until('external verifier streaming inside the production deadline', async () =>
    (await fixtures.observations()).some(row => row.verifier && row.hang), 25_000);
  const inFlight = await until('verifying Matter to enter in_review', async () => {
    const state = await projections(project, matterId, { sessionId });
    return state.detail.matter.lifecycleState === 'in_review' && state;
  });
  assert.equal(inFlight.listed.lifecycleState, 'in_review');
  const verification = await until('production verifier timeout to settle the Matter', async () => {
    const state = await projections(project, matterId, { sessionId });
    return state.run?.hostStatus === 'verification_failed' && state;
  }, 325_000);
  assert.notEqual(verification.detail.matter.lifecycleState, 'in_review');
  const plan = JSON.parse(await readFile(join(box.dataHome, 'goal-plans', verification.session.planId + '.json'), 'utf8'));
  assert.equal(plan.delegationOrigin.independentVerifier, 'failed');
  assert.equal(plan.verificationReport.error, 'verifier_timeout');
  const wake = withDatabase(box, database => database.prepare(
    "SELECT payload_json FROM matter_outbox WHERE matter_id = ? AND json_extract(payload_json, '$.wakeKind') = ?",
  ).get(matterId, 'verification_timeout'));
  assert.ok(wake, 'Verification timed out without writing a verification_timeout wake');
  await restart(undefined, { peer: true });
  const queue = await queueAfterFailure(context, matterId, sessionId);
  return { matterId, sessionId, timeout: plan.verificationReport.error, queue };
}
