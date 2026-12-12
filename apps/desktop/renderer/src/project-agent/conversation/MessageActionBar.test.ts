import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { setImmediate as settleClipboard } from 'node:timers/promises';
import { runInNewContext } from 'node:vm';
import type { ReactElement } from 'react';
import * as jsxRuntime from 'react/jsx-runtime';
import { createI18n } from '@peer-agent/i18n';
import ts from 'typescript';
import { normalizeBotMessage } from '../state/botConversationState.ts';

type BarModule = typeof import('./MessageActionBar');
type Button = ReactElement<{
  onClick: (event?: unknown) => void;
  'aria-label': string;
  'aria-expanded'?: boolean;
  'aria-description'?: string;
  'data-copied'?: boolean;
  'data-tip'?: string;
  title?: string;
  'data-failed'?: boolean;
  children?: unknown;
}>;
type Bar = ReactElement<{
  'data-latest': boolean;
  'data-pinned': boolean;
  children: unknown;
}>;

const source = ts.transpileModule(readFileSync(new URL('./MessageActionBar.tsx', import.meta.url), 'utf8'), {
  compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
}).outputText;

const copySource = ts.transpileModule(readFileSync(new URL('../../ui/CopyButton.tsx', import.meta.url), 'utf8'), {
  compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
}).outputText;

function mountBar(writeText: (text: string) => Promise<void>) {
  let feedback: string | undefined;
  let cleanup: (() => void) | undefined;
  let nextRef = 0;
  const refs: { current: unknown }[] = [];
  const dependencies: Record<string, unknown> = {
    'react': {
      useState: () => [feedback, (value: string | undefined) => { feedback = value; }],
      useRef: (current: unknown) => {
        const index = nextRef++;
        return refs[index] ?? (refs[index] = { current });
      },
      useEffect: (effect: () => () => void) => { cleanup ??= effect(); },
    },
    'react/jsx-runtime': jsxRuntime,
    './icons': { PeerIcon: () => null },
    '../../ui/icons': { PeerIcon: () => null },
    '../styles/message-action-bar.css': {},
  };
  const globals = {
    require: (id: string) => dependencies[id],
    navigator: { clipboard: { writeText } },
    window: { getSelection: () => null },
    setTimeout,
    clearTimeout,
  };
  const copyExports = {};
  runInNewContext(copySource, { ...globals, exports: copyExports });
  dependencies['../../ui/CopyButton'] = copyExports;
  const exports = {} as BarModule;
  runInNewContext(source, { ...globals, exports });
  const render = (props: Partial<Parameters<BarModule['MessageActionBar']>[0]> = {}) => {
    nextRef = 0;
    return exports.MessageActionBar({
      i18n: createI18n('zh-CN'),
      content: '第一段\n\n**第二段**',
      ...props,
    }) as Bar | null;
  };
  return { render, summary: exports.replyDetailsSummary, unmount: () => cleanup?.() };
}

function buttons(bar: Bar | null): Button[] {
  function collect(node: unknown): Button[] {
    if (Array.isArray(node)) return node.flatMap(collect);
    if (!node || typeof node !== 'object' || !('props' in node)) return [];
    const element = node as Button;
    if (typeof element.type === 'function' && element.type.name === 'CopyButton') {
      return collect((element.type as (props: unknown) => unknown)(element.props));
    }
    return element.type === 'button' ? [element] : collect(element.props.children);
  }
  return collect(bar?.props.children);
}

test('copy exposes the localized Frost tooltip without a duplicate native title', () => {
  const bar = mountBar(async () => {});
  const copy = buttons(bar.render())[0]!.props;
  assert.equal(copy['data-tip'], '复制内容');
  assert.equal(copy.title, undefined);
  bar.unmount();
});

test('copy writes the full Markdown and reverts after exactly 1600ms', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const writes: string[] = [];
  const bar = mountBar(async text => { writes.push(text); });
  const copy = () => buttons(bar.render())[0]!.props;
  assert.equal(copy()['aria-label'], '复制内容');
  copy().onClick();
  await settleClipboard();
  assert.deepEqual(writes, ['第一段\n\n**第二段**']);
  assert.equal(copy()['aria-label'], '已复制');
  assert.equal(copy()['data-copied'], true);
  t.mock.timers.tick(1599);
  assert.equal(copy()['data-copied'], true);
  t.mock.timers.tick(1);
  assert.equal(copy()['aria-label'], '复制内容');
  assert.equal(bar.render()?.props['data-pinned'], false);
  bar.unmount();
});

