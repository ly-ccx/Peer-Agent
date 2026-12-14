import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { setImmediate as settle } from 'node:timers/promises';
import { runInNewContext } from 'node:vm';
import type { ReactElement } from 'react';
import * as jsxRuntime from 'react/jsx-runtime';
import { createI18n } from '@peer-agent/i18n';
import { parseQuietReply } from '@peer-agent/protocol';
import ts from 'typescript';
import { createCompositionGuard } from '../../chat/state/compositionGuard.ts';
import { stripHistoricalLocalRecordForDisplay } from '../../chat/state/historicalLocalRecord.ts';
import { normalizeBotMessage, quoteRefsFor, type BotChatMessage } from '../state/botConversationState.ts';
import { formatDrawerStamp } from '../state/drawerState.ts';
import { indexBotReplyThreads } from '../state/replyThreadState.ts';

type DrawerModule = typeof import('./ReplyThreadDrawer');

function mountDrawer() {
  const states: unknown[] = [];
  const refs: { current: unknown }[] = [];
  let stateIndex = 0;
  let refIndex = 0;
  const guard = createCompositionGuard();
  const source = ts.transpileModule(readFileSync(new URL('./ReplyThreadDrawer.tsx', import.meta.url), 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
  }).outputText;

  const dependencies: Record<string, unknown> = {
    react: {
      useState<T>(initial: T) {
        const idx = stateIndex++;
        if (!(idx in states)) states[idx] = initial;
        const setState = (next: T | ((prev: T) => T)) => {
          states[idx] = typeof next === 'function' ? (next as (prev: T) => T)(states[idx] as T) : next;
        };
        return [states[idx] as T, setState] as const;
      },
      useRef<T>(initial: T) {
        const idx = refIndex++;
        if (!(idx in refs)) refs[idx] = { current: initial };
        return refs[idx] as { current: T };
      },
      useEffect() {},
      useLayoutEffect() {},
    },
    'react/jsx-runtime': jsxRuntime,
    '@peer-agent/protocol': { parseQuietReply },
    '../../app/hooks/useCompositionGuard': { useCompositionGuard: () => guard },
    '../../chat/components/markdown/MarkdownMessage': {
      MarkdownMessage: ({ content }: { content: string }) => ({ type: 'MarkdownMessage', props: { content } }),
    },
    '../../chat/state/historicalLocalRecord': { stripHistoricalLocalRecordForDisplay },
    '../../ui/icons': { PeerIcon: ({ name }: { name: string }) => ({ type: 'PeerIcon', props: { name } }) },
    '../state/botConversationState': { quoteRefsFor },
    '../state/drawerState': { formatDrawerStamp },
    '../styles/bot-reply-thread.css': {},
  };

  const exports = {} as DrawerModule;
  runInNewContext(source, { exports, require: (id: string) => dependencies[id] });

  const render = (props: Parameters<DrawerModule['ReplyThreadDrawer']>[0]) => {
    stateIndex = 0;
    refIndex = 0;
    return exports.ReplyThreadDrawer(props);
  };
  return { render, guard };
}

function findAll(node: unknown, predicate: (el: ReactElement<Record<string, unknown>>) => boolean, out: ReactElement<Record<string, unknown>>[] = []): ReactElement<Record<string, unknown>>[] {
  if (!node || typeof node !== 'object') return out;
  if (Array.isArray(node)) {
    node.forEach((child) => findAll(child, predicate, out));
    return out;
  }
  const el = node as ReactElement<Record<string, unknown>>;
  if (typeof el.type === 'function') {
    return findAll((el.type as (props: unknown) => unknown)(el.props ?? {}), predicate, out);
  }
  if (predicate(el)) out.push(el);
  if (el.props && 'children' in el.props) findAll(el.props.children, predicate, out);
  return out;
}

