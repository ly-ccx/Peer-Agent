import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import type { ReactElement } from 'react';
import * as jsxRuntime from 'react/jsx-runtime';
import { createI18n } from '@peer-agent/i18n';
import ts from 'typescript';
import { formatConversationStamp, normalizeBotMessage, type BotChatMessage } from '../state/botConversationState.ts';
import { formatReplyPreviewText, indexBotReplyThreads } from '../state/replyThreadState.ts';

type BarModule = typeof import('./ReplyThreadBar');

function loadBar(): BarModule {
  const source = ts.transpileModule(readFileSync(new URL('./ReplyThreadBar.tsx', import.meta.url), 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
  }).outputText;
  const dependencies: Record<string, unknown> = {
    'react/jsx-runtime': jsxRuntime,
    '../../ui/icons': { PeerIcon: ({ name, size }: { name: string; size?: number }) => ({ type: 'PeerIcon', props: { name, size } }) },
    '../state/botConversationState': { formatConversationStamp },
    '../state/replyThreadState': { formatReplyPreviewText },
    '../styles/bot-reply-thread.css': {},
  };
  const exports = {} as BarModule;
  runInNewContext(source, { exports, require: (id: string) => dependencies[id] });
  return exports;
}

function collectText(node: unknown): string {
  if (node == null || typeof node === 'boolean') return '';
  if (typeof node === 'string' || typeof node === 'number') return String(node);
  if (Array.isArray(node)) return node.map(collectText).join('');
  if (typeof node === 'object' && 'props' in node) {
    const element = node as { type?: unknown; props?: { children?: unknown } };
    if (typeof element.type === 'function') return collectText(element.type(element.props ?? {}));
    return collectText(element.props?.children);
  }
  return '';
}

function collectIcons(node: unknown, names: string[] = []): string[] {
  if (!node || typeof node !== 'object') return names;
  if (Array.isArray(node)) {
    node.forEach((child) => collectIcons(child, names));
    return names;
  }
  const element = node as { type?: unknown; props?: { name?: string; children?: unknown } };
  if (typeof element.type === 'function') return collectIcons(element.type(element.props ?? {}), names);
  if (element.type === 'PeerIcon' && typeof element.props?.name === 'string') names.push(element.props.name);
  if (element.props && 'children' in element.props) collectIcons(element.props.children, names);
  return names;
}

function makeMessage(id: string, kind: 'agent_reply' | 'user_input', content: string, extra: Partial<BotChatMessage> & Record<string, unknown> = {}): BotChatMessage {
  const base = normalizeBotMessage({
    id,
    kind,
    role: kind === 'user_input' ? 'user' : 'assistant',
    content,
    createdAt: '2026-12-14T01:23:00.000Z',
    ...extra,
  })!;
  return {
    ...base,
    ...(extra.images ? { images: extra.images } : {}),
    ...(extra.attachments ? { attachments: extra.attachments } : {}),
  };
}

test('ReplyThreadBar stays strictly silent when summary is missing or count is 0', () => {
  const { ReplyThreadBar } = loadBar();
  const i18n = createI18n('zh-CN');
  assert.equal(ReplyThreadBar({ summary: undefined, i18n, onOpen() {} }), null);
  const bot = makeMessage('bot-1', 'agent_reply', '原文');
  assert.equal(
    ReplyThreadBar({
      summary: { targetMessageId: 'bot-1', targetMessage: bot, entries: [], count: 0, latestReply: bot },
      i18n,
      onOpen() {},
    }),
    null,
  );
});

test('ReplyThreadBar renders Scheme A status chip, count, latest preview, HH:mm clock, and toggles focus/open cleanly', () => {
  const { ReplyThreadBar } = loadBar();
  const bot = makeMessage('bot-1', 'agent_reply', '请确认方案');
  const u1 = makeMessage('u-1', 'user_input', '第一条回复', { quoteRefs: ['bot-1', '请确认方案'], createdAt: '2026-12-14T01:21:00.000Z' });
  const u2 = makeMessage('u-2', 'user_input', '三处一起修，带上裁剪', { quoteRefs: ['bot-1', '请确认方案'], createdAt: '2026-12-14T01:23:00.000Z' });
  const summary = indexBotReplyThreads([bot, u1, u2]).byTargetId.get('bot-1');
  assert.ok(summary);

  let opened = 0;
  const focused: unknown[] = [];
  const tree = ReplyThreadBar({
    summary,
    expanded: true,
    i18n: createI18n('zh-CN'),
    onOpen: () => { opened += 1; },
  }) as ReactElement<{ className: string; 'aria-expanded': boolean; onClick: (event: unknown) => void }>;

  assert.equal(tree.type, 'button');
  assert.equal(tree.props.className, 'bot-reply-thread-bar');
  assert.equal(tree.props['aria-expanded'], true);

  const text = collectText(tree);
  assert.match(text, /已回复/);
  assert.match(text, /2 条回复/);
  assert.match(text, /“三处一起修，带上裁剪”/);
  assert.match(text, /查看/);
  assert.deepEqual(collectIcons(tree), ['check', 'chevronRight']);

  tree.props.onClick({
    currentTarget: { focus: (opts: unknown) => focused.push(opts) },
  });
  assert.equal(opened, 1);
  assert.equal(focused.length, 1);
  assert.equal((focused[0] as { preventScroll?: boolean }).preventScroll, true);
});

