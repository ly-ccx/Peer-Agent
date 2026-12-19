import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import type { ReactElement, ReactNode } from 'react';
import * as jsxRuntime from 'react/jsx-runtime';
import ts from 'typescript';
import { createI18n, type I18nRuntime } from '@peer-agent/i18n';
import * as agentProcess from '../drawer/agentProcess.ts';
import * as botActivityState from '../state/botActivityState.ts';
import { normalizeBotMessage, type BotToolCall, type ConversationDisplayRow } from '../state/botConversationState.ts';
import * as continuousReplyTrace from '../state/continuousReplyTrace.ts';
import * as recoveryPresentation from '../state/recoveryPresentation.ts';
import * as replyActivityLabel from '../state/replyActivityLabel.ts';
import * as replyTraceState from '../state/replyTraceState.ts';

type ElementProps = {
  children?: ReactNode;
  className?: string;
  role?: string;
  'data-filter'?: string;
  'data-trace-key'?: string;
  'aria-pressed'?: boolean;
  onClick?: () => void;
};

type TraceElement = ReactElement<ElementProps> & { type?: unknown };

const compiled = ts.transpileModule(readFileSync(new URL('./BotProcess.tsx', import.meta.url), 'utf8'), {
  compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
}).outputText;

function mountBotProcess() {
  const hookStore = new Map<string, unknown[]>();
  let activePath = 'root';
  let cursor = 0;

  const hooks = {
    useState(initial: unknown) {
      const slots = hookStore.get(activePath) ?? [];
      if (!hookStore.has(activePath)) hookStore.set(activePath, slots);
      const index = cursor++;
      if (!(index in slots)) slots[index] = typeof initial === 'function' ? (initial as () => unknown)() : initial;
      const ownerPath = activePath;
      return [
        slots[index],
        (next: unknown) => {
          const target = hookStore.get(ownerPath);
          if (!target) return;
          target[index] = typeof next === 'function' ? (next as (prev: unknown) => unknown)(target[index]) : next;
        },
      ];
    },
    useMemo<T>(factory: () => T) {
      return factory();
    },
    useRef<T>(value: T) {
      return { current: value };
    },
    useEffect() {},
    useLayoutEffect() {},
  };

  const modules: Record<string, unknown> = {
    react: hooks,
    'react/jsx-runtime': jsxRuntime,
    '../../app/state/visibleClock': { subscribeVisibleClock: () => () => {} },
    '../../ui/CopyButton': { CopyButton: () => null },
    '../../app/components/Overlay': {
      Overlay: ({ children, panelClassName }: { children: (api: { requestClose: () => void }) => ReactNode; panelClassName?: string }) =>
        jsxRuntime.jsx('div', { className: panelClassName, children: children({ requestClose() {} }) }),
    },
    '../../ui/forms/ChoiceStrip': { ChoiceStrip: () => null },
    '../../ui/icons': { PeerIcon: () => null },
    '../drawer/agentProcess': agentProcess,
    '../state/botActivityState': botActivityState,
    '../state/recoveryPresentation': recoveryPresentation,
    '../state/replyActivityLabel': replyActivityLabel,
    '../state/continuousReplyTrace': continuousReplyTrace,
    '../state/replyTraceState': replyTraceState,
    '../styles/bot-process.css': {},
    '../styles/bot-reply-trace.css': {},
  };

  const exports = {} as {
    BotProcess: (props: {
      row: Exclude<ConversationDisplayRow, { type: 'separator' }>;
      botName: string;
      i18n: I18nRuntime;
      disclosure: { open: Readonly<Record<string, boolean>>; toggle: (key: string, open: boolean) => void };
    }) => ReactNode;
  };
  runInNewContext(compiled, {
    exports,
    require(id: string) {
      if (id in modules) return modules[id];
      throw new Error(`Unexpected import in BotProcess.test.ts: ${id}`);
    },
  });

  function expand(node: ReactNode, path: string): TraceElement[] {
    if (Array.isArray(node)) return node.flatMap((child, index) => expand(child, `${path}.${index}`));
    if (!node || typeof node !== 'object' || !('props' in node)) return [];
    const element = node as TraceElement;
    if (typeof element.type === 'function') {
      const previousPath = activePath;
      const previousCursor = cursor;
      activePath = `${path}:${element.type.name || 'fn'}`;
      cursor = 0;
      const rendered = (element.type as (props: ElementProps) => ReactNode)(element.props);
      activePath = previousPath;
      cursor = previousCursor;
      return expand(rendered, `${path}:${element.type.name || 'fn'}`);
    }
    return [element, ...expand(element.props.children, `${path}.c`)];
  }

  const i18n = createI18n('zh-CN');
  const disclosure = { open: {}, toggle() {} };
  const render = (row: Exclude<ConversationDisplayRow, { type: 'separator' }>) => {
    activePath = 'root';
    cursor = 0;
    const tree = exports.BotProcess({ row, botName: 'Peer', i18n, disclosure });
    return expand(tree, 'root');
  };

  return { render, i18n };
}

