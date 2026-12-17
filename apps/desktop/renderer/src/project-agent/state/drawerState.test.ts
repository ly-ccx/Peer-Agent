import { createResourceReader } from '../../ui/resources/resourceState.ts';
import assert from 'node:assert/strict';
import test from 'node:test';
import { createI18n } from '@peer-agent/i18n';
import {
  briefFromMemories,
  clampDrawerWidth,
  closeDrawer,
  closedDrawer,
  conversationModelLabel,
  drawerLayout,
  drawerStorageKey,
  DRAWER_MAX_WIDTH,
  DRAWER_MIN_WIDTH,
  DRAWER_WIDTH,
  formatDrawerStamp,
  formatDrawerSessionStatus,
  groupDrawerSessions,
  openDrawer,
  readDrawerMemory,
  readDrawerSession,
  filterMemoryRecords,
  readMemoryItems,
  readMemoryRecords,
  resizeDrawer,
  writeDrawerMemory,
  type DrawerMemory,
  type DrawerSession,
  type DrawerStore,
} from './drawerState.ts';

function memoryStore(): DrawerStore & { readonly values: Map<string, string> } {
  const values = new Map<string, string>();
  return {
    values,
    get: (key) => values.get(key) ?? null,
    set: (key, value) => {
      values.set(key, value);
    },
  };
}

function session(partial: Partial<DrawerSession> & Pick<DrawerSession, 'sessionId' | 'status'>): DrawerSession {
  return {
    title: partial.sessionId,
    statusLabel: '',
    spawnedAt: '',
    conversationId: '',
    anchorMessageId: '',
    modelLabel: '',
    summary: '',
    evidenceRefs: [],
    progress: '',
    ...partial,
  };
}

test('会话事实里的 cancelable 必须原样带到抽屉，缺字段时不伪造', () => {
  const blocked = readDrawerSession({ sessionId: 's-cancel', status: 'running', statusLabel: 'Peer 正在推进', cancelable: false });
  assert.ok(blocked);
  assert.equal(blocked.cancelable, false);
  const legacy = readDrawerSession({ sessionId: 's-legacy', status: 'running', statusLabel: 'Peer 正在推进' });
  assert.ok(legacy);
  assert.equal(legacy.cancelable, undefined);
});

test('blocker carries whether the host can close the claim', () => {
  const closeable = readDrawerSession({ sessionId: 's', status: 'queued', resourceBlocker: {
    kind: 'protection', code: 'execution_outcome_unknown', resourceRef: 'directory:/project', claimId: 'claim',
    sessionId: 's', evidenceCalls: ['call'], closeClaimAvailable: true } });
  assert.equal(closeable?.resourceBlocker?.kind, 'protection');
  assert.equal(closeable?.resourceBlocker?.kind === 'protection' && closeable.resourceBlocker.closeClaimAvailable, true);
  const held = readDrawerSession({ sessionId: 's', status: 'queued', resourceBlocker: {
    kind: 'protection', code: 'execution_outcome_unknown', resourceRef: 'directory:/project', claimId: 'claim',
    sessionId: 's', evidenceCalls: ['call'], closeClaimAvailable: false } });
  assert.equal(held?.resourceBlocker?.kind === 'protection' && held.resourceBlocker.closeClaimAvailable, false);
});

