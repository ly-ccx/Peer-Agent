import assert from 'node:assert/strict';
import { createHash, randomUUID } from 'node:crypto';
import { readFile, unlink, writeFile } from 'node:fs/promises';
import { isAbsolute, join, relative } from 'node:path';
import { until } from './core.mjs';
import { binding, probeFixture } from './fixtures.mjs';
import { accessLevel, exactReply, persistedTurn, transcript } from './turns.mjs';

export const matter = (project, method, params = {}, timeout) =>
  project.core.ok('project.matter.' + method, { workspaceId: project.workspaceId, ...params }, timeout);

export async function createMatter(project, title, goal = 'Verify the real live gate Matter') {
  const { matterId } = await matter(project, 'create', {
    operationId: randomUUID(), brief: { title, goal, doneMeans: 'The gate checks the actual host state' },
  });
  assert.ok(matterId);
  return matterId;
}

export async function externalLead(project, fixtures) {
  const [acp] = fixtures.runtimes;
  assert.equal((await probeFixture(project.core, acp)).admitted, true);
  await accessLevel(project, 'full_local');
  await project.select(binding(acp));
  const verifier = fixtures.runtimes[2];
  assert.equal((await probeFixture(project.core, verifier)).admitted, true);
  await project.core.ok('project.profile.update', {
    workspaceId: project.workspaceId, modelPolicy: { overrides: { verifier: {
      mode: 'fixed', modelProviderId: verifier.instanceId,
      target: { runtimeId: verifier.instanceId, modelId: verifier.model, reasoningEffort: verifier.effort },
    } } },
  });
  return acp;
}

async function dispatch(project, fixtures, mode = 'matter-dispatch') {
  await project.run(`[gate:${mode}]`);
  const row = (await fixtures.observations()).findLast(row => row.dispatch);
  assert.ok(row, 'Engine did not receive a Matter dispatch receipt');
  assert.ok(row.dispatch.matterId);
  return row.dispatch.matterId;
}

export async function seedLiveReport(box, project, fixtures, canary) {
  await writeFile(join(box.path, 'live-report.md'), '# Gate worker report\n\n' + canary + '\n', { mode: 0o600 });
  await externalLead(project, fixtures);
  await createMatter(project, 'Gate cancellation target');
  const matterId = await dispatch(project, fixtures);
  const detail = await until('live gate active Matter report', async () => {
    const detail = await matter(project, 'get', { matterId });
    return detail.matter.latestReportArtifact && detail;
  }, 30_000);
  assert.notEqual(detail.matter.status, 'delivered');
  const report = await matter(project, 'read_artifact', { matterId, relativePath: 'report' });
  assert.ok(report.text.includes(canary));
  return { matterId, number: detail.matter.number, title: detail.matter.title };
}

async function assertMountRetired(box) {
  const path = join(box.path, 'retired-mcp-mount.json');
  const { url, authorization } = JSON.parse(await readFile(path, 'utf8'));
  await unlink(path);
  return until('revoked Peer Control mount', async () => {
    try {
      const response = await fetch(url, {
        method: 'POST', headers: { Authorization: authorization, 'Content-Type': 'application/json' },
        body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'tools/call', params: {
          name: 'matter_list', arguments: {}, _meta: { progressToken: 'after-turn' },
        } }),
        signal: AbortSignal.timeout(1000),
      });
      const body = await response.json();
      return body.error?.message === 'SCOPE_REVOKED' && 'scope-revoked';
    } catch (error) {
      if (error.cause?.code === 'ECONNREFUSED') return 'listener-closed';
      throw error;
    }
  });
}

function allMatterRows(list) {
  return ['active', 'needsYou', 'delivered', 'cancelled']
    .flatMap(key => Array.isArray(list[key]) ? list[key] : []);
}

export async function projections(project, matterId, { noThreadText, sessionId } = {}) {
  const scope = { matterId };
  const [main, thread, list, detail, sessions] = await Promise.all([
    project.bot('readConversation', { conversationId: project.conversationId, view: 'interactions' }),
    project.bot('readConversation', scope),
    matter(project, 'list'),
    matter(project, 'get', scope),
    project.bot('listSessions', { includeArchived: true }),
  ]);
  assert.equal(main.ok, true);
  assert.ok(thread.ok || thread.code === 'MATTER_HISTORY_WITHHELD');
  assert.equal(sessions.ok, true);
  const listed = allMatterRows(list).find(row => row.matterId === matterId);
  assert.ok(listed, 'Matter missing from project.matter.list');
  assert.equal(listed.status, detail.matter.status);
  if (listed.activeRunId !== undefined) assert.equal(listed.activeRunId, detail.matter.activeRunId);
  if (thread.matter?.status !== undefined) assert.equal(thread.matter.status, detail.matter.status);
  assert.ok(main.messages.every(row => row.matterId !== matterId || row.card === 'matter_delivery'));
  if (noThreadText) assert.ok(main.messages.every(row => !row.content?.includes(noThreadText)));
  const run = detail.runs.find(row => !sessionId || row.sessionId === sessionId);
  const session = sessions.sessions.find(row => row.sessionId === (sessionId ?? run?.sessionId));
  if (sessionId) assert.ok(session, 'Worker is missing from listSessions');
  return { main, thread, listed, detail, session, run };
}

