import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { setImmediate } from 'node:timers/promises';
import { runInNewContext } from 'node:vm';
import ts from 'typescript';
import type { Matter, MatterActivity, MatterDetail, MatterList, MatterSummary, ProjectAgentActivity } from '@peer-agent/protocol';
import { finalizationRefresh } from './finalizationRefresh.ts';
import * as botActivityState from '../state/botActivityState.ts';
import { createConversationRefresh } from '../state/conversationRefresh.ts';
import * as conversationTransient from '../state/conversationTransient.ts';

const compiledMatterState = ts.transpileModule(readFileSync(new URL('./matterState.ts', import.meta.url), 'utf8'), {
  compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
}).outputText;

function shouldAcceptBotActivity(
  event: { readonly workspaceId: string; readonly conversationId?: string },
  workspaceId: string,
  effectiveConversationId?: string,
): boolean {
  if (event.workspaceId !== workspaceId) return false;
  if (!effectiveConversationId || !event.conversationId) return false;
  return event.conversationId === effectiveConversationId;
}

const moduleExports = {};
runInNewContext(compiledMatterState, {
  exports: moduleExports,
  require(id: string) {
    if (id === '../state/botActivityState') return botActivityState;
    if (id === '../state/useBotConversation') return { shouldAcceptBotActivity };
    return {};
  },
});
const { createMatterOperationIds, mergeActivities, normalizeMatterList, matterRunKey, resolveReviewStartedAt } =
  moduleExports as typeof import('./matterState');

function sampleActivity(overrides: Partial<ProjectAgentActivity> = {}): ProjectAgentActivity {
  return {
    workspaceId: 'ws-1',
    conversationId: 'matter-1',
    turnId: 'turn-1',
    revision: 1,
    startedAt: '2026-12-13T10:00:00.000Z',
    phase: 'thinking',
    replyTo: [],
    replyText: '',
    segments: [],
    ...overrides,
  };
}

function sampleMatterDetail(matterId: string): MatterDetail {
  const matter: Matter = {
    matterId,
    number: 18,
    title: 'Review visual polish',
    goal: 'Show live review progress',
    doneMeans: 'Checks pass',
    status: 'in_progress',
    needsYou: false,
    revision: 2,
    briefRevision: 1,
    cancelReason: null,
    cancelSettling: false,
    lastEffectiveChangeAt: '2026-12-13T10:00:00.000Z',
    origin: { kind: 'bot_chat' },
    deliveryHistory: [],
  };
  return {
    matter,
    activities: [],
    runs: [],
    activityPage: {
      items: [],
      snapshotSeq: 0,
      throughSeq: 0,
      nextCursor: null,
      hasMore: false,
      watermarks: { thread: 0, coordination: 0 },
    },
    lastActivitySeq: 0,
    nextActivitySeq: null,
    nextRunOffset: null,
  };
}

