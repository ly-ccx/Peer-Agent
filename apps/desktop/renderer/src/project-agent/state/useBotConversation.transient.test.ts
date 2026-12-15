import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { createContext, runInContext } from 'node:vm';
import ts from 'typescript';

const root = path.dirname(new URL(import.meta.url).pathname);
const real = new Set([
  'quietFeedGrouping.ts',
  'conversationPager.ts',
  'conversationRefresh.ts',
  'conversationTransient.ts',
  'conversationValueEquality.ts',
  'useBotConversation.ts',
]);

const message = (id: string) => ({
  id, kind: 'agent_reply', role: 'assistant', content: id, createdAt: '2026-12-09T00:00:00.000Z',
});

function loadHook(read: (params: { view?: string }) => Promise<Record<string, unknown>>) {
  const timers: { id: number; at: number; fn: (() => void) | null }[] = [];
  let clock = 0;
  let nextTimer = 1;
  const cleanups: Array<() => void> = [];
  const snapshots: { refreshError: boolean; pendingInputsErrorCode?: string; messages: readonly { id?: string }[]; status: string }[] = [];
  let states: unknown[] = [];
  let cursor = 0;
  let hook: (workspaceId: string) => { reload: () => void };
  const clientApi = {
    projectAgentReadConversation: read,
    projectAgentMarkRead: async () => {},
    onProjectAgentConversationChanged: () => () => {},
    onProjectAgentChanged: () => () => {},
    onProjectAgentActivity: () => () => {},
  };
  const sandbox: Record<string, unknown> = {
    console, Promise, Date, Math, JSON, Object, Array, Set, Map, Error, Symbol, Reflect, String, Number, Boolean, RegExp,
    queueMicrotask, structuredClone, WeakMap, WeakSet, Proxy,
    setTimeout: (fn: () => void, ms: number) => {
      const id = nextTimer++;
      timers.push({ id, at: clock + ms, fn });
      return id;
    },
    clearTimeout: (id: number) => {
      const timer = timers.find(item => item.id === id);
      if (timer) timer.fn = null;
    },
  };
  const context = createContext(sandbox);
  const cache = new Map<string, { exports: Record<string, unknown> }>();
  const stub = (file: string) => {
    const base = path.basename(file);
    if (base === 'useInputRecovery.ts') return {
      useInputRecoverySession: () => ({ hasUnsavedChanges: () => false, flush: async () => {}, observeReceived: () => {} }),
      useInputRecoveryState: () => ({ pending: [], received: [], sending: [], rejected: {}, mutating: [], ready: true }),
    };
    if (base === 'inputRecoveryProjection.ts') return { conversationInputKeys: {} };
    if (base === 'botActivityState.ts') return {
      attachBotProcesses: (rows: unknown) => rows,
      isActivityRunning: () => false,
      mergeBotActivity: (current: unknown) => current,
      visibleBotActivity: () => null,
      activityFromConversationSnapshot: (current: unknown) => current,
    };
    if (base === 'recoveryConversationRows.ts') return { recoveryConversationRows: (rows: unknown) => rows };
    if (base === 'botReplyContinuity.ts') return { awaitingInputAnswered: () => false, continuousReplyRows: (rows: unknown) => rows };
    if (base === 'botQuestionState.ts') return { questionForInput: () => undefined, hideAcknowledgedQuestions: (rows: unknown) => rows };
    if (base === 'conversationSections.ts') return {
      mergeConversationCards: (rows: unknown) => rows,
      statusAfterRefreshFailure: (current: string) => current === 'ready' ? 'ready' : 'error',
    };
    if (base === 'botSwitchViewCache.ts') return {
      boundedConversationWindow: (value: unknown) => value,
      botSwitchViewCache: { evict() {} },
      isBotDisplayInvalidation: () => false,
    };
    if (base === 'conversationReadingMemory.ts') return { conversationReadingMemory: { read: () => null } };
    if (base === 'useBotSwitchView.ts') return { useBotSwitchSlot: () => null };
    if (base === 'botConversationState.ts') return {
      CONVERSATION_PAGE_SIZE: 50,
      normalizeBotMessage: (row: { id?: string; kind?: string; role?: string; content?: string; createdAt?: string } | null) => row?.id ? {
        id: row.id, kind: row.kind ?? 'agent_reply', role: row.role ?? 'assistant', content: row.content ?? '',
        createdAt: row.createdAt ?? '', cards: [], replyTo: [], sources: [], marks: [], dispositions: [], rounds: [],
        meta: {}, proactive: false, quoteRefs: [], separatorLabel: '',
      } : null,
      applyOptimistic: (rows: unknown) => rows,
      mergePendingInputs: () => [],
      projectConversationRows: (rows: unknown) => ({ rows }),
    };
    if (base === 'clientApi.ts') return { clientApi };
    if (base === 'frameCoalescer.ts') return {
      createBrowserFrameScheduler: () => () => {},
      createLeadingFrameBatch: () => ({ cancel() {}, push() {} }),
    };
    if (file === '@peer-agent/protocol' || file.startsWith('@peer-agent/')) return {
      projectBotRecoveryStatus: () => null,
      projectInputWasReceived: () => false,
    };
    throw new Error(`unexpected module ${file}`);
  };
  function load(file: string): Record<string, unknown> {
    const cached = cache.get(file);
    if (cached) return cached.exports;
    const module = { exports: {} as Record<string, unknown> };
    cache.set(file, module);
    if (!real.has(path.basename(file))) {
      module.exports = stub(file) as Record<string, unknown>;
      cache.set(file, module);
      return module.exports;
    }
    const source = ts.transpileModule(readFileSync(file, 'utf8'), {
      compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
    }).outputText;
    const compiled = runInContext(`(function (exports, require, module) {\n${source}\n})`, context) as (
      exports: Record<string, unknown>,
      require: (name: string) => unknown,
      module: { exports: Record<string, unknown> },
    ) => void;
    compiled(module.exports, (name) => {
      if (name === 'react') return react;
      if (!name.startsWith('.')) return stub(name);
      const resolved = path.resolve(path.dirname(file), name);
      const candidate = [resolved, `${resolved}.ts`, `${resolved}.tsx`].find(item => existsSync(item));
      if (!candidate) throw new Error(`missing ${name} from ${file}`);
      return load(candidate);
    }, module);
    return module.exports;
  }
  const react = {
    useState(initial: unknown) {
      const index = cursor++;
      if (states.length <= index) states[index] = typeof initial === 'function' ? (initial as () => unknown)() : initial;
      return [states[index], (value: unknown) => {
        const next = typeof value === 'function' ? (value as (current: unknown) => unknown)(states[index]) : value;
        states[index] = next;
        snapshots.push({
          refreshError: states[11] === true,
          pendingInputsErrorCode: (states[4] as { pendingInputsErrorCode?: string } | undefined)?.pendingInputsErrorCode,
          messages: (states[1] as readonly { id?: string }[] | undefined) ?? [],
          status: String(states[6] ?? ''),
        });
      }];
    },
    useEffect(effect: () => void | (() => void)) {
      const cleanup = effect();
      if (typeof cleanup === 'function') cleanups.push(cleanup);
    },
    useLayoutEffect(effect: () => void) { effect(); },
    useMemo: (factory: () => unknown) => factory(),
    useCallback: (callback: unknown) => callback,
    useRef: (current: unknown) => ({ current }),
  };
  hook = load(path.join(root, 'useBotConversation.ts')).useBotConversation as typeof hook;
  const flush = async () => { for (let step = 0; step < 30; step++) await Promise.resolve(); };
  const advance = async (ms: number) => {
    clock += ms;
    for (;;) {
      const next = timers.filter(timer => timer.fn && timer.at <= clock).sort((left, right) => left.at - right.at)[0];
      if (!next?.fn) break;
      const fn = next.fn;
      next.fn = null;
      fn();
      await flush();
    }
  };
  return {
    snapshots,
    async mount() {
      cleanups.splice(0).forEach(cleanup => cleanup());
      timers.forEach(timer => { timer.fn = null; });
      states = [];
      cursor = 0;
      const value = hook('bot');
      await flush();
      return value;
    },
    advance,
  };
}