test('释放后的写锁与保留未知调用进入抽屉，不伪造 blocker', () => {
  const closure = { closureId: 'closure-1', claimId: 'claim-1', claimRevision: 2,
    execution: { planId: 'plan-1', sessionId: 'session-1', executionEpoch: 'epoch-1' },
    resourceRef: 'directory:/project', unknownCalls: ['call-1'], authorityRef: 'grant-1',
    proof: 'legacy_user_confirmed' as const, scope: 'managed_execution' as const, at: '2026-11-09T00:00:00.000Z' };
  const read = readDrawerSession({ sessionId: 'session-1', status: 'running', statusLabel: '',
    executionClaimClosure: closure,
    retainedUnknowns: [{ closureId: 'closure-1', unknownCalls: ['call-1'], at: '2026-11-09T00:00:00.000Z', proof: 'legacy_user_confirmed' }] });
  assert.ok(read);
  assert.equal(read.executionClaimClosure?.closureId, 'closure-1');
  assert.deepEqual(read.retainedUnknownCalls, ['call-1']);
  assert.equal(read.resourceBlocker, undefined);
  const invalid = readDrawerSession({ sessionId: 'session-2', status: 'running', statusLabel: '',
    executionClaimClosure: { closureId: 'broken' }, retainedUnknowns: [{ unknownCalls: [1, 'call-2', 'call-2'] }] });
  assert.ok(invalid);
  assert.equal(invalid.executionClaimClosure, undefined);
  assert.deepEqual(invalid.retainedUnknownCalls, ['call-2']);
});

test('缺失前置任务没有 blocker 行时仍显示需要重新安排的原因', () => {
  const missing = readDrawerSession({ sessionId: 'blocked', status: 'waiting_user', statusLabel: '等待你',
    queueReason: 'dependency_missing', queuedBehind: [] });
  assert.ok(missing);
  assert.equal(formatDrawerSessionStatus(missing, createI18n('zh-CN')), '前置任务已缺失，请重新安排');
  assert.equal(formatDrawerSessionStatus(missing, createI18n('en-US')), 'Dependency is missing; please replan');
  const i18n = createI18n('zh-CN');
  assert.equal(formatDrawerSessionStatus(session({ sessionId: 'normal', status: 'running', statusLabel: '进行中' }), i18n), '进行中');
  assert.equal(formatDrawerSessionStatus(session({ sessionId: 'failed', status: 'waiting_user', queueReason: 'dependency_failed',
    queuedBehind: [{ sessionId: 'dep', title: '检查' }] }), i18n), '前置任务需要处理：检查');
  assert.equal(formatDrawerSessionStatus(session({ sessionId: 'queued', status: 'queued', queueReason: 'write_slot',
    queuedBehind: [{ sessionId: 'dep', title: '修改' }] }), i18n), '等待 修改');
});

test('设置页签持久化，时间线与守望只属于当次交互', () => {
  const store = memoryStore();
  const opened = openDrawer(closedDrawer(), 'memory');
  writeDrawerMemory('ws-1', opened, store);
  assert.deepEqual(readDrawerMemory('ws-1', store), { open: false, tab: 'memory', sessionId: null });
  writeDrawerMemory('ws-1', openDrawer(opened, 'timeline'), store);
  assert.deepEqual(readDrawerMemory('ws-1', store), closedDrawer());
  writeDrawerMemory('ws-1', closeDrawer(openDrawer(opened, 'watch')), store);
  assert.deepEqual(readDrawerMemory('ws-1', store), closedDrawer());
});

test('旧版展开与定位记录不会自动打开设置，页签和宽度仍保留', () => {
  const store = memoryStore();
  store.set(drawerStorageKey('ws-legacy'), JSON.stringify({
    open: true, tab: 'tasks', width: 460, sessionId: 'old-session', objectiveId: 'old-objective',
  }));
  const restored = readDrawerMemory('ws-legacy', store);
  assert.deepEqual(restored, { open: false, tab: 'general', sessionId: null, width: 460 });
  assert.deepEqual(openDrawer(restored), { open: true, tab: 'general', sessionId: null, width: 460 });
});

test('legacy Bot tabs map to the matching four-tab destination', () => {
  const store = memoryStore();
  for (const [old, current] of [['overview', 'general'], ['objectives', 'general'], ['settings', 'general'],
    ['capabilities', 'brain'], ['tools', 'brain']] as const) {
    store.set(drawerStorageKey('legacy'), JSON.stringify({ tab: old }));
    assert.equal(readDrawerMemory('legacy', store).tab, current);
    assert.equal(openDrawer(readDrawerMemory('legacy', store), old).tab, current);
  }
});

