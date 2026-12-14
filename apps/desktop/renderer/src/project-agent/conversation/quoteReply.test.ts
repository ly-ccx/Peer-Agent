import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import { createElement, type ReactElement } from 'react';
import * as react from 'react';
import * as jsxRuntime from 'react/jsx-runtime';
import { renderToStaticMarkup } from 'react-dom/server';
import { createI18n } from '@peer-agent/i18n';
import ts from 'typescript';
import { formatQuoteExcerpt } from '../state/replyReferenceState.ts';

const desktopRequire = createRequire(new URL('../../../../package.json', import.meta.url));
const shortcuts = desktopRequire('./electron/shared/desktop-shortcuts.mjs');

type MockElement = {
  readonly type: unknown;
  readonly props?: Record<string, unknown>;
};

function loadModule<T>(file: string, dependencies: Record<string, unknown>): T {
  const source = ts.transpileModule(readFileSync(new URL(file, import.meta.url), 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX, target: ts.ScriptTarget.ES2022 },
  }).outputText;
  const exports = {} as T;
  runInNewContext(source, {
    exports,
    require(id: string) {
      if (id === 'react/jsx-runtime') return jsxRuntime;
      if (id === 'react') return react;
      assert.ok(Object.hasOwn(dependencies, id), `Unexpected import ${id} in ${file}`);
      return dependencies[id];
    },
  });
  return exports;
}

const mockPeerIcon = {
  PeerIcon: ({ name, size, className }: { name: string; size?: number; className?: string }) => (
    { type: 'PeerIcon', props: { name, size, className } }
  ),
};

function loadQuoteChip() {
  return loadModule<typeof import('./QuoteChip')>('./QuoteChip.tsx', {
    '../../ui/icons': mockPeerIcon,
    '../state/replyReferenceState': { formatQuoteExcerpt },
  });
}

function loadReplyAnchors() {
  return loadModule<typeof import('./ReplyAnchors')>('./ReplyAnchors.tsx', {
    '../../ui/icons': mockPeerIcon,
    '../state/replyReferenceState': { formatQuoteExcerpt },
  });
}

function walkTree(node: unknown, visit: (element: MockElement) => void): void {
  if (!node || typeof node !== 'object') return;
  if (Array.isArray(node)) {
    for (const child of node) walkTree(child, visit);
    return;
  }
  const element = node as MockElement;
  if (typeof element.type === 'function') {
    walkTree((element.type as (props: Record<string, unknown>) => unknown)(element.props ?? {}), visit);
    return;
  }
  visit(element);
  if (element.props && 'children' in element.props) {
    walkTree(element.props.children, visit);
  }
}

function findElements(root: unknown, predicate: (element: MockElement) => boolean): MockElement[] {
  const matches: MockElement[] = [];
  walkTree(root, (element) => {
    if (predicate(element)) matches.push(element);
  });
  return matches;
}

function collectText(node: unknown): string {
  if (node == null || typeof node === 'boolean') return '';
  if (typeof node === 'string' || typeof node === 'number') return String(node);
  if (Array.isArray(node)) return node.map(collectText).join('');
  if (typeof node === 'object' && 'props' in node) {
    const element = node as MockElement;
    if (typeof element.type === 'function') return collectText((element.type as (props: Record<string, unknown>) => unknown)(element.props ?? {}));
    return collectText(element.props?.children);
  }
  return '';
}

test('QuoteChip renders 34px single-line structure, strips markdown in excerpt, preserves full title, and wires callbacks', () => {
  const { QuoteChip } = loadQuoteChip();
  let locateCalls = 0;
  let removeCalls = 0;
  const raw = '# 摘要\n点击 [方案 B](https://example.com) 查看 **关键改动** 和 `QuoteChip`';
  const tree = QuoteChip({
    text: raw,
    prefixLabel: '正在回复',
    source: 'Peer 助手',
    locateLabel: '查看引用原文',
    onLocate: () => { locateCalls += 1; },
    removeLabel: '取消引用',
    onRemove: () => { removeCalls += 1; },
  }) as ReactElement<{ className: string; title: string }>;

  assert.equal(tree.type, 'div');
  assert.equal(tree.props.className, 'bot-quote-chip');
  assert.ok(tree.props.title.includes('Peer 助手'));
  assert.ok(tree.props.title.includes(raw));

  // No legacy two-row wrapper
  assert.equal(findElements(tree, (el) => el.props?.className === 'bot-reply-bar-copy').length, 0);

  const icons = findElements(tree, (el) => el.type === 'PeerIcon');
  assert.deepEqual(
    icons.map((icon) => ({ name: icon.props?.name, size: icon.props?.size, className: icon.props?.className })),
    [
      { name: 'reply', size: 14, className: 'bot-quote-chip-icon' },
      { name: 'arrowUpRight', size: 13, className: undefined },
      { name: 'close', size: 13, className: undefined },
    ],
  );

  assert.equal(collectText(findElements(tree, (el) => el.props?.className === 'bot-quote-chip-prefix')[0]), '正在回复');
  assert.equal(collectText(findElements(tree, (el) => el.props?.className === 'bot-reply-bar-label')[0]), 'Peer 助手');
  assert.equal(
    collectText(findElements(tree, (el) => el.props?.className === 'bot-reply-bar-excerpt')[0]),
    '摘要 点击 方案 B 查看 关键改动 和 QuoteChip',
  );

  const actionsWrap = findElements(tree, (el) => el.props?.className === 'bot-quote-chip-actions');
  assert.equal(actionsWrap.length, 1);

  const buttons = findElements(tree, (el) => el.type === 'button');
  assert.equal(buttons.length, 2);
  assert.equal(buttons[0]?.props?.['aria-label'], '查看引用原文');
  assert.equal(buttons[1]?.props?.['aria-label'], '取消引用');
  (buttons[0]?.props?.onClick as () => void)();
  (buttons[1]?.props?.onClick as () => void)();
  assert.equal(locateCalls, 1);
  assert.equal(removeCalls, 1);
});

