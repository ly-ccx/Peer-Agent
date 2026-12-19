import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { createContext, runInContext } from 'node:vm';
import ts from 'typescript';
import { createI18n } from '@peer-agent/i18n';
import type { DirectConversationRuntime, ProjectAgentActivity, RuntimeBinding } from '@peer-agent/protocol';

const root = path.dirname(new URL(import.meta.url).pathname);
const real = new Set([
  'quietFeedGrouping.ts',
  'conversationPager.ts',
  'conversationRefresh.ts',
  'conversationTransient.ts',
  'conversationValueEquality.ts',
  'useBotConversation.ts',
]);

interface HarnessOptions {
  readonly read: (params: Record<string, unknown>) => Promise<Record<string, unknown>>;
  readonly setRuntime?: (params: Record<string, unknown>) => Promise<Record<string, unknown>>;
  readonly draftRuntimeOverride?: RuntimeBinding | null;
  readonly onSessionSend?: (input: Record<string, unknown>) => void;
}

function loadHookHarness(options: HarnessOptions) {
  const timers: { id: number; at: number; fn: (() => void) | null }[] = [];
  let clock = 0;
  let nextTimer = 1;
  const cleanups: Array<() => void> = [];
  let states: unknown[] = [];
  let refs: { current: unknown }[] = [];
  let stateCursor = 0;
  let refCursor = 0;
  let activityListener: ((event: ProjectAgentActivity) => void) | null = null;
  let mergedActivities: ProjectAgentActivity[] = [];
  let draftState: { runtimeOverride?: RuntimeBinding | null } = {
    ...(options.draftRuntimeOverride !== undefined ? { runtimeOverride: options.draftRuntimeOverride } : {}),
  };
  let latestReturn: Record<string, any> | null = null;

  let busChange: (() => void) | undefined;
  const clientApi = {
    botBus: { onChange(listener: () => void) { busChange = listener; return () => { busChange = undefined; }; } },
    projectAgentReadConversation: options.read,
    projectAgentSetConversationRuntime: options.setRuntime ?? (async () => ({ ok: true })),
    projectAgentMarkRead: async () => {},
    onProjectAgentConversationChanged: () => () => {},
    onProjectAgentChanged: () => () => {},
    onProjectAgentActivity: (listener: (event: ProjectAgentActivity) => void) => {
      activityListener = listener;
      return () => { activityListener = null; };
    },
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
      useInputRecoverySession: () => ({
        hasUnsavedChanges: () => false,
        flush: async () => {},
        observeReceived: () => {},
        getSnapshot: () => ({ draft: { ...draftState }, rejected: {} }),
        send: async (payload: Record<string, unknown>) => {
          // Simulates real session.send clearing draft.runtimeOverride synchronously.
          draftState = { ...draftState, runtimeOverride: undefined };
          options.onSessionSend?.(payload);
          return { ok: true, input: { workspaceId: 'ws-1', inputId: 'in-1' } };
        },
        retry: async () => ({ ok: true }),
        discard: async () => ({ ok: true }),
        restoreToDraft: async () => ({ ok: true }),
      }),
      useInputRecoveryState: () => ({ pending: [], received: [], sending: [], rejected: {}, mutating: [], ready: true }),
    };
    if (base === 'inputRecoveryProjection.ts') return { conversationInputKeys: {} };
    if (base === 'botActivityState.ts') return {
      attachBotProcesses: (rows: unknown) => rows,
      isActivityRunning: (act: ProjectAgentActivity | null) => Boolean(act && !act.finishedAt),
      mergeBotActivity: (_current: unknown, event: ProjectAgentActivity) => {
        mergedActivities.push(event);
        return event;
      },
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
      createBrowserFrameScheduler: () => (cb: () => void) => cb(),
      createLeadingFrameBatch: ({ commit }: { commit: (event: ProjectAgentActivity) => void }) => ({
        cancel() {},
        push(event: ProjectAgentActivity) { commit(event); },
      }),
    };
    if (file === '@peer-agent/protocol' || file.startsWith('@peer-agent/')) return {
      projectBotRecoveryStatus: () => null,
      projectInputWasReceived: (res: { input?: { workspaceId?: string; inputId?: string } }, ws: string, id: string) =>
        res?.input?.workspaceId === ws && res?.input?.inputId === id,
    };
    throw new Error(`unexpected module ${file}`);
  };

  function load(file: string): Record<string, unknown> {
    const cached = cache.get(file);
    if (cached) return cached.exports;
    const module = { exports: {} as Record<string, unknown> };
    cache.set(file, module);
    if (!real.has(path.basename(file))) {
      module.exports = stub(file);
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
      if (name === 'react') {
        return {
          useState: <T>(initial: T | (() => T)) => {
            const index = stateCursor++;
            if (!(index in states)) states[index] = typeof initial === 'function' ? (initial as () => T)() : initial;
            const setState = (next: T | ((prev: T) => T)) => {
              const prev = states[index] as T;
              states[index] = typeof next === 'function' ? (next as (prev: T) => T)(prev) : next;
              render();
            };
            return [states[index], setState];
          },
          useRef: <T>(initial: T) => {
            const index = refCursor++;
            if (!(index in refs)) refs[index] = { current: initial };
            return refs[index];
          },
          useCallback: <T>(fn: T) => fn,
          useMemo: <T>(fn: () => T) => fn(),
          useLayoutEffect: (fn: () => void | (() => void)) => {
            if (!mounted) {
              const cleanup = fn();
              if (typeof cleanup === 'function') cleanups.push(cleanup);
            }
          },
          useEffect: (fn: () => void | (() => void)) => {
            if (!mounted) {
              const cleanup = fn();
              if (typeof cleanup === 'function') cleanups.push(cleanup);
            }
          },
        };
      }
      if (name.startsWith('.')) {
        const resolved = path.resolve(path.dirname(file), name);
        for (const candidate of [resolved, `${resolved}.ts`, `${resolved}.tsx`]) {
          if (existsSync(candidate)) return load(candidate);
        }
        return stub(resolved);
      }
      return stub(name);
    }, module);
    return module.exports;
  }

  const exports = load(path.join(root, 'useBotConversation.ts')) as {
    useBotConversation: (ws: string, viewing?: boolean, global?: boolean, convId?: string, mainConvId?: string, activeId?: string) => Record<string, any>;
    shouldAcceptBotActivity: (event: { workspaceId: string; conversationId?: string }, ws: string, effectiveId?: string) => boolean;
    applyOptimisticThreadRuntime: (prev: DirectConversationRuntime | undefined, binding: RuntimeBinding, convId?: string) => DirectConversationRuntime;
  };

  let mounted = false;
  let hookArgs: [string, boolean?, boolean?, string?, string?, string?] = ['ws-1', true, false, undefined, 'conv-main'];
  let rendering = false;
  const render = () => {
    if (rendering) return;
    rendering = true;
    try {
      stateCursor = 0;
      refCursor = 0;
      latestReturn = exports.useBotConversation(...hookArgs);
      mounted = true;
    } finally {
      rendering = false;
    }
  };

  const flush = async () => {
    for (let i = 0; i < 6; i += 1) await new Promise(resolve => setImmediate(resolve));
  };
  const advance = async (ms: number) => {
    clock += ms;
    const due = timers.filter(item => item.fn && item.at <= clock).sort((a, b) => a.at - b.at);
    for (const item of due) {
      const fn = item.fn;
      item.fn = null;
      fn?.();
      await flush();
    }
  };

  return {
    exports,
    mount: (...args: [string, boolean?, boolean?, string?, string?, string?]) => {
      hookArgs = args;
      mounted = false;
      states = [];
      refs = [];
      mergedActivities = [];
      render();
    },
    emitBus: () => busChange?.(),
    current: () => latestReturn!,
    emitActivity: (event: ProjectAgentActivity) => activityListener?.(event),
    mergedActivities: () => mergedActivities,
    flush,
    advance,
    unmount: () => { while (cleanups.length) cleanups.pop()?.(); },
  };
}