function mountMatterDetailHarness(options: {
  readonly readDetail?: () => Promise<Record<string, unknown>>;
  readonly readConversation: (params: Record<string, unknown>) => Promise<Record<string, unknown>>;
}) {
  const states: unknown[] = [];
  const refs: Array<{ current: unknown }> = [];
  let stateCursor = 0;
  let refCursor = 0;
  let effectDeps: readonly unknown[] | undefined;
  let effectCleanup: (() => void) | undefined;
  let activityListener: ((event: ProjectAgentActivity) => void) | null = null;
  const pendingTimers = new Set<ReturnType<typeof setTimeout>>();

  let changed: (() => void) | undefined;
  const clientApi = {
    projectMatter: options.readDetail ?? (async ({ matterId }: { matterId: string }) => ({
      ok: true,
      version: 1,
      ...sampleMatterDetail(matterId),
    })),
    projectAgentReadConversation: options.readConversation,
    onProjectMatterChanged(listener: (event: { workspaceId: string; matterId: string }) => void) {
      changed = () => listener({ workspaceId: 'ws-1', matterId: 'matter-1' });
      return () => { changed = undefined; };
    },
    onProjectAgentChanged: () => () => {},
    onProjectAgentConversationChanged: () => () => {},
    onProjectAgentActivity: (listener: (event: ProjectAgentActivity) => void) => {
      activityListener = listener;
      return () => {
        if (activityListener === listener) activityListener = null;
      };
    },
  };

  const exports = {} as typeof import('./matterState');
  runInNewContext(compiledMatterState, {
    exports,
    document: Object.assign(new EventTarget(), { hidden: false }),
    setTimeout(fn: () => void, ms: number) {
      const handle = setTimeout(() => {
        pendingTimers.delete(handle);
        fn();
      }, ms);
      pendingTimers.add(handle);
      return handle;
    },
    clearTimeout(handle: ReturnType<typeof setTimeout>) {
      pendingTimers.delete(handle);
      clearTimeout(handle);
    },
    require(id: string) {
      if (id === './finalizationRefresh') return { finalizationRefresh };
      if (id === 'react') {
        return {
          useState(initial: unknown) {
            const index = stateCursor++;
            if (!(index in states)) states[index] = typeof initial === 'function' ? (initial as () => unknown)() : initial;
            return [states[index], (next: unknown) => {
              states[index] = typeof next === 'function' ? (next as (prev: unknown) => unknown)(states[index]) : next;
            }];
          },
          useRef(initial: unknown) {
            const index = refCursor++;
            if (!(index in refs)) refs[index] = { current: initial };
            return refs[index];
          },
          useCallback<T>(fn: T) { return fn; },
          useEffect(fn: () => void | (() => void), deps?: readonly unknown[]) {
            const changed = !effectDeps || !deps || deps.length !== effectDeps.length
              || deps.some((dep, idx) => !Object.is(dep, effectDeps![idx]));
            if (changed) {
              effectCleanup?.();
              effectDeps = deps;
              effectCleanup = fn() || undefined;
            }
          },
        };
      }
      if (id === '../../clientApi') return { clientApi };
      if (id === '../state/botActivityState') return botActivityState;
      if (id === '../state/conversationRefresh') return { createConversationRefresh };
      if (id === '../state/conversationTransient') return conversationTransient;
      if (id === '../state/botSwitchViewCache') return { isBotDisplayInvalidation: () => false };
      if (id === '../state/botDirectSteps.ts') return { readDirectSteps: () => undefined };
      if (id === '../state/useBotSwitchView') return { useBotSwitchSlot: () => undefined };
      if (id === '../state/useBotConversation') return { shouldAcceptBotActivity };
      throw new Error(`Unexpected import ${id}`);
    },
  });

  const render = (workspaceId: string | null, matterId: string | null) => {
    stateCursor = 0;
    refCursor = 0;
    return exports.useMatterDetail(workspaceId, matterId);
  };
  const emitActivity = (event: ProjectAgentActivity) => { activityListener?.(event); };
  const unmount = () => {
    effectCleanup?.();
    effectCleanup = undefined;
    for (const timer of pendingTimers) clearTimeout(timer);
    pendingTimers.clear();
  };
  return { render, emitActivity, unmount, invalidate: () => changed?.() };
}

function row(matterId: string, number: number, status: MatterSummary['status'], needsYou = false): MatterSummary {
  return { matterId, number, status, needsYou, title: matterId, revision: 1, briefRevision: 1, waitReason: null,
    cancelReason: null, cancelSettling: false, lastEffectiveChangeAt: `2026-12-01T01:0${number}:00Z` };
}

test('Needs You owns the row, active sorts by Core time, terminal groups cannot mix', () => {
  const blocked = row('blocked', 1, 'waiting', true);
  const old = row('old', 2, 'pending');
  const recent = row('recent', 3, 'in_progress');
  const cancelled = row('cancelled', 4, 'cancelled');
  const delivered = row('delivered', 5, 'delivered');
  const input: MatterList = {
    needsYou: [blocked], active: [old, blocked, recent], cancelled: [cancelled],
    delivered: [blocked, cancelled, delivered], activeCount: 3, cancelledCount: 1,
    needsYouCursor: null, activeCursor: null, cancelledCursor: null, deliveredCursor: 'opaque',
  };
  const result = normalizeMatterList(input);
  assert.equal(result.needsYou.map(item => item.matterId).join(), 'blocked');
  assert.equal(result.active.map(item => item.matterId).join(), 'recent,old');
  assert.equal(result.delivered.map(item => item.matterId).join(), 'delivered');
  assert.equal(result.cancelled.map(item => item.matterId).join(), 'cancelled');
  assert.equal(result.deliveredCursor, 'opaque');
});

