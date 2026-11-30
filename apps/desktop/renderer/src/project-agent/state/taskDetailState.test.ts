import test from 'node:test';
import assert from 'node:assert/strict';
import { mergeTaskDetail, settleTaskReport, taskProgressPreview, taskWorkspaceSession } from './taskDetailState.ts';
import { createI18n } from '@peer-agent/i18n';
import type { TaskConversationContext } from './taskConversationState';
import { readDrawerSession } from './drawerState.ts';

test('verification belongs to its task and source revision; report retention cannot revive a stale pass', () => {
  const verification = { sessionId: 'work', outcome: 'passed', checks: [], reviewAttempts: [], outputs: [] };
  const detail = readDrawerSession({ sessionId: 'work', sourceRevision: 'source-1', observationRevision: 'review-1', report: { verification } })!;
  const selected = readDrawerSession({ sessionId: 'work', sourceRevision: 'source-1', observationRevision: 'review-1' })!;
  assert.equal(mergeTaskDetail(selected, detail)!.verification?.outcome, 'passed');
  assert.equal(mergeTaskDetail({ ...selected, sourceRevision: 'source-2' }, detail)!.verification, undefined);
  assert.equal(mergeTaskDetail({ ...selected, observationRevision: 'review-2' }, detail)!.verification, undefined);
  assert.equal(readDrawerSession({ sessionId: 'other', report: { verification } })!.verification, undefined);
  assert.equal(readDrawerSession({ sessionId: 'work', report: { verification: { ...verification, outcome: 'invented' } } })!.verification, undefined);
});

test('a compact list cannot hide a fetched report or overwrite its evidence', () => {
  const selected = readDrawerSession({ sessionId: 'work', status: 'running' })!;
  const detail = readDrawerSession({ sessionId: 'work', status: 'queued', report: { summary: 'Read the project files', evidenceRefs: ['actual'] } })!;
  const merged = mergeTaskDetail(selected, detail)!;
  assert.equal(merged.status, 'running');
  assert.equal(merged.summary, 'Read the project files');
  assert.deepEqual(merged.evidenceRefs, ['actual']);
});

test('a retained verification detail cannot revive activity after the current projection moves to awaiting report', () => {
  const selected = readDrawerSession({ sessionId: 'work', status: 'result_ready', sourceRevision: 'new',
    followUp: { owner: 'bot', inCurrentList: true, reason: 'awaiting_acceptance_technical' } })!;
  const detail = readDrawerSession({ sessionId: 'work', status: 'verifying', verificationActive: true, sourceRevision: 'old',
    verificationProgress: { continuationId: 'old', observationCount: 2, startedAt: '2026-11-26T10:00:00Z',
      lastProgressAt: '2026-11-26T10:01:00Z', phase: 'tools' },
    report: { evidenceRefs: ['existing-evidence'] } })!;
  const merged = mergeTaskDetail(selected, detail)!;
  assert.equal(merged.verificationActive, undefined);
  assert.equal(merged.verificationProgress, undefined);
  assert.deepEqual(merged.evidenceRefs, ['existing-evidence']);
  assert.equal(taskProgressPreview(merged, null, createI18n('zh-CN')), '等待主 Bot 汇报结果');
});
test('another task report never leaks into a newly selected task', () => {
  const selected = readDrawerSession({ sessionId: 'new', status: 'running' })!;
  const detail = readDrawerSession({ sessionId: 'old', report: { summary: 'Other work' } })!;
  assert.equal(mergeTaskDetail(selected, detail), selected);
  assert.equal(mergeTaskDetail(null, detail), detail);
  assert.equal(mergeTaskDetail(null, null), null);
});
test('read failures preserve a matching report, while deletion and foreign replies cannot restore it', () => {
  const old = readDrawerSession({ sessionId: 'old', report: { summary: 'Previous report' } })!;
  assert.deepEqual(settleTaskReport('old', null, old), { detail: old, state: 'unavailable' });
  assert.deepEqual(settleTaskReport('old', { ok: false, code: 'NOT_FOUND' }, old), { detail: null, state: 'unavailable' });
  assert.equal(settleTaskReport('new', { ok: true, session: old }, old).detail, null);
  assert.equal(settleTaskReport('old', { ok: true, session: { sessionId: 'old', status: 'running' } }, old).state, 'ready');
});