test('main chat rejects Matter and branch thread activity events while accepting its own conversationId', async () => {
  const harness = loadHookHarness({
    read: async params => params.view === 'cards'
      ? { ok: true, cards: [] }
      : {
        ok: true,
        messages: [],
        threadRuntime: { conversationId: 'conv-main', runtimeState: 'empty' },
      },
  });
  harness.mount('ws-1', true, false, undefined, 'conv-main');
  await harness.flush();

  const { shouldAcceptBotActivity } = harness.exports;
  assert.equal(shouldAcceptBotActivity({ workspaceId: 'ws-1', conversationId: 'matter-9' }, 'ws-1', 'conv-main'), false);
  assert.equal(shouldAcceptBotActivity({ workspaceId: 'ws-1', conversationId: 'matter-9' }, 'ws-1', undefined), false);
  assert.equal(shouldAcceptBotActivity({ workspaceId: 'ws-1', conversationId: undefined }, 'ws-1', 'conv-main'), false);
  assert.equal(shouldAcceptBotActivity({ workspaceId: 'ws-1', conversationId: 'conv-main' }, 'ws-1', 'conv-main'), true);

  const baseActivity: ProjectAgentActivity = {
    workspaceId: 'ws-1', conversationId: 'matter-9', turnId: 'turn-matter', revision: 1,
    startedAt: '2026-12-10T00:00:00.000Z', replyTo: [], phase: 'thinking', replyText: 'Matter streaming', segments: [],
  };
  harness.emitActivity(baseActivity);
  assert.equal(harness.mergedActivities().length, 0, 'Matter activity must never leak into main chat');

  harness.emitActivity({ ...baseActivity, conversationId: 'conv-branch-2', turnId: 'turn-branch' });
  assert.equal(harness.mergedActivities().length, 0, 'Branch thread activity must never leak into main chat');

  harness.emitActivity({ ...baseActivity, conversationId: 'conv-main', turnId: 'turn-main' });
  assert.equal(harness.mergedActivities().length, 1);
  assert.equal(harness.mergedActivities()[0]?.turnId, 'turn-main');
  harness.unmount();
});

