import assert from 'node:assert/strict';
import { join } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { until } from './core.mjs';
import { peerBinding } from './provider.mjs';
import { createMatter, externalLead, matter, projections } from './scenarios-matters.mjs';
import { assertCircuitClosed, exactReply, rejectInput } from './turns.mjs';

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
  assert.equal(after.run.hostStatus, 'awaiting_outcome');
  assert.notEqual(after.detail.matter.lifecycleState.toLowerCase(), 'working');
  assert.equal(after.listed.lifecycleState, after.detail.matter.lifecycleState);
  const event = withDatabase(box, database => database.prepare(
    "SELECT count(*) n FROM matter_activities WHERE matter_id=? AND projection_kind='execution_unknown' AND json_extract(payload_json, '$.reason')='run_lease_expired' AND json_extract(payload_json, '$.runId')=?",
  ).get(matterId, sessionId));
  assert.equal(event.n, 1);
  assert.equal(after.session.actionRight, 'paused');
  assert.equal(after.session.nextAction, 'resume');
  assert.equal(after.session.cancelable, true);
  exactReply(await project.run(`[gate:matter-cancel] cancel=${matterId}`), 'Unknown worker remains fenced');
  const fenced = await projections(project, matterId, { sessionId });
  assert.equal(fenced.run.state, 'unknown');
  assert.notEqual(fenced.detail.matter.status, 'cancelled');
  return { workerPid: worker.pid, sessionId, matterId, runState: after.run.state, reason: 'run_lease_expired' };
}

async function queueAfterFailure({ box, project, provider, restart }, matterId, sessionId) {
  await project.select(peerBinding);
  const first = await project.submit('[gate:fail-once]');
  await rejectInput(project, 'EMPTY_INPUT', {text:'\ufeff'});
  await rejectInput(project, 'INVALID_ATTACHMENT', {attachments:[{dataUrl:'invalid'}]});
  const second = await project.submit('[gate:queue-two]');
  const third = await project.submit('[gate:queue-three]');
  const failure = await project.turn(first, 'error');
  assert.ok(failure.failure);
  exactReply(await project.turn(second), 'peer:queue-two');
  exactReply(await project.turn(third), 'peer:queue-three');
  await assertCircuitClosed(box, project);
  const ids = [first, second, third].map(anchor => project.inputs.get(anchor));
  const rows = withDatabase(box, db => db.prepare(
    'SELECT input_id,state FROM turn_attempts WHERE logical_conversation_id=? AND input_id IN (?,?,?) ORDER BY rowid'
  ).all(project.conversationId, ...ids));
  assert.deepEqual(rows.map(r => r.input_id), ids);
  assert.deepEqual(rows.map(r => r.state), ['failed','answered','answered']);
  assert.deepEqual(provider.observations.filter(row => ['fail-once','queue-two','queue-three'].includes(row.command)).map(r=>r.command),
    ['fail-once','queue-two','queue-three']);
  await restart();
  const recovered = await project.projection();
  assert.deepEqual(ids.map(id => recovered.attempts.find(row => row.inputId === id)?.state),
    ['failed', 'answered', 'answered']);
  const projected = await projections(project, matterId, { sessionId });
  assert.ok(!projected.main.deliveryBlocker);
  assert.ok(!JSON.stringify(projected.main).includes('heartbeat_paused_inputs'));
  return { failure: failure.failure.causeCode, rejected: 'EMPTY_INPUT', delivered: [second, third] };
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
  await until('production verifier timeout to settle the Matter', async () => {
    // Read one snapshot while the verifier and the mailbox are still committing.
    const item = (await project.projection()).items.find(row => row.matterId === matterId);
    return item?.verification.status === 'infra_unavailable' && item.timeline.status === 'acked';
  }, 325_000);
  const verification = await projections(project, matterId, { sessionId });
  assert.notEqual(verification.detail.matter.lifecycleState, 'in_review');
  const result = withDatabase(box, db => db.prepare(
    'SELECT verification_json FROM matter_results WHERE result_id=? AND run_id=?'
  ).get(verification.item.resultId, sessionId));
  const receipt = JSON.parse(result.verification_json).verifierReceipt;
  assert.equal(verification.item.verification.status, 'infra_unavailable');
  assert.equal(receipt.status, 'interrupted');
  assert.equal(receipt.error, 'verifier_timeout');
  const mail = withDatabase(box, db => db.prepare(
    "SELECT state FROM worker_mailbox WHERE matter_id=? AND run_id=? AND kind='settled'"
  ).all(matterId,sessionId));
  assert.deepEqual(mail.map(m=>m.state), ['acked']);
  await restart(undefined, { peer: true });
  const queue = await queueAfterFailure(context, matterId, sessionId);
  return { matterId, sessionId, timeout: receipt.error, queue };
}