test('宽窗口推开对话，窄窗口覆盖', () => {
  for (const sidebar of [240, 360]) {
    for (const viewport of [960, 1040]) {
      assert.equal(drawerLayout(viewport, sidebar, 412), 'cover');
      assert.equal(drawerLayout(viewport, sidebar), 'cover');
    }
    assert.equal(drawerLayout(1280, sidebar), 'push');
  }
  assert.equal(drawerLayout(960, 0), 'push');
  assert.equal(drawerLayout(1280, 360, 461), 'cover');
  assert.equal(drawerLayout(1280, 360, 460), 'push');
});

test('任务按需要你、进行中、排队、已完成分组', () => {
  const groups = groupDrawerSessions([
    session({ sessionId: 'need', status: 'waiting_user' }),
    session({ sessionId: 'confirm', status: 'result_ready' }),
    session({ sessionId: 'run', status: 'running' }),
    session({ sessionId: 'start', status: 'starting' }),
    session({ sessionId: 'queue', status: 'queued' }),
    session({ sessionId: 'done', status: 'accepted' }),
    session({ sessionId: 'fail', status: 'failed' }),
  ]);
  assert.deepEqual(groups.needsYou.map((item) => item.sessionId), ['need', 'confirm']);
  assert.deepEqual(groups.running.map((item) => item.sessionId), ['run', 'start']);
  assert.deepEqual(groups.queued.map((item) => item.sessionId), ['queue']);
  assert.deepEqual(groups.done.map((item) => item.sessionId), ['done', 'fail']);
});

test('任务详情读出锚点、冻结模型和证据', () => {
  const detail = readDrawerSession({
    sessionId: 'sess-1',
    title: '发布说明',
    status: 'running',
    statusLabel: '正在写',
    spawnedAt: '2026-09-27T01:00:00.000Z',
    conversationId: 'child-1',
    origin: {
      anchorMessageId: 'user-1',
      modelSelection: { worker: { modelId: 'writer-1', modelProviderId: 'local/writer' } },
    },
    report: { summary: '说明已写好', evidenceRefs: ['evidence:1'] },
  });
  assert.equal(detail?.conversationId, 'child-1');
  assert.equal(detail?.anchorMessageId, 'user-1');
  assert.equal(detail?.modelLabel, 'writer-1');
  assert.equal(detail?.summary, '说明已写好');
  assert.deepEqual(detail?.evidenceRefs, ['evidence:1']);
  assert.equal(readDrawerSession({ title: '没有 id' }), null);
});

test('档案时间不展示原始 ISO', () => {
  const now = new Date(2026, 8, 30, 9, 40).getTime();
  assert.equal(formatDrawerStamp(new Date(2026, 8, 30, 9, 40, 37).toISOString(), now), '09:40');
  assert.equal(formatDrawerStamp(new Date(2026, 8, 25, 15, 40, 37).toISOString(), now), '9/25 15:40');
  assert.equal(formatDrawerStamp(new Date(2025, 10, 2, 3, 52, 19).toISOString(), now), '2025/11/2 03:52');
  assert.equal(formatDrawerStamp('not-a-time', now), '');
});

test('任务说明使用 taskBrief，不能把工作报告正文重新命名为说明', () => {
  const detail = readDrawerSession({ sessionId: 's', report: {
    summary: '实际报告：发现了三项结果', taskBrief: '只读调查仓库',
    contentSource: { kind: 'worker_message', verification: 'unverified' },
  } });
  assert.equal(detail?.summary, '只读调查仓库');
  const missing = readDrawerSession({ sessionId: 's', report: {
    summary: '实际报告', contentSource: { kind: 'worker_message', verification: 'unverified' },
  } });
  assert.equal(missing?.summary, '');
});

