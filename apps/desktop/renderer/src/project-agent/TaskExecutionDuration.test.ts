import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';
import { registerHooks } from 'node:module';
import test from 'node:test';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import ts from 'typescript';
import { createI18n } from '@peer-agent/i18n';

const sourceRoot = new URL('./', import.meta.url).href;
// Node's test runner strips .ts types but does not transform JSX. Keep the
// timer and sidebar components real.
const hooks = registerHooks({
  resolve(specifier, context, nextResolve) {
    if (context.parentURL?.startsWith(sourceRoot) && specifier.startsWith('.')) {
      for (const extension of ['.ts', '.tsx']) {
        const url = new URL(specifier + extension, context.parentURL);
        if (existsSync(url)) return { shortCircuit: true, url: url.href };
      }
    }
    return nextResolve(specifier, context);
  },
  load(url, context, nextLoad) {
    if (url.startsWith(sourceRoot) && url.endsWith('.tsx')) {
      const input = readFileSync(new URL(url), 'utf8');
      return { format: 'module', shortCircuit: true, source: ts.transpileModule(input, {
        fileName: url, compilerOptions: { module: ts.ModuleKind.ESNext, jsx: ts.JsxEmit.ReactJSX, target: ts.ScriptTarget.ES2022 },
      }).outputText };
    }
    return nextLoad(url, context);
  },
});
const { TaskExecutionDuration } = await import('./TaskExecutionDuration.tsx');
const { BotSidebarTasks } = await import('./BotSidebarTasks.tsx');
hooks.deregister();

const i18n = createI18n('zh-CN');
const start = '2026-11-26T00:02:00Z';
const spawnedAt = '2026-11-26T00:00:00Z';
const title = '很长的子任务标题'.repeat(18);
const noop = () => {};
function renderHeader(status: string, startedAt?: string, endedAt?: string) {
  return renderToStaticMarkup(createElement(TaskExecutionDuration, {
    surface: 'header', timing: { status, spawnedAt, startedAt, endedAt }, i18n,
  }));
}

test('header duration displays live or settled time with a localized start timestamp', (t) => {
  t.mock.method(Date, 'now', () => Date.parse('2026-11-26T01:07:12Z'));
  const running = renderHeader('running', start);
  assert.match(running, /<span class="bot-task-duration" title="发起：[\s\S]+实际开跑：[\s\S]+">1:05:12<\/span>/);
  assert.match(renderHeader('accepted', start, '2026-11-26T01:07:12Z'), /bot-task-duration[^>]*>1 小时 05 分<\/span>/);
  assert.equal(renderHeader('queued', start), '');
  assert.equal(renderHeader('running'), '');
});

test('sidebar duration follows the long title and renders for running rows with a known start only', (t) => {
  t.mock.method(Date, 'now', () => Date.parse('2026-11-26T01:07:12Z'));
  const row = (status: string, id: string, startedAt?: string, endedAt?: string) => ({
    sessionId: id, title, status, updatedAt: '', startedAt, endedAt,
  });
  const html = renderToStaticMarkup(createElement(BotSidebarTasks, {
    workspaceId: 'ws', botName: 'Peer', tasks: [row('running', 'live', start), row('queued', 'queued', start),
      row('accepted', 'accepted', start, '2026-11-26T00:02:42Z'), row('running', 'legacy')],
    total: 4, activeSessionId: null, expandedMore: false, i18n, onOpenTask: noop, onToggleMore: noop,
  }));
  const rows = Array.from(html.matchAll(/<button[^>]*data-session-id="([^"]+)"[^>]*>(.*?)<\/button>/gs));
  assert.deepEqual(rows.map((match) => match[1]), ['live', 'queued', 'accepted', 'legacy']);
  assert.match(rows[0][2], /bot-sidebar-task-title[^>]*>[^<]+<\/span><span class="bot-sidebar-task-duration">1h 05m<\/span>$/);
  for (const [, , content] of rows.slice(1)) assert.doesNotMatch(content, /bot-sidebar-task-duration/);
});

test('style and refresh contracts keep labels visible and timers local', () => {
  const source = (path: string) => readFileSync(new URL(path, sourceRoot), 'utf8');
  const css = source('styles/bot-list.css');
  for (const [durationSelector, titleSelector] of [['bot-task-duration', 'bot-crumb-current'], ['bot-sidebar-task-duration', 'bot-sidebar-task-title']]) {
    const duration = css.match(new RegExp(`\\.${durationSelector} \\{([^}]+)\\}`))?.[1] ?? '';
    assert.match(duration, /font-variant-numeric:\s*tabular-nums/);
    assert.match(duration, /flex-shrink:\s*0/);
    assert.match(duration, /white-space:\s*nowrap/);
    assert.match(css, new RegExp(`\\.${titleSelector} \\{[^}]*text-overflow:\\s*ellipsis`));
  }
  const sidebarCss = source('styles/bot-list.css');
  const sidebarColumns = sidebarCss.match(/\.bot-sidebar-task \{[^}]*grid-template-columns:\s*([^;]+);/)?.[1];
  const timedColumns = sidebarCss.match(/\.bot-sidebar-task:has\(> \.bot-sidebar-task-duration\) \{[^}]*grid-template-columns:\s*([^;]+);/)?.[1];
  assert.ok(sidebarColumns);
  assert.equal(timedColumns, `${sidebarColumns} max-content`);
  const timer = source('TaskExecutionDuration.tsx');
  assert.match(timer, /function LiveExecutionDuration[\s\S]*?\? 1000 : 15000/);
  assert.match(timer, /clearInterval\(timer\)/);
  assert.match(timer, /isExecutionTicking\(timing\)\s*\? <LiveExecutionDuration/);
});