test('QuoteChip omits source author span when source is blank and hides locate button when onLocate is absent', () => {
  const { QuoteChip } = loadQuoteChip();
  const tree = QuoteChip({
    text: '单行测试',
    prefixLabel: '正在回复',
    source: '   ',
    removeLabel: '取消引用',
    onRemove: () => {},
  }) as ReactElement<{ title: string }>;

  assert.equal(findElements(tree, (el) => el.props?.className === 'bot-reply-bar-label').length, 0);
  assert.equal(collectText(findElements(tree, (el) => el.props?.className === 'bot-quote-chip-prefix')[0]), '正在回复');
  assert.doesNotMatch(collectText(tree), /正在回复\s*引用/);
  assert.equal(findElements(tree, (el) => el.type === 'button').length, 1);
  assert.ok(tree.props.title.includes('单行测试'));
});

test('BotComposer passes prefixLabel and empty source instead of duplicate Quote placeholder', () => {
  const receivedProps: Array<Record<string, unknown>> = [];
  const { BotComposer } = loadModule<typeof import('./BotComposer')>('./BotComposer.tsx', {
    '../../app/state/desktopShortcuts': {
      displayShortcut: (accelerator: string) => accelerator,
      isMacShortcuts: false,
      useDesktopShortcuts: () => ({ sendMessage: 'enter' }),
      useStopReplyShortcut: () => {},
    },
    '../../../../electron/shared/desktop-shortcuts.mjs': shortcuts,
    '../../chat/hooks/useInputPrediction': {
      useInputPrediction: ({ text }: { text: string }) => ({
        editorText: text,
        isPresented: false,
        onChange: () => {},
        onKeyDown: () => false,
        invalidate: () => {},
        isEditingComposition: () => false,
      }),
    },
    '../../chat/components/ComposerInputSuggestion': { ComposerInputSuggestion: () => null },
    './ResourceFeedbackCards': { ResourceFeedbackCards: () => null },
    './QuoteChip': {
      QuoteChip: (props: Record<string, unknown>) => {
        receivedProps.push(props);
        return null;
      },
    },
    '../../ui/icons': { PeerIcon: () => createElement('svg') },
    '../../app/hooks/useCompositionGuard': {
      useCompositionGuard: () => ({
        active: () => false,
        start: () => {},
        end: () => {},
        keyUp: () => {},
        keyDown: () => false,
        reset: () => {},
      }),
    },
    '../../chat/state/quickChatAttachments': { getClipboardFiles: () => [] },
    './useComposerAttachments': {
      useComposerAttachments: () => ({
        attachments: [],
        add: () => {},
        remove: () => {},
        error: null,
        reading: false,
        isReading: () => false,
      }),
    },
    './BotAttachments': { BotAttachments: () => null },
  });

  const draft = { text: '', quote: null, attachments: [] as const };
  for (const [locale, expectedPrefix] of [['zh-CN', '正在回复'], ['en-US', 'Replying to']] as const) {
    receivedProps.length = 0;
    renderToStaticMarkup(createElement(BotComposer, {
      i18n: createI18n(locale),
      botName: 'Peer',
      draft,
      onDraftChange: () => {},
      ready: true,
      quote: '**原文**',
      quoteSource: null,
      onQuoteRemove: () => {},
      onSend: () => {},
    }));
    assert.equal(receivedProps.length, 1);
    assert.equal(receivedProps[0]?.prefixLabel, expectedPrefix);
    assert.equal(receivedProps[0]?.source, '');
  }
});

