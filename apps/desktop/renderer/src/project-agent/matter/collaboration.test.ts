import assert from 'node:assert/strict';
import test from 'node:test';
import {
  artifactEmptyCopy,
  artifactFailureCopy,
  canQuickCancelMatter,
  diffArtifactPath,
  matterCancelConfirmCopy,
  matterCancelReason,
  matterDossierVisible,
  matterForceCloseReason,
  matterHasLiveRun,
  matterQuickCancelRequest,
  matterRevisionVisible,
  mergeMatterEvents,
  openTimelineArtifact,
  parseDiffDocument,
  readMatterArtifact,
  reportReadTarget,
  resolveReportPath,
  submitMatterRevision,
  type RevisionDraft,
} from './collaboration.ts';

const page = (offset: number, text: string, totalBytes: number, truncated: boolean) => ({
  ok: true as const,
  version: 1 as const,
  matterId: 'matter-1',
  relativePath: 'report.md',
  offset,
  totalBytes,
  sha256: 'abc',
  text,
  truncated,
});

test('read_artifact continues from the byte offset until the document is complete', async () => {
  const calls: Array<[number, number]> = [];
  const loaded = await readMatterArtifact(async (offset, maxBytes) => {
    calls.push([offset, maxBytes]);
    if (offset === 0) return page(0, '你', 6, true);
    return page(3, '好呀', 6, false);
  });
  assert.deepEqual(calls.map(call => call[0]), [0, 3]);
  assert.ok(calls.every(([, size]) => size > 0 && size <= 65536));
  assert.equal(loaded.text, '你好呀');
  assert.equal(loaded.truncated, false);
  assert.equal(loaded.totalBytes, 6);
});

test('a document past the budget keeps an explicit remainder', async () => {
  const loaded = await readMatterArtifact(async offset => page(offset, 'x'.repeat(8), 24, true), 16);
  assert.equal(loaded.text.length, 16);
  assert.equal(loaded.truncated, true);
});

test('events afterSeq merge by sequence without dropping earlier rows', () => {
  const first = [{ seq: 1, eventId: 'a' }, { seq: 2, eventId: 'b' }];
  const next = [{ seq: 2, eventId: 'b2' }, { seq: 4, eventId: 'd' }];
  assert.deepEqual(mergeMatterEvents(first, next).map(event => event.eventId), ['a', 'b2', 'd']);
});

test('request_revision keeps the draft on conflict and retries the same operation', async () => {
  const draft: RevisionDraft = { body: '请补上失败路径', mustFix: ['保留输入'], operationId: 'rev-1', expectedRevision: 3 };
  const seen: RevisionDraft[] = [];
  const conflict = await submitMatterRevision(async current => {
    seen.push(current);
    return { ok: false, code: 'REVISION_CONFLICT', revision: 4 };
  }, draft);
  assert.equal(conflict.status, 'conflict');
  if (conflict.status !== 'conflict') return;
  assert.equal(conflict.revision, 4);
  assert.equal(conflict.draft.body, draft.body);
  assert.equal(conflict.draft.operationId, 'rev-1');
  const accepted = await submitMatterRevision(async current => {
    seen.push(current);
    return { ok: true, version: 1, deduped: false, matterId: 'matter-1', eventId: 'event-1', seq: 8, lifecycleState: 'working', revision: 5 };
  }, { ...conflict.draft, expectedRevision: conflict.revision ?? draft.expectedRevision });
  assert.equal(accepted.status, 'accepted');
  assert.deepEqual(seen.map(item => [item.operationId, item.expectedRevision, item.body]), [
    ['rev-1', 3, '请补上失败路径'],
    ['rev-1', 4, '请补上失败路径'],
  ]);
});

test('a repeated successful revision with the same operation is reported as accepted', async () => {
  const draft: RevisionDraft = { body: 'same', mustFix: [], operationId: 'rev-same', expectedRevision: 1 };
  const receipt = { ok: true as const, version: 1 as const, deduped: true, matterId: 'matter-1', revision: 2 };
  const again = await submitMatterRevision(async () => receipt, draft);
  assert.equal(again.status, 'accepted');
  if (again.status === 'accepted') assert.equal(again.receipt.deduped, true);
});

