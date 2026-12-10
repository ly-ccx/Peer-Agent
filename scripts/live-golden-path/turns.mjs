import assert from 'node:assert/strict';
import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { randomUUID } from 'node:crypto';
import { until } from './core.mjs';

export const canary = 'PEER-CANARY-9421';
export const liveCanary = 'PEER-LIVE-9421';

export function transcriptPath(box, project) {
  return join(box.dataHome, 'conversations', project.conversationId + '.jsonl');
}

export async function transcript(box, project) {
  return (await readFile(transcriptPath(box, project), 'utf8')).trim().split('\n').filter(Boolean).map(line => JSON.parse(line));
}

export const persistedTurn = (box, project, turnId) => until('persisted agent_turn', async () =>
  (await transcript(box, project)).find(row => row.id === turnId && row.kind === 'agent_turn'));

export async function turnIdentity(box, project, outcome, expected) {
  assert.ok(outcome.reply);
  const turn = await persistedTurn(box, project, outcome.activity.turnId);
  const identity = turn.meta.runtimeIdentity;
  assert.equal(identity.runRuntimeKind, expected.kind);
  assert.equal(identity.model, expected.model);
  assert.equal(identity.effort, expected.effort);
  return turn;
}

export async function routing(project) {
  const result = await project.bot('readConversation', { conversationId: project.conversationId, view: 'interactions' });
  assert.equal(result.ok, true);
  assert.ok(result.threadRuntime);
  return result.threadRuntime;
}

export function assertRouting(state, expected) {
  assert.equal(state.runtimeState, 'locked');
  assert.equal(state.lockedRuntime.instanceId, expected.instanceId);
  assert.equal(state.lockedRuntime.kind, expected.kind);
  assert.equal(state.runtimeCandidate.instanceId, expected.instanceId);
  assert.equal(state.runtimeCandidate.model, expected.model);
  assert.equal(state.runtimeCandidate.effort, expected.effort);
}

export async function expireSession(box, project, turnId, kind) {
  const rows = await transcript(box, project);
  const sessionRows = rows.filter(row => row.turnId === turnId && ['dispatch', 'terminal'].includes(row.runtimeProtocol?.phase));
  assert.deepEqual(sessionRows.map(row => row.runtimeProtocol.phase), ['dispatch', 'terminal']);
  const old = sessionRows[0].runtimeProtocol.sessionId;
  assert.ok(old);
  const expired = kind === 'claude_code' ? '00000000-0000-4000-8000-00000000dead'
    : kind === 'codex' ? '00000000-0000-4000-8000-00000000dead' : 'gate-session-dead';
  assert.notEqual(old, expired);
  for (const row of sessionRows) row.runtimeProtocol.sessionId = expired;
  // Core must be stopped while a test mutates its private transcript.
  await writeFile(transcriptPath(box, project), rows.map(row => JSON.stringify(row)).join('\n') + '\n');
  return expired;
}

export async function accessLevel(project, accessLevel) {
  const scope = { workspaceId: project.workspaceId };
  const { policy } = await project.core.ok('project.access.read', scope);
  const result = await project.core.ok('project.access.update', { ...scope, accessLevel, expectedRevision: policy.revision });
  assert.equal(result.policy.accessLevel, accessLevel);
}

export async function assertCircuitClosed(box, project) {
  const file = join(box.dataHome, 'project-runtime', project.workspaceId, 'circuit-breaker.json');
  const state = await readFile(file, 'utf8').then(JSON.parse, error => {
    if (error.code === 'ENOENT') return null;
    throw error;
  });
  if (!state) return;
  assert.equal(state.status, 'closed');
  for (const scoped of Object.values(state.providerScopes ?? {})) assert.equal(scoped.status, 'closed');
}

export async function rejectInput(project, code, params) {
  const result = await project.bot('submitInput', {
    conversationId: project.conversationId, inputId: randomUUID(), surface: 'desktop', text: 'validation', ...params,
  });
  assert.equal(result.ok, false);
  assert.equal(result.code, code);
  return result;
}

export function png() {
  // A 96 × 96 blue swatch remains visible after the external engine preprocesses it.
  const data = 'iVBORw0KGgoAAAANSUhEUgAAAGAAAABgCAIAAABt+uBvAAAAj0lEQVR42u3QMQ0AAAgDsKnAGv49IAAHnFxNqqCpHg5R'
    + 'IEiQIEGCBAkShCBBggQJEiRIEIIECRIkSJAgQQgSJEiQIEGCBAlCkCBBggQJEiQIQYIECRIkSJAgBAkSJEiQIEGCBCFI'
    + 'kCBBggQJEoQgQYIECRIkSBCCBAkSJEiQIEGCECRIkCBBggQJQpAgQX8WmEum4IwueXQAAAAASUVORK5CYII=';
  return { id: randomUUID(), kind: 'image', mimeType: 'image/png', name: 'swatch.png',
    size: Buffer.from(data, 'base64').length, dataUrl: 'data:image/png;base64,' + data };
}

export function exactReply(outcome, expected) {
  assert.equal(outcome.reply?.content.trim(), expected);
}
