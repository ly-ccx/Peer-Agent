import assert from 'node:assert/strict';
import test from 'node:test';
import {
  mergeMatterEvents,
  openTimelineArtifact,
  parseDiffDocument,
  readMatterArtifact,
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