function collectText(node: unknown): string {
  if (node == null || typeof node === 'boolean') return '';
  if (typeof node === 'string' || typeof node === 'number') return String(node);
  if (Array.isArray(node)) return node.map(collectText).join('');
  if (typeof node === 'object' && 'props' in node) {
    const el = node as { type?: unknown; props?: { children?: unknown; content?: string } };
    if (el.type === 'MarkdownMessage') return el.props?.content ?? '';
    if (typeof el.type === 'function') return collectText(el.type(el.props ?? {}));
    return collectText(el.props?.children);
  }
  return '';
}

function makeMsg(id: string, kind: 'agent_reply' | 'user_input', content: string, extra: Record<string, unknown> = {}): BotChatMessage {
  return normalizeBotMessage({
    id,
    kind,
    role: kind === 'user_input' ? 'user' : 'assistant',
    content,
    createdAt: '2026-12-14T01:20:00.000Z',
    ...extra,
  })!;
}

test('ReplyThreadDrawer switches paired vs user-only filter, jumps to origin/user/bot, and loads older history', async () => {
  const bot = makeMsg('bot-1', 'agent_reply', '建议一并修复三处硬伤');
  const u1 = makeMsg('u-1', 'user_input', '三处一起修', { inputId: 'in-1', quoteRefs: ['bot-1', '三处硬伤摘录'] });
  const f1 = makeMsg('bot-f1', 'agent_reply', '已派单 Matter #25', { replyTo: ['in-1'] });
  const summary = indexBotReplyThreads([bot, u1, f1]).byTargetId.get('bot-1');
  assert.ok(summary);

  const jumped: string[] = [];
  let loadedOlder = 0;
  const drawer = mountDrawer();
  const baseProps = {
    summary,
    botName: 'peer-dev',
    hasOlder: true,
    onLoadOlder: async () => { loadedOlder += 1; },
    onJump: (id: string) => jumped.push(id),
    i18n: createI18n('zh-CN'),
  };

  const pairedTree = drawer.render(baseProps);
  assert.equal(findAll(pairedTree, (el) => el.props['data-followup-id'] === 'bot-f1').length, 1);
  assert.match(collectText(pairedTree), /已派单 Matter #25/);
  assert.match(collectText(pairedTree), /三处硬伤摘录/);
  assert.match(collectText(pairedTree), /仅统计已加载的历史消息/);

  // Click jump buttons: origin, user, followup
  const jumpButtons = findAll(pairedTree, (el) => el.type === 'button' && /定位/.test(collectText(el)));
  assert.equal(jumpButtons.length, 3);
  jumpButtons.forEach((btn) => (btn.props.onClick as () => void)());
  assert.deepEqual(jumped, ['bot-1', 'u-1', 'bot-f1']);

  // Click load older button
  const loadOlderBtn = findAll(pairedTree, (el) => el.type === 'button' && collectText(el).includes('加载更早消息'))[0]!;
  (loadOlderBtn.props.onClick as () => void)();
  await settle();
  assert.equal(loadedOlder, 1);

  // Switch filter to user-only
  const userOnlyBtn = findAll(pairedTree, (el) => el.props['data-filter'] === 'user-only')[0]!;
  (userOnlyBtn.props.onClick as () => void)();
  const userOnlyTree = drawer.render(baseProps);
  assert.equal(findAll(userOnlyTree, (el) => el.props['data-followup-id'] === 'bot-f1').length, 0);
  assert.equal(findAll(userOnlyTree, (el) => el.props['data-quote-entry'] === 'u-1').length, 1);
});

test('ReplyThreadDrawer quick reply respects IME composition, sends quoteRefs, clears on success, and keeps text on failure', async () => {
  const bot = makeMsg('bot-1', 'agent_reply', '是否先出设计稿？');
  const sent: Array<{ text: string; quoteRefs: readonly string[] }> = [];
  let nextResult: { ok: boolean; code?: string } = { ok: false, code: 'DRAFT_LIMIT' };

  const drawer = mountDrawer();
  const props = {
    summary: undefined,
    originMessage: bot,
    botName: 'peer-dev',
    onJump() {},
    onSendQuotedReply: async (text: string, quoteRefs: readonly string[]) => {
      sent.push({ text, quoteRefs });
      return nextResult;
    },
    i18n: createI18n('zh-CN'),
  };

  let tree = drawer.render(props);
  assert.match(collectText(tree), /暂无针对此消息的引用回复/);

  // Type into drawer input
  const inputTarget = {};
  let input = findAll(tree, (el) => el.type === 'input')[0]!;
  (input.props.onChange as (event: { target: { value: string } }) => void)({ target: { value: '先出方案 A' } });
  tree = drawer.render(props);
  input = findAll(tree, (el) => el.type === 'input')[0]!;
  assert.equal(input.props.value, '先出方案 A');

  // IME composing Enter must NOT send
  (input.props.onCompositionStart as (event: { currentTarget: object }) => void)({ currentTarget: inputTarget });
  let prevented = false;
  (input.props.onKeyDown as (event: unknown) => void)({
    key: 'Enter',
    shiftKey: false,
    metaKey: false,
    ctrlKey: false,
    altKey: false,
    nativeEvent: { key: 'Enter', isComposing: true, target: inputTarget },
    preventDefault: () => { prevented = true; },
  });
  assert.equal(sent.length, 0);
  assert.equal(prevented, false);

  // End composition and release key
  (input.props.onCompositionEnd as (event: { currentTarget: object }) => void)({ currentTarget: inputTarget });
  (input.props.onKeyUp as (event: unknown) => void)({ nativeEvent: { key: 'Enter', target: inputTarget } });

  // Failed send preserves draft and surfaces error
  const sendBtn = findAll(tree, (el) => el.type === 'button' && el.props.className === 'bot-reply-thread-send-btn')[0]!;
  (sendBtn.props.onClick as () => void)();
  await settle();
  assert.equal(sent.length, 1);
  assert.equal(sent[0]?.text, '先出方案 A');
  assert.deepEqual([...(sent[0]?.quoteRefs ?? [])], ['bot-1', '是否先出设计稿？']);

  tree = drawer.render(props);
  input = findAll(tree, (el) => el.type === 'input')[0]!;
  assert.equal(input.props.value, '先出方案 A', 'failed submit must keep the user draft');
  assert.match(collectText(tree), /发送失败/);

  // Switching to another origin isolates its drawer draft while preserving bot-1's draft
  const otherBot = makeMsg('bot-2', 'agent_reply', '另一条消息');
  const otherTree = drawer.render({ ...props, originMessage: otherBot });
  assert.equal(findAll(otherTree, (el) => el.type === 'input')[0]?.props.value, '');
  tree = drawer.render(props);
  input = findAll(tree, (el) => el.type === 'input')[0]!;
  assert.equal(input.props.value, '先出方案 A');

  // Succeeding send via plain Enter clears draft and error
  nextResult = { ok: true };
  let enterPrevented = false;
  (input.props.onKeyDown as (event: unknown) => void)({
    key: 'Enter',
    shiftKey: false,
    metaKey: false,
    ctrlKey: false,
    altKey: false,
    nativeEvent: { key: 'Enter', isComposing: false, target: inputTarget },
    preventDefault: () => { enterPrevented = true; },
  });
  await settle();
  assert.equal(enterPrevented, true);
  assert.equal(sent.length, 2);

  tree = drawer.render(props);
  input = findAll(tree, (el) => el.type === 'input')[0]!;
  assert.equal(input.props.value, '');
  assert.doesNotMatch(collectText(tree), /发送失败/);

  // Read-only mode hides composer
  const roTree = drawer.render({ ...props, readOnly: true });
  assert.equal(findAll(roTree, (el) => el.type === 'input').length, 0);
});