test('activity pages preserve sequence identity and retries keep the exact operation key', () => {
  const event = (seq: number, body: string): MatterActivity => ({ seq, body, activityId: String(seq), actorKind: 'host', kind: 'comment', payload: {}, createdAt: '' });
  const merged = mergeActivities([event(1, 'first'), event(2, 'old')], [event(3, 'third'), event(2, 'current')]);
  assert.equal(merged.map(item => item.body).join(), 'first,current,third');
  let id = 0;
  const operations = createMatterOperationIds(() => String(++id));
  assert.equal(operations.for({ requestId: 'ask', optionId: 'yes' }), '1');
  assert.equal(operations.for({ requestId: 'ask', optionId: 'yes' }), '1');
  assert.equal(operations.for({ requestId: 'ask', optionId: 'no' }), '2');
  operations.clear();
  assert.equal(operations.for({ requestId: 'ask', optionId: 'no' }), '3');
  assert.notEqual(matterRunKey({ sessionId: 'one', followUpEpoch: 0, role: 'worker', state: 'settled' }),
    matterRunKey({ sessionId: 'one', followUpEpoch: 1, role: 'worker', state: 'running' }));
});

test('resolveReviewStartedAt follows running activity -> candidateReview.startedAt -> latestRun.updatedAt priority', () => {
  const runningAct = sampleActivity({ phase: 'tool', startedAt: '2026-12-13T10:05:00.000Z' });
  const doneAct = sampleActivity({ phase: 'done', startedAt: '2026-12-13T10:05:00.000Z' });

  assert.equal(resolveReviewStartedAt({
    activity: runningAct,
    candidateReview: { phase: 'reviewing', startedAt: '2026-12-13T10:03:00.000Z' },
    latestRun: { updatedAt: '2026-12-13T10:01:00.000Z' },
  }), '2026-12-13T10:05:00.000Z');

  assert.equal(resolveReviewStartedAt({
    activity: doneAct,
    candidateReview: { phase: 'reviewing', startedAt: '2026-12-13T10:03:00.000Z' },
    latestRun: { updatedAt: '2026-12-13T10:01:00.000Z' },
  }), '2026-12-13T10:03:00.000Z');

  assert.equal(resolveReviewStartedAt({
    activity: null,
    candidateReview: { phase: 'verifying', startedAt: '' },
    latestRun: { updatedAt: '2026-12-13T10:01:00.000Z' },
  }), '2026-12-13T10:01:00.000Z');

  assert.equal(resolveReviewStartedAt({
    activity: sampleActivity({ phase: 'thinking', startedAt: 'not-a-date' }),
    candidateReview: { phase: 'submitting', startedAt: null },
    latestRun: { updatedAt: undefined },
  }), undefined);
});