test('记忆只读投影和对话模型标签', () => {
  const items = readMemoryItems([
    { id: 'm1', kind: 'responsibility', text: '这个项目负责发布说明', status: 'active' },
    { id: 'm2', kind: 'fact', text: '已忘记', status: 'forgotten' },
    { id: '', text: '没有 id' },
  ]);
  assert.deepEqual(items, [{
    id: 'm1',
    kind: 'responsibility',
    text: '这个项目负责发布说明',
    trust: 'stated',
    status: 'active',
    pinned: false,
  }]);
  assert.equal(briefFromMemories(items), '这个项目负责发布说明');
  const records = readMemoryRecords([
    { id: 'm1', kind: 'fact', text: '最近的事实', trust: 'verified', status: 'active', pinned: true },
    { id: 'm2', kind: 'fact', text: '已撤销', trust: 'stated', status: 'forgotten', pinned: false },
  ]);
  assert.equal(records.length, 2);
  assert.deepEqual(filterMemoryRecords(records, { kind: 'fact', trust: 'verified', status: 'active' }).map((item) => item.id), ['m1']);
  assert.equal(conversationModelLabel({
    resolutions: [{ role: 'session_worker', label: '工人' }, { role: 'project_agent', label: '对话模型' }],
  }), '对话模型');
});

test('queue reasons use host blockers and tolerate malformed older responses', () => {
  const session=readDrawerSession({sessionId:'s',status:'queued',queueReason:'write_slot',queuedBehind:[null,{sessionId:'a',title:'写入任务'},{title:'bad'}]});
  assert.deepEqual(session?.queuedBehind,[{sessionId:'a',title:'写入任务'}]);assert.equal(session?.queueReason,'write_slot');
  assert.deepEqual(readDrawerSession({sessionId:'old'})?.queuedBehind,[]);
});

test('isolation failures and disk waits have readable labels even without a blocking session', () => {
  const i18n = createI18n('zh-CN');
  for (const reason of ['disk_space', 'isolation_failed']) {
    const session = readDrawerSession({ sessionId: 's', status: 'queued', queueReason: reason });
    assert.ok(session);
    const label = formatDrawerSessionStatus(session, i18n);
    assert.match(label, reason === 'disk_space' ? /磁盘/ : /隔离/);
    assert.doesNotMatch(label, /disk_space|isolation_failed/);
  }
});

test('paused and superseded tasks stay separate from done and carry a replacement relation', () => {
  const item = readDrawerSession({ sessionId: 'a', title: 'A', status: 'superseded', supersededBy: 'b' });
  assert.equal(item?.supersededBy, 'b');
  const groups = groupDrawerSessions([item!, session({ sessionId: 'p', status: 'paused' })]);
  assert.equal(groups.paused.length, 2); assert.equal(groups.done.length, 0); assert.equal(groups.queued.length, 0);
});

test('memory page retains maintenance state and sources while overview only uses effective records', () => {
  const records=readMemoryRecords([{id:'fresh',kind:'fact',text:'current',trust:'verified',status:'active',sourceRefs:['ev']},{id:'stale',kind:'fact',text:'old',trust:'verified',status:'active',needsReverify:true,sourceRefs:['ev-old']},{id:'conflict',kind:'fact',text:'alternative',trust:'verified',status:'conflicted'}]);
  assert.equal(records[1].needsReverify,true);assert.deepEqual(records[1].sourceRefs,['ev-old']);
  assert.deepEqual(readMemoryItems(records).map(item=>item.id),['fresh']);
  assert.equal(filterMemoryRecords(records,{kind:'',trust:'',status:'conflicted'}).length,1);
});

test('task origin retains objective navigation while drawer preferences do not persist the active target',()=>{
  assert.equal(readDrawerSession({sessionId:'s',status:'running',origin:{objectiveId:'objective-x'}})?.objectiveId,'objective-x');
  const store=memoryStore();writeDrawerMemory('w',{open:true,tab:'watch',sessionId:null,objectiveId:'objective-x'},store);
  assert.equal(readDrawerMemory('w',store).objectiveId,undefined);
  assert.equal(readDrawerMemory('w',store).tab,'general');
});