test('two rebuilding reads stay silent and the third shows the new message', async () => {
  let calls = 0;
  const harness = loadHook(async params => {
    if (params.view === 'cards') return { ok: true, cards: [] };
    calls += 1;
    if (calls < 3) return {
      ok: false, code: 'INTERACTION_MODEL_REBUILDING', availability: 'rebuilding',
      pendingInputsAvailability: 'rebuilding', pendingInputsErrorCode: 'INPUT_QUEUE_UNAVAILABLE',
    };
    return { ok: true, messages: [message('reply-3')], pendingInputs: [] };
  });
  await harness.mount();
  await harness.advance(120);
  await harness.advance(250);
  assert.equal(calls, 3);
  assert.ok(harness.snapshots.every(item => item.refreshError === false));
  assert.ok(harness.snapshots.every(item => !item.pendingInputsErrorCode));
  assert.equal(harness.snapshots.at(-1)?.messages.some(item => item.id === 'reply-3'), true);
});

test('a transient queue keeps the known list until the next read clears it', async () => {
  let calls = 0;
  const harness = loadHook(async params => {
    if (params.view === 'cards') return { ok: true, cards: [] };
    calls += 1;
    if (calls === 1) return {
      ok: true, messages: [message('reply-1')],
      pendingInputsAvailability: 'rebuilding', pendingInputsErrorCode: 'INPUT_QUEUE_UNAVAILABLE',
    };
    return { ok: true, messages: [message('reply-1')], pendingInputs: [] };
  });
  await harness.mount();
  assert.ok(harness.snapshots.every(item => !item.pendingInputsErrorCode));
  await harness.advance(120);
  assert.equal(calls, 2);
  assert.ok(harness.snapshots.every(item => item.refreshError === false && !item.pendingInputsErrorCode));
});