test('useMatterDetail filters live activity by workspaceId + matterId, guards stale reads with pushRevision, and clears on withheld or switch', async () => {
  let resolveFirstRead!: (value: Record<string, unknown>) => void;
  let readCount = 0;
  const readMode: { next: () => Promise<Record<string, unknown>> } = {
    next: () => new Promise(resolve => { resolveFirstRead = resolve; }),
  };
  const harness = mountMatterDetailHarness({
    readConversation: async () => {
      readCount += 1;
      return readMode.next();
    },
  });

  try {
    const initial = harness.render('ws-1', 'matter-18');
    assert.equal(initial.activity, null);

    // Wait for debounced reader (20ms) to enter projectAgentReadConversation.
    await new Promise(resolve => setTimeout(resolve, 40));
    assert.equal(readCount, 1);

    // Reject unrelated workspace, main chat, and other matter activities.
    harness.emitActivity(sampleActivity({ workspaceId: 'ws-other', conversationId: 'matter-18', turnId: 't-other-ws', revision: 9 }));
    harness.emitActivity(sampleActivity({ workspaceId: 'ws-1', conversationId: 'main-conv', turnId: 't-main', revision: 9 }));
    harness.emitActivity(sampleActivity({ workspaceId: 'ws-1', conversationId: 'matter-99', turnId: 't-other-m', revision: 9 }));
    assert.equal(harness.render('ws-1', 'matter-18').activity, null);

    // Push live activity for this exact matter while first read is in flight.
    harness.emitActivity(sampleActivity({
      workspaceId: 'ws-1',
      conversationId: 'matter-18',
      turnId: 'turn-live',
      revision: 3,
      phase: 'tool',
    }));
    assert.equal(harness.render('ws-1', 'matter-18').activity?.turnId, 'turn-live');
    assert.equal(harness.render('ws-1', 'matter-18').activity?.revision, 3);

    // Stale read returning activity: null must NOT rewind the newer live push because pushRevision advanced.
    resolveFirstRead({ ok: true, messages: [], activity: null });
    await setImmediate();
    await setImmediate();
    assert.equal(harness.render('ws-1', 'matter-18').activity?.turnId, 'turn-live');
    assert.equal(harness.render('ws-1', 'matter-18').activity?.revision, 3);

    // A fresh read with activity: null and no intervening push cleanly retires stale activity.
    readMode.next = async () => ({ ok: true, messages: [], activity: null });
    harness.render('ws-1', 'matter-18').reload();
    await setImmediate();
    await setImmediate();
    assert.equal(harness.render('ws-1', 'matter-18').activity, null);

    // Hydrate from snapshot activity, then withhold history: activity must clear and ignore new pushes.
    readMode.next = async () => ({
      ok: true,
      messages: [],
      activity: sampleActivity({
        workspaceId: 'ws-1',
        conversationId: 'matter-18',
        turnId: 'turn-snap',
        revision: 1,
        startedAt: '2026-12-13T10:02:00.000Z',
        phase: 'thinking',
      }),
    });
    harness.render('ws-1', 'matter-18').reload();
    await setImmediate();
    await setImmediate();
    assert.equal(harness.render('ws-1', 'matter-18').activity?.turnId, 'turn-snap');

    readMode.next = async () => ({ ok: false, code: 'MATTER_HISTORY_WITHHELD' });
    harness.render('ws-1', 'matter-18').reload();
    await setImmediate();
    await setImmediate();
    assert.equal(harness.render('ws-1', 'matter-18').threadError, 'MATTER_HISTORY_WITHHELD');
    assert.equal(harness.render('ws-1', 'matter-18').activity, null);

    harness.emitActivity(sampleActivity({
      workspaceId: 'ws-1',
      conversationId: 'matter-18',
      turnId: 'turn-withheld',
      revision: 10,
      startedAt: '2026-12-13T10:05:00.000Z',
    }));
    assert.equal(harness.render('ws-1', 'matter-18').activity, null);

    // Switching matterId immediately clears activity and binds subscription to the new matter.
    readMode.next = async () => ({ ok: true, messages: [], activity: null });
    assert.equal(harness.render('ws-1', 'matter-20').activity, null);
    harness.emitActivity(sampleActivity({
      workspaceId: 'ws-1',
      conversationId: 'matter-18',
      turnId: 'turn-old-matter',
      revision: 11,
      startedAt: '2026-12-13T10:06:00.000Z',
    }));
    assert.equal(harness.render('ws-1', 'matter-20').activity, null);
    harness.emitActivity(sampleActivity({
      workspaceId: 'ws-1',
      conversationId: 'matter-20',
      turnId: 'turn-new-matter',
      revision: 1,
      startedAt: '2026-12-13T10:06:05.000Z',
    }));
    assert.equal(harness.render('ws-1', 'matter-20').activity?.turnId, 'turn-new-matter');
  } finally {
    harness.unmount();
  }
});

test('detail drops a read invalidated mid-flight and performs a single queued catch-up', async t => {
  t.mock.timers.enable({ apis: ['Date', 'setTimeout'], now: 1000 });
  let reads = 0;
  let release!: () => void;
  const gate = new Promise<void>(resolve => { release = resolve; });
  const harness = mountMatterDetailHarness({
    readConversation: async () => ({ ok: true, messages: [] }),
    readDetail: async () => {
      if (++reads === 1) await gate;
      const finalizationState = reads < 3 ? { kind: 'queued', nextAttemptAt: 16000 } : { kind: 'exhausted' };
      return { ok: true, ...sampleMatterDetail('matter-1'), runs: [{ sessionId: 's', followUpEpoch: 0, finalizationState }] };
    },
  });
  const render = () => harness.render('ws-1', 'matter-1').value?.runs[0]?.finalizationState?.kind;
  try {
    render();
    t.mock.timers.tick(20);
    await setImmediate();
    harness.invalidate();
    release();
    await setImmediate();
    assert.equal(render(), undefined);
    t.mock.timers.tick(20);
    await setImmediate();
    assert.equal(render(), 'queued');
    t.mock.timers.tick(16460);
    await setImmediate();
    assert.equal(reads, 2);
    t.mock.timers.tick(20);
    await setImmediate();
    assert.equal(render(), 'exhausted');
    t.mock.timers.tick(60000);
    await setImmediate();
    assert.equal(reads, 3);
  } finally { harness.unmount(); }
});
