import assert from 'node:assert/strict';
import test from 'node:test';
import {
  artifactEmptyCopy,
  artifactFailureCopy,
  buildLiveRunProgress,
  canQuickCancelMatter,
  diffArtifactPath,
  foldMatterTimelineMilestones,
  foldedStatusUpdatesLabel,
  formatWorkerEvent,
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
  parseWorkerEvents,
  readMatterArtifact,
  reportReadTarget,
  resolveDossierTab,
  resolveReportPath,
  statusChangeSummary,
  submitMatterRevision,
  workerEventsSummary,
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
  assert.deepEqual(openTimelineArtifact('spec.md'), { tab: 'spec', source: 'spec' });
  assert.equal(resolveDossierTab(undefined), 'report');
  assert.equal(resolveDossierTab('spec'), 'spec');
  assert.equal(resolveDossierTab('diff'), 'diff');
  assert.equal(resolveDossierTab('timeline'), 'timeline');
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

test('foldMatterTimelineMilestones folds 4 consecutive blank status_changed rows and preserves meaningful events', () => {
  const activities = [
    {
      activityId: 'act-created', seq: 1, kind: 'created', actorKind: 'user', body: '',
      payload: {}, createdAt: '2026-12-10T00:20:00.000Z',
    },
    {
      activityId: 'act-status-1', seq: 2, kind: 'status_changed', actorKind: 'host', body: '',
      payload: {}, createdAt: '2026-12-10T00:21:00.000Z',
    },
    {
      activityId: 'act-status-2', seq: 3, kind: 'status_changed', actorKind: 'host', body: '',
      payload: {}, createdAt: '2026-12-10T00:21:05.000Z',
    },
    {
      activityId: 'act-status-3', seq: 4, kind: 'status_changed', actorKind: 'host', body: '',
      payload: {}, createdAt: '2026-12-10T00:21:10.000Z',
    },
    {
      activityId: 'act-status-4', seq: 5, kind: 'status_changed', actorKind: 'host', body: '',
      payload: {}, createdAt: '2026-12-10T00:21:15.000Z',
    },
  ];
  const folded = foldMatterTimelineMilestones({ activities, events: [], isZh: true, botName: 'peer-dev' });
  assert.equal(folded.length, 2);
  assert.equal(folded[0]?.kind, 'status_changed');
  assert.equal(folded[0]?.foldedCount, 3);
  assert.equal(foldedStatusUpdatesLabel(folded[0]!.foldedCount, true), '已合并 3 条重复状态同步');
  assert.equal(foldedStatusUpdatesLabel(folded[0]!.foldedCount, false), '3 repeated status updates folded');
  assert.equal(foldedStatusUpdatesLabel(1, false), '1 repeated status update folded');
  assert.equal(folded[1]?.kind, 'created');
});

test('foldMatterTimelineMilestones keeps status transition info, bodies, evidence refs and dedupes collaboration events', () => {
  assert.equal(statusChangeSummary({ from: 'in_progress', to: 'failed' }, true), '推进中 → 执行失败');
  assert.equal(statusChangeSummary({ from: 'in_progress', to: 'failed', reason: '策略拦截' }, true), '推进中 → 执行失败 · 策略拦截');
  assert.equal(statusChangeSummary({ from: 'working', to: 'blocked' }, false), 'In progress → Blocked');

  const activities = [
    {
      activityId: 'act-created', seq: 1, kind: 'created', actorKind: 'user', body: '',
      payload: {}, createdAt: '2026-12-10T00:20:00.000Z',
    },
    {
      activityId: 'ev-run', seq: 2, kind: 'worker_coordination', actorKind: 'main_bot',
      body: '已在 Peer-Agent 创建独立 worktree 并写入 spec.md。',
      payload: { eventId: 'ev-run' }, createdAt: '2026-12-10T00:21:00.000Z',
    },
    {
      activityId: 'act-transition', seq: 3, kind: 'status_changed', actorKind: 'host', body: '',
      payload: { from: 'in_progress', to: 'failed' }, createdAt: '2026-12-10T00:22:00.000Z',
    },
    {
      activityId: 'act-evidence', seq: 4, kind: 'status_changed', actorKind: 'host', body: '',
      payload: { evidenceRefs: ['docs/verification.md'] }, createdAt: '2026-12-10T00:22:10.000Z',
    },
    {
      activityId: 'act-body', seq: 5, kind: 'status_changed', actorKind: 'host', body: '工作树写入被策略拦截',
      payload: {}, createdAt: '2026-12-10T00:22:20.000Z',
    },
    {
      activityId: 'act-settled', seq: 6, kind: 'run_settled', actorKind: 'host', body: '',
      payload: { state: 'failed' }, createdAt: '2026-12-10T00:22:30.000Z',
    },
  ];
  const events = [
    {
      seq: 1, eventId: 'ev-run', kind: 'run_started', authorRole: 'parent_bot',
      body: '已在 Peer-Agent 创建独立 worktree 并写入 spec.md。',
      artifactPath: 'spec.md',
      createdAt: '2026-12-10T00:21:00.000Z',
    },
  ];

  const merged = foldMatterTimelineMilestones({ activities, events, isZh: true, botName: 'peer-dev' });
  // ev-run is deduplicated into the collaboration event (preserving artifactPath and botName)
  assert.equal(merged.length, 6);
  const runEvent = merged.find(item => item.event?.eventId === 'ev-run');
  assert.ok(runEvent);
  assert.equal(runEvent?.source, 'event');
  assert.equal(runEvent?.actor, 'peer-dev');
  assert.equal(runEvent?.artifactPath, 'spec.md');
  assert.ok(runEvent?.activity, 'retains linked activity for quoting');

  // status_changed with transition summary, evidenceRefs, and body are all preserved (not folded)
  const transition = merged.find(item => item.activity?.activityId === 'act-transition');
  assert.equal(transition?.body, '推进中 → 执行失败');
  assert.equal(transition?.tone, 'highlight');
  const withEvidence = merged.find(item => item.activity?.activityId === 'act-evidence');
  assert.deepEqual(withEvidence?.evidenceRefs, ['docs/verification.md']);
  const withBody = merged.find(item => item.activity?.activityId === 'act-body');
  assert.equal(withBody?.body, '工作树写入被策略拦截');
  assert.ok(merged.some(item => item.kind === 'run_settled'));
  assert.ok(merged.some(item => item.kind === 'created'));
});

test('foldMatterTimelineMilestones folds consecutive repeated running status_changed spam from historical records', () => {
  const activities = [
    {
      activityId: 'act-created', seq: 1, kind: 'created', actorKind: 'user', body: '',
      payload: {}, createdAt: '2026-12-13T09:00:00.000Z',
    },
    {
      activityId: 'act-queued-to-running', seq: 2, kind: 'status_changed', actorKind: 'host', body: '',
      payload: { previousState: 'queued', previousHostStatus: 'queued', from: 'queued', to: 'running', state: 'running', hostStatus: 'running' },
      createdAt: '2026-12-13T09:00:05.000Z',
    },
    ...Array.from({ length: 6 }, (_, index) => ({
      activityId: `act-running-spam-${index}`,
      seq: 3 + index,
      kind: 'status_changed',
      actorKind: 'host',
      body: '',
      payload: { state: 'running', hostStatus: 'running', updatedAt: `2026-12-13T09:01:0${index}.000Z` },
      createdAt: `2026-12-13T09:01:0${index}.000Z`,
    })),
    {
      activityId: 'act-tool-1', seq: 9, kind: 'status_changed', actorKind: 'host', body: '',
      payload: {
        state: 'running',
        hostStatus: 'running',
        workerEvents: [{ kind: 'tool', stepId: 's1', name: 'run_command', state: 'running' }],
      },
      createdAt: '2026-12-13T09:02:00.000Z',
    },
    {
      activityId: 'act-tool-2', seq: 10, kind: 'status_changed', actorKind: 'host', body: '',
      payload: {
        state: 'running',
        hostStatus: 'running',
        workerEvents: [{ kind: 'tool', stepId: 's1', name: 'run_command', state: 'running' }],
      },
      createdAt: '2026-12-13T09:02:05.000Z',
    },
    {
      activityId: 'act-approval', seq: 11, kind: 'status_changed', actorKind: 'host', body: '',
      payload: {
        previousState: 'running',
        previousHostStatus: 'running',
        state: 'waiting',
        hostStatus: 'awaiting_approval',
      },
      createdAt: '2026-12-13T09:03:00.000Z',
    },
  ];

  const folded = foldMatterTimelineMilestones({ activities, events: [], isZh: true, botName: 'peer-dev' });
  assert.equal(folded.length, 5);
  assert.equal(folded[0]?.body, '推进中 → 等待审批');
  assert.equal(folded[0]?.foldedCount, 0);
  assert.equal(folded[1]?.body, '正在调用工具 run_command');
  assert.equal(folded[1]?.foldedCount, 1);
  assert.equal(folded[2]?.body, '推进中');
  assert.equal(folded[2]?.foldedCount, 5);
  assert.equal(foldedStatusUpdatesLabel(folded[2]!.foldedCount, true), '已合并 5 条重复状态同步');
  assert.equal(folded[3]?.body, '排队中 → 推进中');
  assert.equal(folded[3]?.foldedCount, 0);
  assert.equal(folded[4]?.kind, 'created');
});

test('workerEvents helpers and statusChangeSummary produce readable progress for tool, text, and approval events', () => {
  const longText = '正在分析 '.repeat(30);
  const parsed = parseWorkerEvents([
    { kind: 'text', preview: `第一行\n  第二行  ${longText}` },
    { kind: 'tool', stepId: 's1', name: 'edit_file', state: 'completed' },
    { kind: 'tool', stepId: 's2', name: 'run_command', state: 'running' },
    { kind: 'approval', approvalId: 'ap-1' },
    { kind: 'text', preview: '   ' },
    { kind: 'tool', stepId: 's3', name: '', state: 'running' },
  ]);
  assert.equal(parsed.length, 4);
  assert.equal(formatWorkerEvent({ kind: 'tool', stepId: 's1', name: 'run_command', state: 'running' }, true), '正在调用工具 run_command');
  assert.equal(formatWorkerEvent({ kind: 'tool', stepId: 's1', name: 'edit_file', state: 'completed' }, true), '工具 edit_file 已完成');
  assert.equal(formatWorkerEvent({ kind: 'tool', stepId: 's1', name: 'cargo_test', state: 'failed' }, false), 'Tool cargo_test failed');
  assert.equal(formatWorkerEvent({ kind: 'approval', approvalId: 'ap-1' }, true), '等待审批');
  assert.equal(formatWorkerEvent({ kind: 'approval', approvalId: 'ap-1' }, false), 'Awaiting approval');

  const textSummary = workerEventsSummary([{ kind: 'text', preview: longText }], true);
  assert.ok(textSummary.endsWith('…'));
  assert.ok([...textSummary].length <= 96);

  assert.equal(
    workerEventsSummary([
      { kind: 'text', preview: '检查 host.rs 逻辑' },
      { kind: 'tool', stepId: 's1', name: 'run_command', state: 'running' },
    ], true),
    '正在调用工具 run_command · 检查 host.rs 逻辑',
  );
  assert.equal(
    workerEventsSummary([
      { kind: 'tool', stepId: 's1', name: 'run_command', state: 'running' },
      { kind: 'approval', approvalId: 'ap-1' },
    ], true),
    '等待审批 · 正在调用工具 run_command',
  );

  // Real transitions win over workerEvents; same-state historical rows extract workerEvents.
  assert.equal(
    statusChangeSummary({
      previousState: 'running',
      previousHostStatus: 'running',
      state: 'running',
      hostStatus: 'verifying',
      workerEvents: [{ kind: 'tool', stepId: 's1', name: 'edit_file', state: 'completed' }],
    }, true),
    '推进中 → 核验中',
  );
  assert.equal(
    statusChangeSummary({
      state: 'running',
      hostStatus: 'running',
      workerEvents: [{ kind: 'tool', stepId: 's1', name: 'edit_file', state: 'completed' }],
    }, true),
    '工具 edit_file 已完成',
  );

  const live = buildLiveRunProgress([
    {
      sessionId: 'run-settled',
      followUpEpoch: 0,
      role: 'worker',
      state: 'settled',
      hostStatus: 'result_ready',
    },
    {
      sessionId: 'run-live',
      followUpEpoch: 0,
      role: 'worker',
      state: 'running',
      hostStatus: 'running',
      engine: 'antigravity_acp',
      model: 'gemini-4-neon',
      effort: 'xhigh',
      workerEvents: [
        { kind: 'text', preview: '正在运行前端与 Rust 验证' },
        { kind: 'tool', stepId: 's9', name: 'run_command', state: 'running' },
      ],
    },
  ], true);
  assert.ok(live);
  assert.equal(live.run.sessionId, 'run-live');
  assert.equal(live.runtimeLabel, 'antigravity_acp · gemini-4-neon · xhigh');
  assert.equal(live.tool?.label, '正在调用工具 run_command');
  assert.equal(live.preview, '正在运行前端与 Rust 验证');

  assert.equal(buildLiveRunProgress([
    { sessionId: 'run-done', followUpEpoch: 0, role: 'worker', state: 'settled', hostStatus: 'accepted' },
  ], true), null);
});

test('old terminal cleanup is neutral and historical while current cancellation is real', () => {
  const activities = ['A', 'B', 'C'].map((sessionId, seq) => ({
    activityId: sessionId, seq, kind: 'status_changed', actorKind: 'host', body: '', createdAt: '2026-12-15',
    payload: { sessionId, previousHostStatus: seq ? 'running' : 'cancelled', hostStatus: seq === 1 ? 'failed' : 'cancelled',
      ...(!seq && { liveIsolationLost: true, worktreeCleanup: { reason: 'auto_gc' } }) },
  }));
  const entries = foldMatterTimelineMilestones({ activities, events: [], isZh: true, activeRunId: 'C' });
  assert.equal(entries[2]?.body, '历史工作树已清理');
  assert.equal(entries[2]?.tone, 'default');
  assert.match(entries[1]!.title, /^历史执行 ·/);
  assert.doesNotMatch(entries[0]!.title, /历史执行/);
  assert.equal(entries[0]?.tone, 'highlight');
  assert.equal(statusChangeSummary(activities[0]!.payload, false), 'Historical worktree cleaned');
  assert.equal(statusChangeSummary({ prev: 'cancelled', next: 'cancelled' }, true), '历史工作树已清理');
});
