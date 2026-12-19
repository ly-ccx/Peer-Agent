import assert from 'node:assert/strict';
import { createHash, randomUUID } from 'node:crypto';
import { lstat, readFile, unlink, writeFile } from 'node:fs/promises';
import { isAbsolute, join, relative } from 'node:path';
import { until } from './core.mjs';
import { binding, probeFixture } from './fixtures.mjs';
import { accessLevel, exactReply, transcript } from './turns.mjs';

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

export async function projections(project, matterId, { sessionId } = {}) {
  const scope = { matterId };
  const [main, thread, list, detail, sessions] = await Promise.all([
    project.bot('readConversation', { conversationId: project.conversationId, view: 'interactions' }),
    project.bot('readConversation', scope),
    matter(project, 'list'),
    matter(project, 'get', scope),
    project.bot('listSessions', { includeArchived: true }),
  ]);
  assert.equal(main.ok, true);
  assert.equal(thread.code, 'HistoricalSourceUnavailable');
  const projection = await project.projection();
  const item = projection.items.find(row => row.matterId === matterId);
  assert.ok(item);
  for (const id of item.actionIds) assert.ok(projection.actions.some(a => a.actionId === id));
  assert.equal(sessions.ok, true);
  const listed = allMatterRows(list).find(row => row.matterId === matterId);
  assert.ok(listed, 'Matter missing from project.matter.list');
  assert.equal(listed.status, detail.matter.status);
  if (listed.activeRunId !== undefined) assert.equal(listed.activeRunId, detail.matter.activeRunId);
  assert.equal(main.conversationId, project.conversationId);
  if (item.timeline.messageId) {
    const receipts = main.messages.filter(row => row.id === item.timeline.messageId);
    assert.equal(receipts.length, 1);
    assert.ok(projection.rail.some(row => row.resultId === item.resultId && row.foldedIntoMessageId === item.timeline.messageId));
  }
  const run = detail.runs.find(row => !sessionId || row.sessionId === sessionId);
  const session = sessions.sessions.find(row => row.sessionId === (sessionId ?? run?.sessionId));
  if (sessionId) assert.ok(session, 'Worker is missing from listSessions');
  return { main, thread, listed, detail, session, run, item, projection };
}

export async function matterDelivery({ box, project, fixtures, restart }) {
  assert.ok(!box.env.PEER_MODEL_API_KEY);
  await externalLead(project, fixtures);
  assert.equal((await project.core.call('classic.llm.catalog')).some(row => row.available), false);
  const cancelId = await createMatter(project, 'Gate cancellation target');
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
  const direct = await project.bot('submitInput', {matterId:dispatchRow, conversationId:dispatchRow, inputId:randomUUID(), text:'blocked'});
  assert.equal(direct.code, 'UPGRADE_REQUIRED');
  const receipt = await until('one logical receipt', async () => {
    const view = await project.projection();
    const item = view.items.find(row => row.matterId === dispatchRow);
    if (!item?.timeline.messageId || item.timeline.status !== 'acked') return;
    const { main } = await projections(project, dispatchRow);
    return main.messages.find(row => row.id === item.timeline.messageId);
  }, 30000);
  await assert.rejects(lstat(join(box.dataHome, 'conversations', dispatchRow + '.jsonl')), {code:'ENOENT'});
  const observationsAtReceipt = await fixtures.observations();
  const receipts = observationsAtReceipt.filter(row => row.receipt);
  assert.equal(receipts.length, 1);
  assert.equal(observationsAtReceipt.filter(row => row.session === receipts[0].session || row.resume === receipts[0].session).length, 1);
  assert.match(receipt.content, /Gate Worker report received/);
  // Reopen at the acknowledged boundary and prove the fresh receipt cannot replay.
  await restart();
  const reopened = await projections(project, dispatchRow);
  assert.equal(reopened.item.timeline.messageId, receipt.id);
  const activeId = await dispatch(project, fixtures, 'matter-crash');
  await until('second Matter has its own running Worker', async () => {
    const snapshot = await matter(project, 'get', { matterId: activeId });
    return snapshot.matter.activeRunId && snapshot.runs.some(run => run.state === 'running');
  });
  const closed = await project.run(`[gate:matter-close] resolve=${dispatchRow} cancel=${cancelId} active=${activeId}`);
  exactReply(closed, 'Matters settled');
  const retiredMount = await assertMountRetired(box);
  const fenced = await projections(project, activeId);
  assert.equal(fenced.run.state, 'unknown');
  assert.notEqual(fenced.detail.matter.status, 'cancelled');
  const cancelled = await projections(project, cancelId);
  assert.equal(cancelled.detail.matter.status, 'cancelled');
  assert.ok(cancelled.detail.matter.activeRunId == null);
  assert.equal(cancelled.thread.code, 'HistoricalSourceUnavailable');
  const delivered = await projections(project, dispatchRow);
  assert.equal(delivered.detail.matter.status, 'delivered');
  assert.ok(delivered.detail.runs.every(run => run.state !== 'running'));
  assert.ok(delivered.session, 'Delivered Worker missing from listSessions');
  assert.ok(!(await transcript(box, project)).some(row => row.meta?.errorCode === 'MODEL_UNAVAILABLE'));
  const observations = await fixtures.observations();
  assert.equal(observations.filter(row => row.receipt).length, 1);
  const reportPaging = observations.find(row => row.reportPaging)?.reportPaging;
  assert.deepEqual(reportPaging, { bytes: reportOnDisk.length, nextOffset: 16 * 1024 - 2,
    sha256: createHash('sha256').update(reportOnDisk).digest('hex') });
  const tools = observations.filter(row => row.tool);
  assert.equal(tools.filter(row => row.tool === 'matter_cancel' && row.ok && row.evidence).length, 2);
  return { delivered: dispatchRow, cancelled: cancelId, receiptMessageId: receipt.id, retiredMount, reportPaging, tools: tools.map(row => row.tool) };
}