test('drawer width clamps to its bounds and rejects non-finite input', () => {
  assert.equal(clampDrawerWidth(DRAWER_MIN_WIDTH - 100), DRAWER_MIN_WIDTH);
  assert.equal(clampDrawerWidth(DRAWER_MAX_WIDTH + 100), DRAWER_MAX_WIDTH);
  assert.equal(clampDrawerWidth(400), 400);
  assert.equal(clampDrawerWidth(400.6), 401);
  assert.equal(clampDrawerWidth(Number.NaN), DRAWER_WIDTH);
  assert.equal(clampDrawerWidth(Number.POSITIVE_INFINITY), DRAWER_WIDTH);
});

test('resizeDrawer keeps memory intact and only writes a legal width', () => {
  const base: DrawerMemory = { open: true, tab: 'general', sessionId: 's-1' };
  const widened = resizeDrawer(base, DRAWER_MAX_WIDTH + 999);
  assert.equal(widened.width, DRAWER_MAX_WIDTH);
  assert.equal(widened.open, true);
  assert.equal(widened.tab, 'general');
  assert.equal(widened.sessionId, 's-1');
  // 非法输入不改动原对象，避免把 NaN 写进持久化。
  assert.equal(resizeDrawer(base, Number.NaN), base);
});

test('persisted drawer width survives a round trip and is re-clamped on read', () => {
  const store = memoryStore();
  writeDrawerMemory('w', { open: true, tab: 'general', sessionId: null, width: 460 }, store);
  assert.equal(readDrawerMemory('w', store).width, 460);
  // 旧数据被外部改坏（越界 / 非数字）时，读回必须收敛到合法区间。
  store.set(drawerStorageKey('w'), JSON.stringify({ open: true, tab: 'general', sessionId: null, width: 9999 }));
  assert.equal(readDrawerMemory('w', store).width, DRAWER_MAX_WIDTH);
  store.set(drawerStorageKey('w'), JSON.stringify({ open: true, tab: 'general', sessionId: null, width: 'wide' }));
  assert.equal(readDrawerMemory('w', store).width, undefined);
});

test('drawer memory without a width never fabricates one', () => {
  const store = memoryStore();
  writeDrawerMemory('w', { open: true, tab: 'general', sessionId: null }, store);
  assert.equal(readDrawerMemory('w', store).width, undefined);
});

test('task detail reading preserves the structured plan ID for scoped resource navigation', () => {
  const session = readDrawerSession({ sessionId: 'work', status: 'accepted', report: { planId: 'confirmed-plan' } });
  assert.equal(session?.planId, 'confirmed-plan');
  assert.equal(readDrawerSession({ sessionId: 'legacy' })?.planId, undefined);
});

test('task status distinguishes live verification, pending reports, failures and terminal states', () => {
  const i18n = createI18n('zh-CN');
  const awaitingReport = { owner: 'bot', inCurrentList: true, reason: 'awaiting_acceptance_technical' };
  const cases = [
    [{ status: 'result_ready', verificationActive: false, followUp: awaitingReport }, '等待主机器人汇报结果'],
    [{ status: 'running', statusLabel: '进行中' }, '进行中'],
    [{ status: 'verifying', verificationActive: true }, '正在核对结果'],
    [{ status: 'verifying' }, '正在核对结果'],
    [{ status: 'result_ready', verificationActive: true, followUp: awaitingReport }, '正在核对结果'],
    [{ status: 'result_ready', followUp: awaitingReport }, '等待主机器人汇报结果'],
    [{ status: 'result_ready', followUp: { ...awaitingReport, reason: 'verification_failed' } }, '核对未通过'],
    [{ status: 'waiting_user', statusLabel: '等待你', followUp: { ...awaitingReport, owner: 'user', reason: 'human_request' } }, '等待你'],
    [{ status: 'accepted', statusLabel: '已完成' }, '已完成'],
    [{ status: 'cancelled', statusLabel: '已取消' }, '已取消'],
  ] as const;
  for (const [facts, label] of cases) {
    const session = readDrawerSession({ sessionId: 's', ...facts });
    assert.ok(session);
    assert.equal(formatDrawerSessionStatus(session, i18n), label);
  }

  const dirtyBlocked = readDrawerSession({
    sessionId: 'dirty',
    status: 'result_ready',
    followUp: { ...awaitingReport, reason: 'verification_failed' },
    verificationV2: {
      revision: 'r1',
      execution_status: 'completed',
      delivery_validity: 'valid',
      deterministic_gate: { state: 'blocked', codes: ['dirty_worktree'] },
      semantic_verification: null,
    },
  });
  assert.ok(dirtyBlocked);
  assert.equal(formatDrawerSessionStatus(dirtyBlocked, i18n), '工作树有未提交改动');
  assert.equal(formatDrawerSessionStatus(dirtyBlocked, createI18n('en-US')), 'Worktree has uncommitted changes');

  const noCommitBlocked = readDrawerSession({
    sessionId: 'empty',
    status: 'result_ready',
    followUp: { ...awaitingReport, reason: 'verification_failed' },
    verificationV2: {
      revision: 'r2',
      execution_status: 'completed',
      delivery_validity: 'valid',
      deterministic_gate: { state: 'blocked', codes: ['no_code_changes'] },
      semantic_verification: null,
    },
  });
  assert.ok(noCommitBlocked);
  assert.equal(formatDrawerSessionStatus(noCommitBlocked, i18n), '本次未产生代码提交');
});

