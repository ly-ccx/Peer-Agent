import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import ts from 'typescript';
import { ConversationStore } from '../../chat/state/conversationStore.ts';
import * as background from '../../chat/state/backgroundStreamBuffer.ts';
import * as streamResume from '../../chat/state/streamResume.ts';
import * as segments from '../../chat/state/streamSegments.ts';
import type { ChatMsg } from '../../chat/state/types.ts';

// Run the real subscriptions and read-only surface against one store. Only
// React scheduling, the window bridge and unrelated UI dependencies are stubbed.
function harness() {
  const store = new ConversationStore();
  const events: Record<string, (payload: any) => void> = {};
  const effects: Array<() => void> = [];
  const child = () => store.getSnapshot('child');
  const jsx = (type: unknown, props: any) => ({ type, props });
  let history: ChatMsg[] = [{ id: 'prompt', role: 'user', content: 'task' }];
  let snapshot: unknown = null;
  const reads: string[] = [];
  const api = new Proxy({
    chatStreamReattach: async ({ conversationId }: { conversationId: string }) => {
      reads.push(conversationId);
      return snapshot;
    },
  }, {
    get(target, key: string) {
      if (key === 'chatStreamReattach') return target.chatStreamReattach;
      return (listener: any) => { events[key] = listener; return () => {}; };
    },
  });
  const identity = (v: unknown) => v;
  const modules: Record<string, unknown> = {
    react: {
      memo: identity, useCallback: identity, useRef: (current: unknown) => ({ current }),
      useMemo: (fn: any) => fn(), useState: (initial: unknown) => [initial, () => {}],
      useEffect: (fn: any) => effects.push(fn), useLayoutEffect() {},
      useSyncExternalStore: (_subscribe: unknown, read: any) => read(),
    },
    'jsx-runtime': { jsx, jsxs: jsx }, clientApi: { clientApi: api },
    conversationStore: { conversationStore: store }, backgroundStreamBuffer: background,
    streamResume, streamSegments: segments, 'streamProfiler.ts': { getStreamProfiler: () => ({ bump() {} }) },
    useTypewriterStream: { useTypewriterStream: () => ({}) },
    latestValueThrottle: { createLatestValueThrottle: () => ({}) },
    frameCoalescer: { createFrameCoalescer: () => ({ request: (fn: any) => fn() }) },
    conversationStreamRouterSingleton: { acquireStreamRouterLease: () => ({ acquired: true }) },
    browserToolReveal: { shouldRevealBrowserPanel: () => false },
    useConversationState: { useConversationState: () => ({ state: child(), actions: {
      beginLoad: () => store.beginLoad('child'), commitLoad: (patch: any) => store.commitLoad('child', patch),
    } }) },
    conversationLoad: { loadConversationMessages: async () => ({ messages: history }) },
    conversationEmptyStatePolicy: { shouldShowConversationLoadingPlaceholder: () => false },
    storedMatterAssignment: { projectStoredMatterUserMessage: identity },
    InlineMarkdown: { WorkspacePathContext: {} },
    interactionContext: { InteractionActionsContext: {}, InteractionStreamingContext: {} },
    chatTurns: {
      groupMessagesIntoTurnsIncremental: () => ({ turns: [] }), shouldVirtualizeChatTurns: () => false,
    },
    VirtualChatTurnList: { VirtualChatTurnList: 'transcript' },
    taskExecutionDuration: { formatDuration: (ms: number | null | undefined) => (ms && ms > 0 ? `${Math.floor(ms / 1000)}s` : null) },
    MarkdownMessage: { MarkdownMessage: ({ content }: { content: string }) => ({ type: 'div', props: { children: content } }) },
  };
  function load(file: string) {
    const exports: any = {};
    const code = ts.transpileModule(readFileSync(new URL(file, import.meta.url), 'utf8'), {
      compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022, jsx: ts.JsxEmit.ReactJSX },
    }).outputText;
    runInNewContext(code, { exports, require: (id: string) => modules[id.split('/').at(-1)!] ?? {} });
    return exports;
  }
  load('../../chat/hooks/useConversationStreamRouter.ts').useConversationStreamRouter({ activeConversationId: 'main' });
  effects.splice(0).forEach(fn => fn());
  const { ReadOnlyConversationView } = load('./ReadOnlyConversationView.tsx');
  const { WorkerProgress } = load('../matter/Finalization.tsx');
  function find(node: any): any {
    if (Array.isArray(node)) return node.map(find).find(Boolean);
    if (!node || typeof node !== 'object') return;
    return node.type === 'transcript' ? node.props : find(node.props?.children);
  }
  return {
    store, child, reads,
    setSnapshot(value: unknown) { snapshot = value; },
    commit(content: string) { history.push({ id: 'saved', role: 'assistant', content }); },
    send(kind: string, revision: number, fields: object = {}) {
      events['onChatStream' + kind]({ streamId: 'worker-test', conversationId: 'child', streamRevision: revision, ...fields });
    },
    progress(phase: string) {
      return WorkerProgress({ conversationId: 'child', value: { phase, chars: 9379, elapsedMs: 83000, attempt: 2 }, zh: true });
    },
    render(mount = false) {
      const tree = ReadOnlyConversationView({
        conversationId: 'child', externalStreaming: mount, isActive: false, i18n: { t: identity },
      });
      const mounted = effects.splice(0);
      if (mount) mounted.slice(0, 3).forEach(fn => fn());
      return find(tree);
    },
    mountLive() {
      ReadOnlyConversationView({ conversationId: 'child', externalStreaming: true, isActive: true, i18n: { t: identity } });
      effects.splice(0).slice(0, 3).forEach(fn => fn());
    },
  };
}

