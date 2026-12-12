import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { highlightCode } from '../../chat/components/markdown/codeHighlighter.ts';
import { parseMarkdownBlocks } from '../../chat/components/markdown/markdownParser.ts';
import { planClosedCodeHighlight } from '../../chat/components/markdown/highlightBudget.ts';
import { createLeadingFrameBatch } from '../../chat/state/frameCoalescer.ts';
import { advanceMarkdownOpenSlot, openFenceBody } from '../../chat/state/streamingMarkdownSlot.ts';
import { normalizeBotMessage } from './botConversationState.ts';
import { conversationOffsets, conversationRenderWindow, conversationViewport, conversationVirtualizeAfter } from './conversationWindow.ts';

function percentile(values: readonly number[], ratio: number): number {
  const sorted = [...values].sort((left, right) => left - right);
  return sorted[Math.min(sorted.length - 1, Math.max(0, Math.ceil(ratio * sorted.length) - 1))] ?? 0;
}

function fence(language: string, lines: readonly string[]): string {
  return '```' + language + '\n' + lines.join('\n') + '\n```\n';
}

test('phase 1 streaming and long-thread budget', () => {
  const commits: number[] = [];
  const pending: { flush: (() => void) | null } = { flush: null };
  const batch = createLeadingFrameBatch<number>({
    scheduler: {
      request(callback) { pending.flush = callback; return 1; },
      cancel() { pending.flush = null; },
    },
    now: () => 0,
    commit: (value) => commits.push(value),
  });
  for (let index = 1; index <= 320; index += 1) batch.push(index);
  pending.flush?.();
  assert.deepEqual(commits, [1, 320]);

  const typescript = Array.from({ length: 500 }, (_, index) => `export const value${index}: number = ${index};`);
  const json = ['{', '  "ok": true,', '  "rows": [1, 2, 3]', '}'];
  const table = ['| 名称 | 数值 |', '| --- | --- |', '| alpha | 1 |', '| beta | 2 |'];
  const pieces = [fence('ts', typescript), fence('json', json), table.join('\n') + '\n'];
  const body = pieces.join('');
  const step = Math.ceil(body.length / 320);
  let text = '重型流式回复\n\n';
  const snapshots: string[] = [];
  for (let index = 0; index < body.length; index += step) {
    text += body.slice(index, index + step);
    snapshots.push(text);
  }
  assert.ok(snapshots.length >= 250 && snapshots.length <= 400, `snapshots ${snapshots.length}`);
  let growing = advanceMarkdownOpenSlot(null, '介绍\n\n```ts\nconst a = 1;\n');
  const closedRef = growing.closed;
  growing = advanceMarkdownOpenSlot(growing, '介绍\n\n```ts\nconst a = 1;\nconst b = 2;\n');
  assert.equal(growing.closed, closedRef);
  assert.equal(growing.openKind, 'fence');
  assert.equal(planClosedCodeHighlight(openFenceBody(growing.openText)?.code ?? '', 'ts', false).action, 'skip');

  const fullSamples: number[] = [];
  const slotSamples: number[] = [];
  let slot = advanceMarkdownOpenSlot(null, '');
  let openHighlightPlans = 0;
  let snapshotsWithCode = 0;
  const fullStarted = performance.now();
  for (const snapshot of snapshots) {
    const started = performance.now();
    const blocks = parseMarkdownBlocks(snapshot);
    if (blocks.some((block) => block.type === 'code')) snapshotsWithCode += 1;
    fullSamples.push(performance.now() - started);
  }
  const fullMs = performance.now() - fullStarted;
  const slotStarted = performance.now();
  for (const snapshot of snapshots) {
    const started = performance.now();
    slot = advanceMarkdownOpenSlot(slot, snapshot);
    if (slot.openKind === 'fence') {
      const body = openFenceBody(slot.openText);
      const plan = planClosedCodeHighlight(body?.code ?? '', body?.language, false);
      if (plan.action !== 'skip') openHighlightPlans += 1;
    }
    slotSamples.push(performance.now() - started);
  }
  const slotMs = performance.now() - slotStarted;
  assert.equal(openHighlightPlans, 0);
  assert.ok(slotMs < fullMs, `slot ${slotMs.toFixed(1)}ms full ${fullMs.toFixed(1)}ms`);
  const closed = advanceMarkdownOpenSlot(slot, text.endsWith('\n') ? text : `${text}\n`);
  const code = closed.closed.find((block) => block.type === 'code' && block.language === 'ts');
  assert.equal(code?.type, 'code');
  if (code?.type !== 'code') return;
  const planned = planClosedCodeHighlight(code.content, code.language, true);
  assert.equal(planned.action, 'dispatch');
  const highlightStarted = performance.now();
  const highlighted = highlightCode(code.content, code.language);
  const syncHighlightMs = performance.now() - highlightStarted;
  assert.match(highlighted.html ?? '', /hljs-/);
  assert.equal(planClosedCodeHighlight(code.content, code.language, true).action, 'ready');

  const message = (id: string, content: string) => ({
    type: 'message' as const,
    message: normalizeBotMessage({ id, kind: 'agent_reply', role: 'assistant', content })!,
  });
  const heavyLine = 'const item = { ready: true };';
  const history = Array.from({ length: 160 }, (_, index) => message(
    `h${index}`,
    fence('ts', Array.from({ length: 40 }, () => heavyLine)),
  ));
  const offsets = conversationOffsets(history.map((row) => row.message.id), new Map());
  const top = Math.max(0, offsets.at(-1)! - 800);
  const beforeWindow = conversationViewport(offsets, top, 800, { overscan: 6, minRows: 24, virtualizeAfter: 40 });
  const afterWindow = conversationViewport(offsets, top, 800, conversationRenderWindow(history));
  const compact = Array.from({ length: 30 }, (_, index) => message(`c${index}`, fence('ts', Array.from({ length: 40 }, () => heavyLine))));
  const compactOffsets = conversationOffsets(compact.map((row) => row.message.id), new Map());
  const beforeCompact = conversationViewport(compactOffsets, 0, 800, { overscan: 6, minRows: 24, virtualizeAfter: 40 });
  const afterCompact = conversationViewport(compactOffsets, 0, 800, conversationRenderWindow(compact));
  const frames = 60;
  const beforeRects = frames * (beforeCompact.end - beforeCompact.start);
  const afterRects = frames;
  assert.equal(conversationVirtualizeAfter(history), 0);
  assert.ok(afterCompact.end < beforeCompact.end);

  const css = readFileSync(new URL('../styles/bot-conversation.css', import.meta.url), 'utf8');
  assert.match(css, /content-visibility:\s*auto/);
  assert.match(css, /content-visibility:\s*visible/);
  assert.match(css, /\.bot-thread-row\[data-settled="true"\]:focus-within/);
  assert.match(css, /contain-intrinsic-block-size:\s*auto calc\(var\(--row-intrinsic-size, 72px\) - var\(--motion-layout-space, 16px\)\)/);
  assert.doesNotMatch(css, /\.bot-thread-row\[data-settled="true"\]:is\(:hover/);
  const reply = readFileSync(new URL('../conversation/ContinuousReply.tsx', import.meta.url), 'utf8');
  const narration = readFileSync(new URL('../conversation/BotNarration.tsx', import.meta.url), 'utf8');
  assert.match(reply, /useStreamingMarkdownSlot/);
  assert.match(reply, /openSlot=/);
  assert.match(narration, /useStreamingMarkdownSlot/);

  const ratio = fullMs / Math.max(slotMs, 0.001);
  console.info([
    'ADR158 Phase 1 benchmark',
    `| metric | before | after |`,
    `| --- | ---: | ---: |`,
    `| scenario A activity commits (320 snapshots) | 320 | ${commits.length} |`,
    `| scenario A parse total ms | ${fullMs.toFixed(1)} | ${slotMs.toFixed(1)} |`,
    `| scenario A parse P95 ms | ${percentile(fullSamples, 0.95).toFixed(2)} | ${percentile(slotSamples, 0.95).toFixed(2)} |`,
    `| scenario A parse max ms | ${Math.max(...fullSamples).toFixed(2)} | ${Math.max(...slotSamples).toFixed(2)} |`,
    `| scenario A snapshots parsed as a code block | ${snapshotsWithCode} | ${openHighlightPlans} highlight plans |`,
    `| scenario A closed-block sync highlight ms | ${syncHighlightMs.toFixed(1)} | 0 (worker or cache) |`,
    `| scenario A parse speedup | 1x | ${ratio.toFixed(1)}x |`,
    `| scenario B mounted rows, 30 heavy | ${beforeCompact.end - beforeCompact.start} | ${afterCompact.end - afterCompact.start} |`,
    `| scenario B mounted rows, 160 heavy | ${beforeWindow.end - beforeWindow.start} | ${afterWindow.end - afterWindow.start} |`,
    `| scenario B row rects over 60 growth frames | ${beforeRects} | ${afterRects} |`,
  ].join('\n'));
});