function textOf(node: ReactNode): string {
  if (typeof node === 'string' || typeof node === 'number') return String(node);
  if (Array.isArray(node)) return node.map(textOf).join('');
  if (node && typeof node === 'object' && 'props' in node) return textOf((node as TraceElement).props.children);
  return '';
}

function messageRow(input: {
  readonly id?: string;
  readonly toolCalls?: readonly BotToolCall[];
  readonly thoughts?: readonly string[];
  readonly withTiming?: boolean;
}): Exclude<ConversationDisplayRow, { type: 'separator' }> {
  const start = Date.parse('2026-12-11T00:00:00Z');
  const id = input.id ?? 'reply-1';
  const message = normalizeBotMessage({
    id,
    kind: 'agent_reply',
    role: 'assistant',
    content: '已完成。',
    turnId: `turn:${id}`,
    ...(input.withTiming ? { meta: { diagnosticTiming: { startedAt: new Date(start).toISOString(), durationMs: 1_200 } } } : {}),
  })!;
  const processTurn = normalizeBotMessage({
    id: `turn:${id}`,
    kind: 'agent_turn',
    role: 'assistant',
    turnId: `turn:${id}`,
    ...(input.withTiming ? { meta: { diagnosticTiming: { startedAt: new Date(start).toISOString(), durationMs: 1_200 } } } : {}),
    ...(input.thoughts?.length ? {
      traceModelSpans: input.thoughts.map((text, index) => ({
        startedAtMs: start + index * 100,
        endedAtMs: start + index * 100 + 80,
        durationMs: 80,
        text,
      })),
    } : {}),
  })!;
  return {
    type: 'message',
    message,
    processTurn,
    processRounds: input.toolCalls?.length ? [{ text: '', toolCalls: [...input.toolCalls] }] : [],
  };
}

test('BotProcess omits bot-trace-facts when only plain tool steps exist and preserves wide collapse', () => {
  const { render } = mountBotProcess();
  const row = messageRow({
    toolCalls: [
      { name: 'read_file', toolCallId: 'r1', input: { path: 'a.ts' }, result: { ok: true } },
      { name: 'edit_file', toolCallId: 'e1', input: { path: 'a.ts' }, result: { ok: true } },
      { name: 'write_file', toolCallId: 'w1', input: { path: 'b.ts' }, result: { ok: true } },
      { name: 'grep_search', toolCallId: 'g1', input: { query: 'trace' }, result: { ok: true } },
    ],
  });

  const nodes = render(row);
  assert.equal(nodes.some(node => node.props.className?.includes('bot-trace-facts')), false);
  assert.equal(nodes.some(node => node.props.className?.includes('bot-trace-toolbar')), true);
  assert.equal(nodes.some(node => node.props.className?.includes('bot-trace-overview-card')), true);

  // Expanding to wide without waterfall and without facts omits the overview card in the dialog.
  const expandButton = nodes.find(node => node.props.className === 'bot-trace-expand');
  assert.ok(expandButton?.props.onClick);
  expandButton.props.onClick();

  const expanded = render(row);
  const dialog = expanded.find(node => node.props.className === 'bot-trace-dialog');
  assert.ok(dialog);
  const dialogOverviewCards = expanded.filter(node => node.props.className?.includes('bot-trace-overview-card'));
  // Only the inline card remains; the wide dialog omits its own empty overview card.
  assert.equal(dialogOverviewCards.length, 1);
  assert.equal(expanded.some(node => node.props.className?.includes('bot-trace-facts')), false);
});