test('working plan accepts bounded host facts and normalizes nullable optional fields', () => {
  const title = '审'.repeat(120);
  const workingPlan = {
    epoch: 2,
    revision: 4,
    updatedAt: '2026-11-27T00:00:00Z',
    summary: null,
    invariants: ['保持只读'],
    completed: 1,
    total: 2,
    blocked: 0,
    steps: [
      { title: '读取', status: 'completed', check: '检查版本', note: null },
      { title, status: 'in_progress', check: null, note: '处理中' },
    ],
  };
  assert.deepEqual(readDrawerSession({ sessionId: 'work', workingPlan })?.workingPlan, {
    epoch: 2,
    revision: 4,
    updatedAt: workingPlan.updatedAt,
    invariants: workingPlan.invariants,
    completed: 1,
    total: 2,
    blocked: 0,
    steps: [
      { title: '读取', status: 'completed', check: '检查版本' },
      { title, status: 'in_progress', note: '处理中' },
    ],
  });
});

test('working plan drops the whole invalid payload while retaining the session', () => {
  const valid = {
    epoch: 0, revision: 1, updatedAt: '2026-11-27T00:00:00Z',
    total: 2, completed: 0, blocked: 0,
    steps: [{ title: 'One', status: 'in_progress' }, { title: 'Two', status: 'pending' }],
  };
  for (const invalid of [
    { epoch: -1 }, { revision: 1.2 }, { updatedAt: 'invalid' }, { updatedAt: '0' }, { completed: 2 },
    { total: 0, steps: [] }, { blocked: '1' }, { invariants: [false] }, { summary: 4 },
    { steps: [valid.steps[0], { title: 'Two', status: 'unknown' }] },
    { steps: [valid.steps[0], { title: 'Two', status: 'in_progress' }] },
    { steps: [valid.steps[0], { title: ' ', status: 'pending' }] },
    { steps: [valid.steps[0], { title: '验'.repeat(121), status: 'pending' }] },
    { steps: [valid.steps[0], { title: 'Two', status: 'pending', check: {} }] },
  ]) {
    const parsed = readDrawerSession({ sessionId: 'work', workingPlan: { ...valid, ...invalid } });
    assert.equal(parsed?.sessionId, 'work');
    assert.equal(parsed?.workingPlan, undefined);
  }
  assert.equal(readDrawerSession({ sessionId: 'work' })?.workingPlan, undefined);
});

test('a delayed memory list cannot undo an applied hot-close receipt', async () => {
  type Snapshot = { policyEpoch: number; useMemory: boolean; items: readonly string[] };
  let reply: (value: Snapshot) => void = () => assert.fail('missing request');
  const reader = createResourceReader(() => new Promise<Snapshot>(resolve => { reply = resolve; }));
  const pending = reader.reload();
  const applied = { policyEpoch: 12, useMemory: false, items: [] };
  reader.accept(applied);
  reply({ policyEpoch: 11, useMemory: true, items: ['stale memory'] });
  assert.equal(await pending, false);
  assert.deepEqual(reader.snapshot().value, applied);
});