test('a timeline chip opens a historical report until the source switch returns to the latest', () => {
  const opened = openTimelineArtifact('runs/run-1/report.v1.md');
  assert.equal(opened.tab, 'report');
  assert.equal(opened.source, 'report');
  assert.equal(resolveReportPath({
    source: opened.source ?? 'report', reportPath: opened.reportPath, latestReport: 'report.md', spec: 'spec.md',
  }), 'runs/run-1/report.v1.md');
  assert.equal(resolveReportPath({
    source: 'report', latestReport: 'report.md', spec: 'spec.md',
  }), 'report.md');
  assert.equal(resolveReportPath({
    source: 'spec', reportPath: 'runs/run-1/report.v1.md', latestReport: 'report.md', spec: 'spec.md',
  }), 'spec.md');
  assert.equal(openTimelineArtifact('diff.json').tab, 'diff');
});

test('diff.json without a ready status is not presented as zero changes', () => {
  assert.equal(parseDiffDocument('{"diffStatus":"unavailable","files":[]}').diffStatus, 'unavailable');
  const ready = parseDiffDocument('{"diffStatus":"ready","files":[{"path":"a.ts","status":"M","insertions":2,"deletions":1}]}');
  assert.equal(ready.files[0]?.status, 'M');
  assert.equal(parseDiffDocument('not-json').diffStatus, 'unavailable');
});

test('cancel and force close never require typed text', () => {
  assert.equal(matterCancelReason('', true), '用户手动取消');
  assert.equal(matterCancelReason('   ', false), 'Cancelled by user');
  assert.equal(matterCancelReason(' 已说清 ', true), '已说清');
  assert.equal(matterForceCloseReason('', true), '用户手动结案');
  assert.equal(matterForceCloseReason(' ', false), 'Closed by user');
  assert.equal(matterCancelConfirmCopy(3, false, true).title, '确认取消任务书 #3？');
  assert.equal(matterCancelConfirmCopy(3, true, true).detail, '将立即移入历史归档，无需填写理由');
  assert.equal(matterHasLiveRun([{ hostStatus: 'failed', state: 'settled' }]), false);
  assert.equal(matterHasLiveRun([{ hostStatus: 'running', state: 'running' }]), true);
  const request = matterQuickCancelRequest({
    workspaceId: 'ws', matterId: 'm', revision: 2, briefRevision: 1, reason: '', isZh: true, operationId: 'op',
  });
  assert.equal(request.method, 'cancel');
  assert.equal(request.reason, '用户手动取消');
  assert.equal(request.briefRevision, 1);
  assert.equal(canQuickCancelMatter({ status: 'pending', cancelSettling: false }), true);
  assert.equal(canQuickCancelMatter({ status: 'cancelled' }), false);
  assert.equal(canQuickCancelMatter({ status: 'delivered' }), false);
  assert.equal(canQuickCancelMatter({ status: 'in_progress', cancelSettling: true }), false);
  assert.equal(matterDossierVisible({}), false);
  assert.equal(matterDossierVisible({ latestSeq: 1 }), true);
  assert.equal(matterDossierVisible({ latestReportArtifact: { relativePath: 'report.md' } }), true);
  assert.equal(matterRevisionVisible({}), false);
  assert.equal(matterRevisionVisible({ lifecycleState: 'in_review' }), true);
  assert.deepEqual(reportReadTarget({ source: 'report' }), { empty: 'report' });
  assert.deepEqual(reportReadTarget({ source: 'spec' }), { empty: 'spec' });
  assert.deepEqual(reportReadTarget({ source: 'report', latestReportArtifact: { relativePath: 'report.md' } }), { read: 'report.md' });
  assert.equal(diffArtifactPath({}), null);
  assert.equal(diffArtifactPath({ explicitPath: 'runs/a.diff.json' }), 'runs/a.diff.json');
  const empty = artifactEmptyCopy('report', true);
  assert.equal(artifactFailureCopy('NOT_FOUND', 'report', true), empty);
  assert.equal(artifactFailureCopy('ARTIFACT_NOT_FOUND', 'report', true), empty);
  assert.equal(empty.includes('NOT_FOUND'), false);
  assert.equal(artifactFailureCopy('DENIED', 'report', true), null);
});