test('ReplyThreadBar formats singular/plural English counts and image/attachment fallbacks', () => {
  const { ReplyThreadBar } = loadBar();
  const bot = makeMessage('bot-1', 'agent_reply', 'Please review');
  const imgReply = makeMessage('u-img', 'user_input', '', {
    quoteRefs: ['bot-1', 'Please review'],
    images: [{ id: 'i1', name: 'capture.png', dataUrl: 'data:image/png;base64,AA==' }],
  });
  const enI18n = createI18n('en-US');
  const oneSummary = indexBotReplyThreads([bot, imgReply]).byTargetId.get('bot-1');
  const oneText = collectText(ReplyThreadBar({ summary: oneSummary, expanded: false, i18n: enI18n, onOpen() {} }));
  assert.match(oneText, /Replied/);
  assert.match(oneText, /1 reply/);
  assert.match(oneText, /\[Image\]/);
  assert.match(oneText, /View/);

  const fileReply = makeMessage('u-file', 'user_input', '', {
    quoteRefs: ['bot-1', 'Please review'],
    attachments: [{ id: 'a1', name: 'notes.md', mimeType: 'text/markdown', size: 64, kind: 'text' }],
  });
  const twoSummary = indexBotReplyThreads([bot, imgReply, fileReply]).byTargetId.get('bot-1');
  const twoText = collectText(ReplyThreadBar({ summary: twoSummary, expanded: false, i18n: enI18n, onOpen() {} }));
  assert.match(twoText, /2 replies/);
  assert.match(twoText, /\[Attachment\]/);
});

test('ContinuousReply renders ReplyThreadBar only on settled agent replies with quoted replies', () => {
  const stub = (name: string) => (props: Record<string, unknown>) => ({ type: name, props });
  const transpile = (file: string) => ts.transpileModule(readFileSync(new URL(file, import.meta.url), 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
  }).outputText;
  let running = false;
  const dependencies: Record<string, unknown> = {
    react: { useRef: (current: unknown) => ({ current }) },
    'react/jsx-runtime': jsxRuntime,
    '@peer-agent/protocol': { parseQuietReply: (value: string) => ({ leadingText: value, isPureQuiet: !value.trim() }) },
    '../../chat/state/historicalLocalRecord': { stripHistoricalLocalRecordForDisplay: (value: string) => value },
    '../state/botActivityState': { isActivityRunning: () => running },
    '../state/botConversationState': { formatConversationStamp },
    '../state/replyThreadState': { formatReplyPreviewText },
    '../state/replyTraceState': { traceFooter: () => undefined, traceDuration: () => '' },
    '../../ui/icons': { PeerIcon: ({ name, size }: { name: string; size?: number }) => ({ type: 'PeerIcon', props: { name, size } }) },
    '../../ui/CopyButton': { CopyButton: stub('CopyButton') },
    '../styles/message-action-bar.css': {},
    '../styles/bot-reply-thread.css': {},
  };
  const load = (file: string, key: string) => {
    const exports: Record<string, unknown> = {};
    runInNewContext(transpile(file), {
      exports,
      require: (id: string) => dependencies[id] ?? new Proxy({}, {
        get: (_target, prop) => (typeof prop === 'string' ? stub(prop) : undefined),
      }),
    });
    dependencies[key] = exports;
    return exports;
  };
  load('./MessageActionBar.tsx', './MessageActionBar');
  load('./ReplyThreadBar.tsx', './ReplyThreadBar');
  const { ContinuousReply } = load('./ContinuousReply.tsx', './ContinuousReply') as {
    ContinuousReply: (props: Record<string, unknown>) => unknown;
  };

  const bot = makeMessage('bot-1', 'agent_reply', '方案已就绪');
  const u1 = makeMessage('u-1', 'user_input', '按方案 A 推进', { quoteRefs: ['bot-1', '方案已就绪'] });
  const summary = indexBotReplyThreads([bot, u1]).byTargetId.get('bot-1');
  const baseProps = {
    workspaceId: 'ws',
    reply: { type: 'reply', id: 'row-1', replyTo: [], aliases: ['bot-1'], messages: [bot], paragraphs: [{ id: 'bot-1', text: bot.content }], message: bot },
    referenceIds: [],
    anchors: new Map(),
    highlighted: false,
    i18n: createI18n('zh-CN'),
    onJump() {},
    onReload() {},
    onOpenDetails() {},
    onOpenReplyThread() {},
    workIndex: { byId: new Map(), byAnchor: new Map(), available: false },
    taskRows: [],
    onOpenWork() {},
  };

  // Settled agent reply with summary renders bar
  running = false;
  assert.match(collectText(ContinuousReply({ ...baseProps, replyThread: summary })), /已回复.*1 条回复.*按方案 A 推进/);

  // Settled agent reply without summary stays silent
  assert.doesNotMatch(collectText(ContinuousReply({ ...baseProps, replyThread: undefined })), /已回复/);

  // Running live reply must NOT render bar
  running = true;
  assert.doesNotMatch(collectText(ContinuousReply({ ...baseProps, replyThread: summary })), /已回复/);
});