test('a damaged read and exhausted rebuilding show the retry banner and a retry clears it', async () => {
  let mode: 'ok' | 'damaged' | 'rebuilding' = 'ok';
  const harness = loadHook(async params => {
    if (params.view === 'cards') return { ok: true, cards: [] };
    if (mode === 'damaged') return { ok: false, code: 'HISTORY_CORRUPT', availability: 'damaged' };
    if (mode === 'rebuilding') return { ok: false, code: 'INTERACTION_MODEL_REBUILDING', availability: 'rebuilding' };
    return { ok: true, messages: [message('reply-1')], pendingInputs: [] };
  });
  const view = await harness.mount();
  assert.equal(harness.snapshots.at(-1)?.status, 'ready');
  mode = 'damaged';
  const before = harness.snapshots.length;
  view.reload();
  for (let step = 0; step < 30; step++) await Promise.resolve();
  assert.equal(harness.snapshots.slice(before).some(item => item.refreshError), true);
  assert.equal(harness.snapshots.at(-1)?.status, 'ready');
  mode = 'ok';
  view.reload();
  for (let step = 0; step < 30; step++) await Promise.resolve();
  assert.equal(harness.snapshots.at(-1)?.refreshError, false);

  mode = 'rebuilding';
  view.reload();
  for (let step = 0; step < 30; step++) await Promise.resolve();
  const delays = [120, 250, 500, 1000, 1500, 2000];
  for (let index = 0; index < delays.length; index++) {
    assert.equal(harness.snapshots.at(-1)?.refreshError, false);
    await harness.advance(delays[index]!);
  }
  assert.equal(harness.snapshots.at(-1)?.refreshError, true);
  mode = 'ok';
  view.reload();
  for (let step = 0; step < 30; step++) await Promise.resolve();
  assert.equal(harness.snapshots.at(-1)?.refreshError, false);
  assert.equal(harness.snapshots.at(-1)?.messages.some(item => item.id === 'reply-1'), true);
});