test('independent direct conversation refreshes view:cards instead of short-circuiting', async () => {
  const calls: Record<string, unknown>[] = [];
  const harness = loadHookHarness({
    read: async params => {
      calls.push(params);
      if (params.view === 'cards') return { ok: true, cards: [{ cardId: 'c1', kind: 'agent_unavailable', resolvedState: 'resolved' }] };
      return { ok: true, messages: [], threadRuntime: { conversationId: 'conv-direct-2', runtimeState: 'locked' } };
    },
  });
  harness.mount('ws-1', true, false, 'conv-direct-2', 'conv-main');
  await harness.flush();
  await harness.advance(200);

  const cardCall = calls.find(call => call.view === 'cards');
  assert.ok(cardCall, 'Expected view:cards RPC call for independent thread');
  assert.equal(cardCall.conversationId, 'conv-direct-2');
  harness.unmount();
});

test('switching engine applies optimistic threadRuntime with zero flicker on send and rolls back cleanly on RPC failure', async () => {
  const peerLock: DirectConversationRuntime = {
    conversationId: 'conv-main',
    runtimeState: 'locked',
    lockedRuntime: {
      kind: 'peer', instanceId: 'peer-builtin', manifestId: 'peer',
      accountScopeFingerprint: 'fp-peer', lockedAt: '2026-12-10T00:00:00.000Z',
    },
    runtimeCandidate: { kind: 'peer', instanceId: 'peer-builtin' },
  };
  let resolveRpc: ((value: Record<string, unknown>) => void) | null = null;
  let shouldFail = false;

  const harness = loadHookHarness({
    draftRuntimeOverride: { kind: 'codex', instanceId: 'codex-default', model: 'gpt-5.4', effort: 'high' },
    read: async params => params.view === 'cards'
      ? { ok: true, cards: [] }
      : { ok: true, messages: [], threadRuntime: peerLock },
    setRuntime: async () => new Promise(resolve => {
      if (shouldFail) {
        resolve({ ok: false, code: 'RUNTIME_ADMISSION_BLOCKED' });
      } else {
        resolveRpc = resolve;
      }
    }),
  });

  harness.mount('ws-1', true, false, undefined, 'conv-main');
  await harness.flush();
  assert.equal(harness.current().threadRuntime.lockedRuntime.kind, 'peer');

  // Start switching to Codex (RPC stays in flight).
  const codexBinding: RuntimeBinding = { kind: 'codex', instanceId: 'codex-default', model: 'gpt-5.4', effort: 'high' };
  const switchPromise = harness.current().setConversationRuntime(codexBinding);

  // Immediately after calling setConversationRuntime, threadRuntime is optimistically Codex!
  assert.equal(harness.current().threadRuntime.lockedRuntime.kind, 'codex');
  assert.equal(harness.current().threadRuntime.runtimeCandidate.model, 'gpt-5.4');
  assert.equal(harness.current().threadRuntime.runtimeCandidate.effort, 'high');

  // Click Send immediately (which clears draft.runtimeOverride) while RPC is still in flight.
  await harness.current().send();
  assert.equal(harness.current().threadRuntime.lockedRuntime.kind, 'codex', 'must not flicker back to peer on send');
  assert.equal(harness.current().threadRuntime.runtimeCandidate.model, 'gpt-5.4');

  // Complete the RPC with authoritative server response.
  resolveRpc!({
    ok: true,
    threadRuntime: {
      conversationId: 'conv-main',
      runtimeState: 'locked',
      lockedRuntime: {
        kind: 'codex', instanceId: 'codex-default', manifestId: 'codex',
        accountScopeFingerprint: 'fp-codex', lockedAt: '2026-12-10T00:01:00.000Z',
      },
      runtimeCandidate: codexBinding,
    },
  });
  const okResult = await switchPromise;
  assert.deepEqual({ ...okResult }, { ok: true });
  assert.equal(harness.current().threadRuntime.lockedRuntime.kind, 'codex');

  // Now simulate a failed engine switch -> must roll back and return structured error!
  shouldFail = true;
  const failResult = await harness.current().setConversationRuntime({ kind: 'claude_code', instanceId: 'claude-default' });
  assert.deepEqual({ ...failResult }, { ok: false, code: 'RUNTIME_ADMISSION_BLOCKED' });
  assert.equal(harness.current().threadRuntime.lockedRuntime.kind, 'codex', 'rolled back to confirmed Codex lock');
  harness.unmount();
});

