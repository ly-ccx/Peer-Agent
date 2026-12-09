import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import * as jsxRuntime from 'react/jsx-runtime';
import { createI18n } from '@peer-agent/i18n';
import ts from 'typescript';
import { traceDuration, traceFooter } from '../state/replyTraceState.ts';

function loadReply() {
  const stub = (name: string) => (props: Record<string, unknown>) => ({ type: name, props });
  const transpile = (file: URL) => ts.transpileModule(readFileSync(file, 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
  }).outputText;
  const dependencies: Record<string, unknown> = {
    react: { useRef: (current: unknown) => ({ current }) },
    'react/jsx-runtime': jsxRuntime,
    '@peer-agent/protocol': { parseQuietReply: (value: string) => ({ leadingText: value, isPureQuiet: !value.trim() }) },
    '../../chat/state/historicalLocalRecord': { stripHistoricalLocalRecordForDisplay: (value: string) => value },
    '../state/botActivityState': { isActivityRunning: () => false },
    '../state/replyTraceState': { traceFooter, traceDuration },
    '../../ui/icons': { PeerIcon: stub('PeerIcon') },
    '../../ui/CopyButton': { CopyButton: stub('CopyButton') },
    '../styles/message-action-bar.css': {},
  };
  const load = (file: string, key: string) => {
    const exports: Record<string, unknown> = {};
    runInNewContext(transpile(new URL(file, import.meta.url)), {
      exports,
      require: (id: string) => dependencies[id] ?? new Proxy({}, {
        get: (_target, prop) => (typeof prop === 'string' ? stub(prop) : undefined),
      }),
    });
    dependencies[key] = exports;
    return exports;
  };
  load('./MessageActionBar.tsx', './MessageActionBar');
  const reply = load('./ContinuousReply.tsx', './ContinuousReply');
  return reply.ContinuousReply as (props: Record<string, unknown>) => unknown;
}

function classes(node: unknown, found: string[] = []): string[] {
  if (!node || typeof node !== 'object') return found;
  if (Array.isArray(node)) {
    node.forEach(child => classes(child, found));
    return found;
  }
  const element = node as { type?: unknown; props?: { className?: unknown; children?: unknown } };
  if (typeof element.type === 'function') return classes(element.type(element.props ?? {}), found);
  if (typeof element.props?.className === 'string') found.push(element.props.className);
  if (element.props && 'children' in element.props) classes(element.props.children, found);
  return found;
}

function failureReply(content: string, kind: string, trace: boolean) {
  const message = {
    id: 'fail-1', kind, role: 'assistant', content, createdAt: '2026-12-09T06:00:00.000Z', turnId: 'turn-1',
    replyTo: [], sources: [], cards: kind === 'system_card' ? [{
      cardId: 'card:agent_unavailable:turn-1', kind: 'agent_unavailable',
      content: '代理暂时不可用：model_timeout [failure_phase=MidStream, http_status=200, attempts_used=2]',
      actions: [{ id: 'retry', channel: 'project-agent:retry', payload: { turnId: 'turn-1' } }],
    }] : [],
    meta: trace ? { traceSummary: { steps: 63, failures: 3, totalDurationMs: 14 * 60_000 + 27_000 } } : {},
  };
  return {
    type: 'reply', id: 'reply-1', replyTo: [], aliases: [], messages: [message], paragraphs: [], message,
  };
}

const base = {
  workspaceId: 'ws', referenceIds: [], anchors: new Map(), highlighted: false, i18n: createI18n('zh-CN'),
  onJump() {}, onReload() {}, onOpenDetails() {}, workIndex: { byId: new Map(), byAnchor: new Map(), available: false },
  taskRows: [], onOpenWork() {},
};

test('a traced failure card does not render an orphan info icon beside the trace row', () => {
  const ContinuousReply = loadReply();
  const traced = classes(ContinuousReply({ ...base, reply: failureReply('', 'system_card', true) }));
  assert.equal(traced.filter(name => name.includes('bot-message-actions')).length, 0);
  assert.equal(traced.some(name => name.includes('bot-trace-inline')), true);
  const prose = classes(ContinuousReply({ ...base, reply: failureReply('已经写好的说明', 'agent_reply', true) }));
  assert.equal(prose.filter(name => name.includes('bot-message-actions')).length, 1);
  assert.equal(prose.some(name => name.includes('bot-trace-inline')), true);
  const bare = classes(ContinuousReply({ ...base, reply: failureReply('', 'agent_reply', false) }));
  assert.equal(bare.filter(name => name.includes('bot-message-actions')).length, 1);
  assert.equal(bare.some(name => name.includes('bot-trace-inline')), false);
});