test('BotProcess renders bot-trace-facts with matching sub-filter buttons and falls back stale filter to all', () => {
  const { render, i18n } = mountBotProcess();
  const withFailureAndCommand = messageRow({
    id: 'reply-mixed',
    withTiming: true,
    thoughts: ['先核对日志'],
    toolCalls: [
      { name: 'read_file', toolCallId: 'r1', input: { path: 'a.ts' }, result: { ok: true } },
      { name: 'edit_file', toolCallId: 'e1', input: { path: 'a.ts' }, result: { ok: false, error: 'boom' } },
      { name: 'bash', toolCallId: 'b1', input: { command: 'git status' }, result: { ok: true } },
    ],
  });

  const initial = render(withFailureAndCommand);
  assert.equal(initial.some(node => node.props.className?.includes('bot-trace-facts')), true);
  const buttons = initial.filter(node => node.type === 'button' && node.props['data-filter']);
  assert.deepEqual(
    buttons.map(button => [button.props['data-filter'], button.props['aria-pressed'], textOf(button)]),
    [
      ['all', true, i18n.t('projectAgent.trace.all', { count: 4 })],
      ['failure', false, i18n.t('projectAgent.trace.failed', { count: 1 })],
      ['command', false, i18n.t('projectAgent.trace.commands', { count: 1 })],
      ['thought', false, i18n.t('projectAgent.trace.thoughts', { count: 1 })],
    ],
  );

  // Select the failure filter, then switch to steps with no failures and no sub-filters.
  const failureButton = buttons.find(button => button.props['data-filter'] === 'failure');
  assert.ok(failureButton?.props.onClick);
  failureButton.props.onClick();

  const filtered = render(withFailureAndCommand);
  assert.equal(filtered.find(node => node.props['data-filter'] === 'failure')?.props['aria-pressed'], true);
  assert.deepEqual(
    filtered.filter(node => node.props['data-trace-key']).map(node => node.props['data-trace-key']),
    ['tool:e1'],
  );

  // Update to plain tools only: filter bar disappears, effectiveFilter falls back to all,
  // steps remain visible, and read-only burst folding still engages via effectiveFilter === 'all'.
  const plainOnly = messageRow({
    id: 'reply-plain',
    toolCalls: [
      { name: 'read_file', toolCallId: 'r2a', input: { path: 'c.ts' }, result: { ok: true } },
      { name: 'grep_search', toolCallId: 'r2b', input: { query: 'trace' }, result: { ok: true } },
      { name: 'edit_file', toolCallId: 'e2', input: { path: 'c.ts' }, result: { ok: true } },
    ],
  });
  const afterPlain = render(plainOnly);
  assert.equal(afterPlain.some(node => node.props.className?.includes('bot-trace-facts')), false);
  assert.equal(afterPlain.some(node => node.props.className?.includes('bot-trace-burst')), true);
  assert.deepEqual(
    afterPlain.filter(node => node.props['data-trace-key']).map(node => node.props['data-trace-key']),
    ['tool:r2a', 'tool:r2b', 'tool:e2'],
  );

  // Update to steps with command only while failure is still stored: aria-pressed falls back to all.
  const commandOnly = messageRow({
    id: 'reply-cmd',
    toolCalls: [
      { name: 'read_file', toolCallId: 'r3', input: { path: 'd.ts' }, result: { ok: true } },
      { name: 'bash', toolCallId: 'b3', input: { command: 'pnpm test' }, result: { ok: true } },
    ],
  });
  const afterCommand = render(commandOnly);
  const commandButtons = afterCommand.filter(node => node.type === 'button' && node.props['data-filter']);
  assert.deepEqual(
    commandButtons.map(button => [button.props['data-filter'], button.props['aria-pressed']]),
    [['all', true], ['command', false]],
  );
  assert.deepEqual(
    afterCommand.filter(node => node.props['data-trace-key']).map(node => node.props['data-trace-key']),
    ['tool:r3', 'tool:b3'],
  );

  // Update to zero steps with timing so panel still renders: empty note uses noSteps, not filtered-empty copy.
  const emptySteps = messageRow({ id: 'reply-empty', withTiming: true, toolCalls: [] });
  const afterEmpty = render(emptySteps);
  assert.equal(afterEmpty.some(node => node.props.className?.includes('bot-trace-facts')), false);
  const note = afterEmpty.find(node => node.props.className === 'bot-trace-note');
  assert.equal(textOf(note), i18n.t('projectAgent.trace.noSteps'));
});
