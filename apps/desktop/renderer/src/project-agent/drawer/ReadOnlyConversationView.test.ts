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

test('E03-E1 repeated Bot-switch and TaskWorkspace reattach with concurrent old/new revisions keeps exact Chinese+Emoji+Thinking+deduped tools and hides WorkerProgress', async () => {
  const h = harness();
  let resolveReattach: ((value: any) => void) | null = null;
  let reattachCount = 0;
  const origReattach = h.store.reattachWorker.bind(h.store);

  // Start streaming Chinese + Emoji Thinking & Text from external worker
  assert.ok(h.progress('streaming'));
  h.send('Thinking', 1, { content: '正在分析目录结构 ', kind: 'reasoning' });
  h.send('Thinking', 2, { content: '🔍…', kind: 'reasoning' });
  h.send('Delta', 3, { content: '第一步：清理缓存目录 🚀' });
  assert.equal(h.progress('streaming'), null);

  // Simulate Bot switch away (bucket reset / fresh attach) and switch back with deferred RPC
  h.store.reset('child');
  const firstAttach = origReattach('child', () => new Promise(resolve => {
    reattachCount += 1;
    resolveReattach = resolve;
  }));
  // While reattach RPC is in flight, both stale (<= 4) and newer (5, 6, 7) events arrive!
  h.send('Delta', 4, { content: '✨，预计释放 ' });
  h.send('ToolCall', 5, { tool: 'codex.commandExecution', displayName: 'codex.commandExecution', args: { summary: 'df -h' }, toolCallId: 'tool_e1_1' });
  // Duplicate ToolCall with same toolCallId must update in place, never create 2nd card
  h.send('ToolCall', 6, { tool: 'codex.commandExecution', displayName: 'codex.commandExecution', args: { summary: 'df -h' }, toolCallId: 'tool_e1_1' });
  h.send('ToolResult', 7, { toolCallId: 'tool_e1_1', result: '{"status":"success","exitCode":0}' });

  resolveReattach!({
    conversationId: 'child',
    streamId: 'worker-test',
    isStreaming: true,
    streamRevision: 4,
    accumulatedThinking: '正在分析目录结构 🔍…',
    accumulatedText: '第一步：清理缓存目录 🚀✨，预计释放 ',
    segments: [
      { type: 'thinking', content: '正在分析目录结构 🔍…', kind: 'reasoning' },
      { type: 'text', content: '第一步：清理缓存目录 🚀✨，预计释放 ' },
    ],
  });
  await firstAttach;

  // Verify revision 4 was NOT duplicated and revisions 5..7 were replayed with deduped tool card
  let tail = h.render().lastMessage;
  assert.equal(tail.content, '第一步：清理缓存目录 🚀✨，预计释放 ');
  assert.equal(tail.segments.filter((s: any) => s.type === 'tool-call').length, 1);
  assert.equal(tail.segments[2].result, '{"status":"success","exitCode":0}');
  assert.equal(h.progress('streaming'), null);

  // Simulate a second reattach while already streaming where server is ahead (missed gap revs 8..9)
  // AND a stale revision 7 arrives concurrently
  h.send('Thinking', 7, { content: '重复思考不应拼入', kind: 'reasoning' });
  await origReattach('child', async () => {
    reattachCount += 1;
    return {
      conversationId: 'child',
      streamId: 'worker-test',
      isStreaming: true,
      streamRevision: 9,
      accumulatedThinking: '正在分析目录结构 🔍…工具已返回 🧠',
      accumulatedText: '第一步：清理缓存目录 🚀✨，预计释放 12.4 GB',
      segments: [
        { type: 'thinking', content: '正在分析目录结构 🔍…', kind: 'reasoning' },
        { type: 'text', content: '第一步：清理缓存目录 🚀✨，预计释放 ' },
        { type: 'tool-call', tool: 'codex.commandExecution', displayName: 'codex.commandExecution', args: { summary: 'df -h' }, toolCallId: 'tool_e1_1', result: '{"status":"success","exitCode":0}' },
        { type: 'thinking', content: '工具已返回 🧠', kind: 'reasoning' },
        { type: 'text', content: '12.4 GB' },
      ],
    };
  });
  // Replay stale rev 9 (ignored) and fresh rev 10 (appended!)
  h.send('Delta', 9, { content: '重复尾巴' });
  h.send('Delta', 10, { content: ' 空间。🎉' });

  tail = h.render().lastMessage;
  assert.equal(reattachCount, 2);
  assert.equal(tail.content, '第一步：清理缓存目录 🚀✨，预计释放 12.4 GB 空间。🎉');
  assert.deepEqual(
    tail.segments.map((s: any) => s.type),
    ['thinking', 'text', 'tool-call', 'thinking', 'text'],
  );
  assert.equal(tail.segments[0].content, '正在分析目录结构 🔍…');
  assert.equal(tail.segments[3].content, '工具已返回 🧠');
  assert.equal(h.progress('streaming'), null);

  // Smooth transition to settled disk history with zero duplicate assistant message
  h.commit('第一步：清理缓存目录 🚀✨，预计释放 12.4 GB 空间。🎉');
  h.send('Done', 11);
  h.render(true);
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(h.child().isStreaming, false);
  assert.deepEqual(h.child().messages.map((m: any) => m.id), ['prompt', 'saved']);
});