test('deliveryBlockerMessageKey and historyContinueErrorKey map all codes to natural copy without raw error codes', () => {
  const zh = createI18n('zh-CN');
  const en = createI18n('en-US');
  const compileExports = (relPath: string) => {
    const file = path.resolve(root, relPath);
    const source = ts.transpileModule(readFileSync(file, 'utf8'), {
      compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
    }).outputText;
    const exports: Record<string, any> = {};
    runInContext(`(function(exports, require){${source}})`, createContext({ console, Object, Array, Map, Set, String, Number, Boolean, RegExp }))(
      exports,
      (id: string) => {
        if (id.includes('recoveryPresentation')) {
          return {
            accountAdmissionMessage: (code?: string) => ({
              config_lock_busy: 'projectAgent.delivery.configLockBusy',
              account_db_busy: 'projectAgent.delivery.accountDbBusy',
              account_version_changed: 'projectAgent.delivery.accountVersionChanged',
              account_state_unavailable: 'projectAgent.delivery.accountUnavailable',
            } as Record<string, string>)[code ?? ''],
          };
        }
        return new Proxy({}, { get: () => () => null });
      },
    );
    return exports;
  };

  const { deliveryBlockerMessageKey } = compileExports('../conversation/BotRecoveryControl.tsx');
  for (const code of [
    'INPUT_EXECUTION_FAILED',
    'INPUT_COMMIT_FAILED',
    'CORRUPT_INPUT_QUEUE',
    'STORE_LOCK_BUSY',
    'MODEL_UNAVAILABLE',
    'runtime_acp_transport_unavailable',
    'codex_unauthorized',
    'codex_usage_limit',
    'codex_rate_limit',
    'UNKNOWN_CODE_XYZ',
  ]) {
    const key = deliveryBlockerMessageKey(code, 'execution');
    assert.doesNotMatch(zh.t(key), /\b[A-Z]{2,}(?:_[A-Z0-9]+)+\b/, `zh blocker ${code}`);
    assert.doesNotMatch(en.t(key), /\b[A-Z]{2,}(?:_[A-Z0-9]+)+\b/, `en blocker ${code}`);
    assert.doesNotMatch(zh.t(key), /\{code\}/, `zh interpolation ${code}`);
    assert.doesNotMatch(en.t(key), /\{code\}/, `en interpolation ${code}`);
  }

  const { historyContinueErrorKey } = compileExports('../HistorySheet.tsx');
  for (const [code, expected] of [
    ['NOT_FOUND', 'projectAgent.history.continueTargetUnavailable'],
    ['WORKSPACE_NOT_FOUND', 'projectAgent.history.continueTargetUnavailable'],
    ['HOST_OFFLINE', 'projectAgent.history.continueHostOffline'],
    ['BOT_TURN_IN_FLIGHT', 'projectAgent.history.continueBusy'],
    ['CONVERSATION_LEGACY_READONLY', 'projectAgent.history.continueReadonly'],
    ['INVALID_INPUT', 'projectAgent.history.continueFailed'],
  ] as const) {
    assert.equal(historyContinueErrorKey(code), expected, code);
    assert.doesNotMatch(zh.t(expected), /\b[A-Z]{2,}(?:_[A-Z0-9]+)+\b/, code);
    assert.doesNotMatch(en.t(expected), /\b[A-Z]{2,}(?:_[A-Z0-9]+)+\b/, code);
  }
});