test('ReplyAnchorPreview renders 30px single-line pill, strips markdown, keeps full description with time, and triggers onJump', () => {
  const { ReplyAnchorPreview, ReplyAnchors } = loadReplyAnchors();
  const i18n = createI18n('zh-CN');
  const jumped: string[] = [];
  const rawExcerpt = '> 确认 **[文档](https://example.com)** 里的 `reply` 图标';
  const createdAt = '2026-12-14T03:05:00.000Z';
  const tree = ReplyAnchorPreview({
    id: 'msg-42',
    anchor: { author: '你', excerpt: rawExcerpt, createdAt },
    className: 'bot-user-quote',
    i18n,
    onJump: (id) => { jumped.push(id); },
  }) as ReactElement<{ className: string; title: string; 'aria-label': string; onClick: () => void }>;

  assert.equal(tree.type, 'button');
  assert.equal(tree.props.className, 'bot-reply-bar bot-reply-source bot-user-quote');
  assert.equal(tree.props.title, tree.props['aria-label']);

  const expectedTime = new Date(createdAt).toLocaleTimeString(i18n.locale, { hour: '2-digit', minute: '2-digit' });
  assert.equal(tree.props['aria-label'], `查看原消息: 你 · ${expectedTime} · ${rawExcerpt}`);

  // No legacy two-row header/copy containers
  assert.equal(findElements(tree, (el) => el.props?.className === 'bot-reply-bar-header').length, 0);
  assert.equal(findElements(tree, (el) => el.props?.className === 'bot-reply-bar-copy').length, 0);

  const icons = findElements(tree, (el) => el.type === 'PeerIcon');
  assert.deepEqual(
    icons.map((icon) => ({ name: icon.props?.name, size: icon.props?.size, className: icon.props?.className })),
    [
      { name: 'reply', size: 13, className: 'bot-reply-bar-icon' },
      { name: 'arrowUpRight', size: 12, className: 'bot-reply-bar-arrow' },
    ],
  );

  assert.equal(collectText(findElements(tree, (el) => el.props?.className === 'bot-reply-bar-label')[0]), '你');
  assert.equal(
    collectText(findElements(tree, (el) => el.props?.className === 'bot-reply-bar-excerpt')[0]),
    '确认 文档 里的 reply 图标',
  );

  tree.props.onClick();
  assert.deepEqual(jumped, ['msg-42']);

  // Fallback when anchor is unloaded
  const unloaded = ReplyAnchorPreview({
    id: 'msg-missing',
    i18n: createI18n('en-US'),
    onJump: () => {},
  }) as ReactElement<{ 'aria-label': string }>;
  assert.equal(collectText(findElements(unloaded, (el) => el.props?.className === 'bot-reply-bar-label')[0]), 'Quote');
  assert.equal(unloaded.props['aria-label'], 'View original message: Quote · View original message');

  assert.equal(ReplyAnchors({ ids: [], anchors: new Map(), i18n, onJump: () => {} }), null);
});

test('bot-conversation.css defines 34px QuoteChip and 30px single-line ReplyAnchorPreview rules', () => {
  const css = readFileSync(new URL('../styles/bot-conversation.css', import.meta.url), 'utf8');
  const quoteChip = css.match(/^\.bot-quote-chip\s*\{([^}]*)\}/m);
  assert.ok(quoteChip, 'missing .bot-quote-chip rule');
  assert.match(quoteChip[1]!, /height:\s*34px;/);
  assert.match(quoteChip[1]!, /min-height:\s*34px;/);
  assert.match(quoteChip[1]!, /padding:\s*0 5px 0 11px;/);
  assert.match(quoteChip[1]!, /gap:\s*6px;/);
  assert.match(quoteChip[1]!, /border-radius:\s*var\(--ui-radius-inset\);/);

  const quoteChipBtn = css.match(/^\.bot-quote-chip button\s*\{([^}]*)\}/m);
  assert.ok(quoteChipBtn, 'missing .bot-quote-chip button rule');
  assert.match(quoteChipBtn[1]!, /width:\s*24px;/);
  assert.match(quoteChipBtn[1]!, /height:\s*24px;/);
  assert.match(quoteChipBtn[1]!, /border-radius:\s*calc\(var\(--ui-radius-control-compact\) - 2px\);/);

  const replyBar = css.match(/^\.bot-reply-bar\s*\{([^}]*)\}/m);
  assert.ok(replyBar, 'missing .bot-reply-bar rule');
  assert.match(replyBar[1]!, /display:\s*inline-flex;/);
  assert.match(replyBar[1]!, /height:\s*30px;/);
  assert.match(replyBar[1]!, /min-height:\s*30px;/);
  assert.match(replyBar[1]!, /width:\s*fit-content;/);
  assert.match(replyBar[1]!, /padding:\s*0 9px;/);
  assert.match(replyBar[1]!, /border-radius:\s*var\(--ui-radius-control-compact\);/);

  const anchorsGap = css.match(/^\.bot-reply-body > \.bot-reply-anchors\s*\{([^}]*)\}/m);
  assert.ok(anchorsGap, 'missing .bot-reply-body > .bot-reply-anchors rule');
  assert.match(anchorsGap[1]!, /margin-bottom:\s*var\(--space-2\);/);
});