test('clipboard rejection shows failed feedback and unmount discards a pending write result', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const failed = mountBar(async () => { throw new Error('clipboard unavailable'); });
  const copy = () => buttons(failed.render())[0]!.props;
  copy().onClick();
  await settleClipboard();
  assert.equal(copy()['data-copied'], false);
  assert.equal(copy()['data-failed'], true);
  t.mock.timers.tick(1600);
  assert.equal(copy()['data-failed'], false);
  failed.unmount();

  let resolveWrite!: () => void;
  const pending = mountBar(() => new Promise<void>(resolve => { resolveWrite = resolve; }));
  buttons(pending.render())[0]!.props.onClick();
  pending.unmount();
  resolveWrite();
  await settleClipboard();
  assert.equal(buttons(pending.render())[0]!.props['data-copied'], false);
});

test('quote fires once and focuses the composer without scrolling', () => {
  const bar = mountBar(async () => {});
  let quotes = 0;
  const focused: unknown[] = [];
  const actions = buttons(bar.render({ onQuote: () => { quotes += 1; } }));
  assert.equal(actions[1]!.props['aria-label'], '引用回复');
  actions[1]!.props.onClick({
    currentTarget: { closest: () => ({ querySelector: () => ({ focus: (options: unknown) => focused.push(options) }) }) },
  });
  assert.equal(quotes, 1);
  assert.equal((focused[0] as FocusOptions).preventScroll, true);
  assert.equal(buttons(bar.render()).length, 1);
  assert.equal(bar.render({ content: '  ' }), null);
  bar.unmount();
});

test('details use recorded model and time, expose expansion and pin historical entries', () => {
  const bar = mountBar(async () => {});
  function summary(raw: Record<string, unknown>) {
    const message = normalizeBotMessage({ id: 'reply', kind: 'agent_reply', ...raw });
    assert.ok(message);
    return bar.summary(message, 'en');
  }
  const full = summary({ modelLabel: 'Qwen4 Max', durationMs: 2400 });
  assert.equal(full, 'Qwen4 Max · 2.4s');
  assert.equal(summary({ meta: { modelId: 'Qwen4 Max' } }), 'Qwen4 Max');
  assert.equal(summary({ meta: { diagnosticTiming: { durationMs: 0 } } }), '0s');
  assert.equal(summary({
    createdAt: '2026-12-03T01:00:02.400Z',
    meta: { diagnosticTiming: { startedAt: '2026-12-03T01:00:00.000Z' } },
  }), '2.4s');
  assert.equal(summary({ durationMs: -100, createdAt: 'invalid' }), '');

  let expanded = false;
  const toggle = { currentTarget: { focus: () => {} } };
  const detailsBar = (text: string, latest = false) => bar.render({
    latest,
    details: { summary: text, expanded, onToggle: () => { expanded = !expanded; } },
  });
  const collapsed = detailsBar(full);
  assert.equal(collapsed?.props['data-latest'], false);
  assert.equal(collapsed?.props['data-pinned'], false);
  const trigger = buttons(collapsed)[1]!;
  assert.equal(trigger.props['aria-expanded'], false);
  assert.equal(trigger.props['aria-label'], '回复详情');
  assert.equal(trigger.props['aria-description'], full);
  trigger.props.onClick(toggle);
  const open = detailsBar(full);
  assert.equal(open?.props['data-pinned'], true);
  assert.equal(buttons(open)[1]!.props['aria-expanded'], true);
  buttons(open)[1]!.props.onClick(toggle);
  const fallback = detailsBar('', true);
  assert.equal(fallback?.props['data-latest'], true);
  assert.equal(fallback?.props['data-pinned'], false);
  assert.equal(buttons(fallback)[1]!.props['aria-expanded'], false);
  assert.equal((buttons(fallback)[1]!.props.children as ReactElement<{ children: string }>[])[1]!.props.children, '详情');
  bar.unmount();
});

test('empty text without details renders nothing, while compact details alone is only an info button', () => {
  const bar = mountBar(async () => {});
  assert.equal(bar.render({ content: '', onQuote: undefined, details: undefined }), null);
  const orphan = bar.render({
    content: '   ',
    details: { summary: '', compact: true, expanded: false, onToggle() {} },
  });
  const actions = buttons(orphan);
  assert.equal(actions.length, 1);
  assert.equal(actions[0]!.props['aria-label'], '回复详情');
  const kept = bar.render({
    content: '有正文',
    details: { summary: '', compact: true, expanded: false, onToggle() {} },
  });
  assert.equal(buttons(kept).some(button => button.props['aria-label'] === '回复详情'), true);
  assert.ok(buttons(kept).length > 1);
  bar.unmount();
});