test('conversation pager never requests or subscribes to a split quiet feed, including active handoffs', async () => {
  const reads: Record<string, unknown>[] = [];
  const harness = loadHookHarness({ read: async p => {
    if (p.view === 'cards') return { ok: true, cards: [] };
    reads.push(p);
    return { ok: true, messages: [] };
  } });
  for (const id of [undefined, 'handoff-a', 'handoff-b', 'root']) {
    harness.mount('ws-1', true, false, id, 'root', 'handoff-b');
    await harness.flush();
    assert.ok(reads.length);
    assert.equal(reads.at(-1)?.includeQuietFeed, undefined);
    assert.equal(reads.at(-1)?.quietFeedVersion, undefined);
    assert.equal(harness.current().quietFeed, undefined);
    const before = reads.length;
    harness.emitBus();
    await harness.advance(150);
    assert.equal(reads.length, before);
    harness.unmount();
  }
});

test('explicit user send increments followRequestId and prefers logicalConversationId over stale handoff activeId', async () => {
  const sent: Array<Record<string, unknown>> = [];
  const reads: Array<Record<string, unknown>> = [];
  const harness = loadHookHarness({
    read: async p => {
      if (p.view === 'cards') return { ok: true, cards: [] };
      reads.push(p);
      return {
        ok: true,
        conversationId: 'logical-uuid-L',
        logicalConversationId: 'logical-uuid-L',
        messages: [],
      };
    },
    onSessionSend: payload => {
      sent.push(payload);
    },
  });
  // Pass stale handoff-* as activeId while mainConversationId is the authoritative logical L.
  harness.mount('ws-1', true, false, undefined, 'logical-uuid-L', 'handoff-94c05c5f-stale');
  await harness.flush();
  const beforeFollow = harness.current().followRequestId;
  await harness.current().send('滴滴滴 还活着吗');
  await harness.flush();
  assert.ok(harness.current().followRequestId > beforeFollow, 'send() must increment followRequestId to pin viewport to bottom');
  const afterSendFollow = harness.current().followRequestId;
  await harness.current().answer('其它工具里的工作记录', 'card:question:reply:r1');
  await harness.flush();
  assert.equal(
    harness.current().followRequestId,
    afterSendFollow,
    'answer() must preserve a reader scroll position instead of forcing auto-scroll',
  );
  assert.equal(sent.length, 2);
  assert.notEqual(reads.at(-1)?.conversationId, 'handoff-94c05c5f-stale');
  // Live streaming activity on the authoritative logical conversation L must be accepted,
  // while stale handoff-* activity must not hijack the main conversation.
  harness.emitActivity({
    workspaceId: 'ws-1',
    conversationId: 'logical-uuid-L',
    turnId: 'turn-live-1',
    status: 'running',
    phase: 'streaming',
    startedAt: '2026-12-17T06:00:00Z',
    updatedAt: '2026-12-17T06:00:01Z',
    text: '正在处理…',
    steps: [],
  } as unknown as ProjectAgentActivity);
  await harness.flush();
  assert.equal(harness.mergedActivities().length, 1);
  assert.equal(harness.mergedActivities()[0]?.conversationId, 'logical-uuid-L');
  harness.emitActivity({
    workspaceId: 'ws-1',
    conversationId: 'handoff-94c05c5f-stale',
    turnId: 'turn-stale',
    status: 'running',
    phase: 'streaming',
    startedAt: '2026-12-17T06:00:00Z',
    updatedAt: '2026-12-17T06:00:02Z',
    text: 'stale',
    steps: [],
  } as unknown as ProjectAgentActivity);
  await harness.flush();
  assert.equal(harness.mergedActivities().length, 1);
  harness.unmount();
});