test('frozen worker selection carries only the recorded and recognized effort', () => {
  const read = (worker: unknown) => readDrawerSession({
    sessionId: 'session', origin: { modelSelection: { worker, verifier: { reasoningEffort: 'max' } } },
    modelEffort: 'high',
  })!;
  const worker = { modelId: 'worker-model', modelProviderId: 'worker-id' };
  const recorded = read({ ...worker, reasoningEffort: 'xhigh' });
  assert.equal(recorded.modelLabel, 'worker-model');
  assert.equal(recorded.modelId, 'worker-model');
  assert.equal(recorded.modelProviderId, 'worker-id');
  assert.equal(recorded.modelEffort, 'xhigh');
  assert.equal(read({ ...worker, reasoningEffort: 'off' }).modelEffort, 'off');
  assert.equal(read({ ...worker, reasoningEffort: 'ultra' }).modelEffort, 'ultra');
  assert.equal(read({ ...worker, reasoningEffort: 'minimal' }).modelEffort, 'minimal');
  for (const legacy of [worker, { ...worker, reasoningEffort: 'bad effort' }, { ...worker, reasoningEffort: null }]) {
    assert.equal(read(legacy).modelLabel, 'worker-model');
    assert.equal('modelEffort' in read(legacy), false);
  }
  assert.equal(read('legacy-model').modelLabel, 'legacy-model');
  assert.equal(read('legacy-model').modelEffort, undefined);
  assert.equal(read('default').modelLabel, '');
  assert.equal(read('Default').modelId, undefined);
  const placeholder = read({ modelId: 'default', modelProviderId: 'native', reasoningEffort: 'default' });
  assert.equal(placeholder.modelLabel, '');
  assert.equal(placeholder.modelId, undefined);
  assert.equal(placeholder.modelProviderId, undefined);
  assert.equal(placeholder.modelEffort, 'default');
  const glm = read({ modelId: 'glm-5.4', modelProviderId: 'glm-coding-plan-cn', reasoningEffort: 'high' });
  assert.equal(glm.modelLabel, 'glm-5.4');
  assert.equal(glm.modelId, 'glm-5.4');
  assert.equal(glm.modelProviderId, 'glm-coding-plan-cn');
});

test('active running session never displays misleading stalled interruption copy from legacy projection', () => {
  const zh = createI18n('zh-CN');
  const en = createI18n('en-US');
  const running = readDrawerSession({
    sessionId: 'run-stalled-label',
    status: 'running',
    statusLabel: '推进中断',
    followUp: { owner: 'bot', inCurrentList: true, reason: 'live_execution' },
  })!;
  assert.equal(formatDrawerSessionStatus(running, zh), '仍在执行，暂无新输出');
  assert.equal(formatDrawerSessionStatus(running, en), 'Still running · awaiting output');
  assert.equal(formatDrawerSessionStatus(running, zh, '推进中断'), '仍在执行，暂无新输出');
  assert.equal(formatDrawerSessionStatus(running, en, '推进中断'), 'Still running · awaiting output');

  const starting = readDrawerSession({ sessionId: 'start-stalled-label', status: 'starting', statusLabel: '推进中断' })!;
  assert.equal(formatDrawerSessionStatus(starting, zh), '仍在执行，暂无新输出');

  // True paused or failed states keep their actual stopped/interrupted labels.
  const paused = readDrawerSession({ sessionId: 'paused-real', status: 'paused', statusLabel: '推进中断' })!;
  assert.equal(formatDrawerSessionStatus(paused, zh), '推进中断');
  const failed = readDrawerSession({ sessionId: 'failed-real', status: 'failed', statusLabel: '已失败' })!;
  assert.equal(formatDrawerSessionStatus(failed, zh), '已失败');
});