test('compact progress keeps current stop and resource blockers ahead of an old successful note', () => {
  const i18n = createI18n('zh-CN');
  const note: TaskConversationContext = { workspaceId: 'w', sessionId: 'work', messageId: 'reply',
    content: 'Earlier result is ready', createdAt: '2026-10-29T00:00:00Z', question: null };
  for (const status of ['cancelled', 'stopping', 'awaiting_outcome']) {
    const session = readDrawerSession({ sessionId: 'work', status })!;
    assert.notEqual(taskProgressPreview(session, note, i18n), note.content);
  }
  const queued = readDrawerSession({ sessionId: 'work', status: 'queued', resourceBlocker: {
    kind: 'protection', code: 'execution_stop_unconfirmed', resourceRef: 'directory:/synthetic', claimId: 'claim',
  } })!;
  assert.equal(taskProgressPreview(queued, note, i18n), i18n.t('projectAgent.drawer.resourceStopUnconfirmed'));
});

test('compact progress uses a matching reply, not task instructions or another task report', () => {
  const i18n = createI18n('zh-CN');
  const session = readDrawerSession({ sessionId: 'work', status: 'running', report: { taskBrief: 'Implement this goal' } })!;
  const note: TaskConversationContext = { workspaceId: 'w', sessionId: 'work', messageId: 'reply',
    content: 'Draft saved.\nIndependent review remains pending.', createdAt: '2026-10-29T00:00:00Z', question: null };
  assert.equal(taskProgressPreview(session, note, i18n), i18n.t('projectAgent.drawer.task.progressNote', { content: 'Draft saved. Independent review remains pending.' }));
  assert.equal(taskProgressPreview(session, { ...note, sessionId: 'other' }, i18n), i18n.t('projectAgent.drawer.task.progressPending'));
  assert.equal(taskProgressPreview(session, null, i18n), i18n.t('projectAgent.drawer.task.progressPending'));
});

test('working plan merges matching detail and survives a detail payload without plans', () => {
  const progress = {
    epoch: 0, revision: 1, updatedAt: '2026-11-27T00:00:00Z',
    total: 1, completed: 0, blocked: 0, steps: [{ title: 'Read', status: 'pending' }],
  };
  const selected = readDrawerSession({ sessionId: 'work', workingPlan: progress })!;
  const detail = readDrawerSession({ sessionId: 'work', workingPlan: { ...progress, revision: 2 } })!;
  const noPlan = readDrawerSession({ sessionId: 'work' })!;
  assert.equal(mergeTaskDetail(selected, detail)?.workingPlan, detail.workingPlan);
  assert.equal(mergeTaskDetail(selected, noPlan)?.workingPlan, selected.workingPlan);
  assert.equal(mergeTaskDetail(noPlan, detail)?.workingPlan, detail.workingPlan);
  assert.equal(mergeTaskDetail(selected, { ...detail, sessionId: 'other' })?.workingPlan, selected.workingPlan);
});

test('the workspace shares a completed verdict with its header only while the report is current', () => {
  const verification = { sessionId: 'work', outcome: 'passed', checks: [], reviewAttempts: [], outputs: [] };
  const detail = readDrawerSession({ sessionId: 'work', observationRevision: 'review-1', report: { verification } })!;
  const live = readDrawerSession({ sessionId: 'work', observationRevision: 'review-1', status: 'result_ready' })!;
  const report = { detail, state: 'ready' as const, refresh() {} };
  const i18n = createI18n('en');
  assert.equal(taskWorkspaceSession(live, report, true, i18n)?.verification?.outcome, 'passed');
  assert.equal(taskWorkspaceSession(live, { ...report, state: 'unavailable' }, true, i18n)?.verification, undefined);
  assert.equal(taskWorkspaceSession(live, report, false, i18n)?.verification, undefined);
  assert.equal(taskWorkspaceSession({ ...live, status: 'running' }, report, true, i18n)?.verification, undefined);
  assert.equal(taskWorkspaceSession({ ...live, observationRevision: 'review-2' }, report, true, i18n)?.verification, undefined);
});