export async function matterDelivery({ box, project, fixtures }) {
  assert.ok(!box.env.PEER_MODEL_API_KEY);
  await externalLead(project, fixtures);
  assert.equal((await project.core.call('classic.llm.catalog')).some(row => row.available), false);
  await createMatter(project, 'Gate cancellation target');
  const [acp, codex, claude] = fixtures.runtimes;
  for (const runtime of [codex, claude]) {
    assert.equal((await probeFixture(project.core, runtime)).admitted, true);
    await project.select(binding(runtime));
    exactReply(await project.run('[gate:matter-admission]'), 'Peer Control Matter read');
  }
  await project.select(binding(acp));
  await createMatter(project, 'Matter number padding one');
  await createMatter(project, 'Matter number padding two');
  const dispatchRow = await dispatch(project, fixtures);
  const report = await until('external worker report produced in its own worktree', async () =>
    (await fixtures.observations()).find(row => row.report));
  const checkout = relative(box.dataHome, report.cwd);
  assert.ok(!checkout.startsWith('..') && !isAbsolute(checkout));
  assert.match(checkout, /(?:^|\/)goal-plans\/worktrees\//);
  const reportOnDisk = await readFile(report.report);
  assert.ok(reportOnDisk.length > 20_000 && reportOnDisk.length < 22_000);
  assert.match(reportOnDisk.toString('utf8'), /GATE_WORKER_DELIVERED_8842/);
  assert.match(reportOnDisk.toString('utf8'), /GATE_WORKER_REPORT_TAIL_4298/);
  const matterThread = { conversationId: dispatchRow };
  const wake = await until('automatic external wake report', async () =>
    (await transcript(box, matterThread).catch(error => {
      if (error.code === 'ENOENT') return [];
      throw error;
    })).find(row => row.kind === 'agent_reply' && row.turnKind === 'wake'
      && row.content.includes('Background Worker completed')), 30_000);
  assert.equal(wake.proactive, true);
  assert.equal(wake.meta.runtimeIdentity.runRuntimeKind, 'acp');
  assert.ok(wake.meta.wakeEventIds.length > 0);
  await persistedTurn(box, matterThread, wake.turnId);
  const resume = (await transcript(box, matterThread)).find(row => row.turnId === wake.turnId && row.runtimeProtocol?.phase === 'dispatch');
  const follow = await project.submit('[gate:after-wake]', { matterId: dispatchRow, conversationId: undefined });
  await until('persisted Matter continuation', async () =>
    (await transcript(box, matterThread)).find(row => row.replyTo?.includes(follow)
      && row.kind === 'agent_reply' && row.content === 'acp:after-wake'));
  assert.ok((await fixtures.observations()).some(row => row.resume === resume.runtimeProtocol.sessionId));
  const note = 'GATE_THREAD_NOTE_9328';
  const noteId = await createMatter(project, 'Isolated Matter thread');
  const noteAnchor = await project.submit(note, { matterId: noteId, conversationId: undefined });
  await until('Matter input appears only in its own thread', async () =>
    (await project.bot('readConversation', { matterId: noteId })).messages?.some(row => row.id === noteAnchor));
  const separate = await projections(project, noteId, { noThreadText: note });
  assert.ok(JSON.stringify(separate.thread.messages).includes(note));
  const cancelId = await dispatch(project, fixtures, 'matter-crash');
  await until('second Matter has its own running Worker', async () => {
    const snapshot = await matter(project, 'get', { matterId: cancelId });
    return snapshot.matter.activeRunId && snapshot.runs.some(run => run.state === 'running');
  });
  const closed = await project.run(`[gate:matter-close] resolve=${dispatchRow} cancel=${cancelId}`);
  exactReply(closed, 'Matters settled');
  const retiredMount = await assertMountRetired(box);
  const cancelled = await projections(project, cancelId, { noThreadText: note });
  assert.equal(cancelled.detail.matter.status, 'cancelled');
  assert.ok(cancelled.detail.matter.activeRunId == null);
  assert.equal(cancelled.thread.code, 'MATTER_HISTORY_WITHHELD');
  const delivered = await projections(project, dispatchRow);
  assert.equal(delivered.detail.matter.status, 'delivered');
  assert.ok(delivered.detail.runs.every(run => run.state !== 'running'));
  assert.ok(delivered.session, 'Delivered Worker missing from listSessions');
  assert.ok(!(await transcript(box, project)).some(row => row.meta?.errorCode === 'MODEL_UNAVAILABLE'));
  const observations = await fixtures.observations();
  const reportPaging = observations.find(row => row.reportPaging)?.reportPaging;
  assert.deepEqual(reportPaging, { bytes: reportOnDisk.length, nextOffset: 16 * 1024 - 2,
    sha256: createHash('sha256').update(reportOnDisk).digest('hex') });
  const tools = observations.filter(row => row.tool);
  assert.equal(tools.filter(row => row.tool === 'matter_cancel' && row.ok && row.evidence).length, 2);
  return { delivered: dispatchRow, cancelled: cancelId, wakeTurnId: wake.turnId, retiredMount, reportPaging, tools: tools.map(row => row.tool) };
}