test('worker chunks render in isolation, retry resets preview and disk replaces the live bubble', async () => {
  const h = harness();
  h.store.setState('main', { isStreaming: true, streamId: 'main-stream' });
  const main = h.store.getSnapshot('main');
  assert.ok(h.progress('streaming'));
  h.send('Thinking', 1, { content: '分析', kind: 'reasoning' });
  assert.equal(h.render().lastMessage.segments[0].content, '分析');
  assert.equal(h.progress('streaming'), null);
  h.send('Delta', 2, { content: '残文' });
  assert.equal(h.render().lastMessage.content, '残文');
  h.send('Delta', 3, { content: '', resetPreview: true });
  assert.equal(h.render().lastMessage.segments.length, 0);
  assert.ok(h.progress('streaming'));
  h.send('ToolCall', 4, { tool: 'read', args: {}, toolCallId: 't' });
  assert.equal(h.progress('executing_tool'), null);
  h.send('ToolResult', 5, { toolCallId: 't', result: 'ok' });
  assert.equal(h.render().lastMessage.segments[0].result, 'ok');
  h.send('Delta', 6, { content: '报告' });
  assert.equal(h.progress('streaming'), null);
  for (const phase of ['waiting_headers', 'retrying_backoff', 'settling', 'executing_tool']) assert.ok(h.progress(phase));
  h.commit('报告');
  h.send('Done', 6);
  assert.equal(h.child().isStreaming, false);
  assert.equal(h.store.resolveConversation('worker-test'), null);
  h.render(true);
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(h.child().messages.map(m => m.id), ['prompt', 'saved']);
  assert.equal(h.store.getSnapshot('main'), main);
});

test('mid-stream reattach restores the prefix and replays only chunks newer than the snapshot', async () => {
  const h = harness();
  const prefix = '文'.repeat(3000);
  h.setSnapshot({ conversationId: 'child', streamId: 'worker-test', isStreaming: true,
    accumulatedText: prefix, accumulatedThinking: '分析', streamRevision: 8 });
  h.mountLive();
  h.send('Delta', 8, { content: '文' });
  h.send('Delta', 9, { content: '续' });
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(h.reads, ['child']);
  assert.equal(h.child().messages.length, 2);
  assert.equal(h.render().lastMessage.content, prefix + '续');
  assert.equal(h.child().isStreaming, true);
  h.send('Aborted', 9);
  assert.equal(h.child().isStreaming, false);
  assert.equal(h.store.getSnapshot('main').isStreaming, false);
});

test('late snapshots cannot reopen a worker after a terminal event', async () => {
  const h = harness();
  h.setSnapshot({ conversationId: 'child', streamId: 'worker-test', isStreaming: true,
    accumulatedText: 'partial', accumulatedThinking: '', streamRevision: 2 });
  h.mountLive();
  h.send('Delta', 2, { content: 'partial' });
  h.send('Error', 2, { error: 'timeout' });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(h.child().isStreaming, false);
  assert.equal(h.child().streamId, null);
  assert.equal(h.store.resolveConversation('worker-test'), null);
});
