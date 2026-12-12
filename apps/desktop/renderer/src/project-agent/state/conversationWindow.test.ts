import assert from 'node:assert/strict';
import test from 'node:test';
import { conversationRowKey, conversationOffsets, conversationRowAt, conversationViewport, conversationVirtualizeAfter, restoreConversationOffset, includeFocusedConversationRow, hasConversationScrollBelow, showConversationLatest } from './conversationWindow.ts';
import { normalizeBotMessage } from './botConversationState.ts';
import { resolveThreadFollowAfterScroll } from '../../chat/state/threadScrollPolicy.ts';

test('the latest control separates scroll range from reading intent', () => {
  const stoppedFollowing = resolveThreadFollowAfterScroll({
    currentlyFollowing: true, atBottom: true, userInitiated: true, direction: 'up',
  }).nextFollowing;
  assert.equal(stoppedFollowing, false);
  const short = hasConversationScrollBelow({ scrollHeight: 400, clientHeight: 400, scrollTop: -8 });
  assert.equal(short, false);
  assert.equal(showConversationLatest(false, stoppedFollowing, short), false);
  assert.equal(showConversationLatest(true, true, short), true);

  const scroller = { scrollHeight: 1800, clientHeight: 400 };
  const away = hasConversationScrollBelow({ ...scroller, scrollTop: 250 });
  assert.equal(showConversationLatest(false, stoppedFollowing, away), true);
  const bottom = hasConversationScrollBelow({ ...scroller, scrollTop: 1399.5 });
  assert.equal(showConversationLatest(false, stoppedFollowing, bottom), false);
  assert.equal(showConversationLatest(false, true, away), false);
});

test('the provisional input and durable receipt share one row identity', () => {
  const pending = normalizeBotMessage({ id: 'input-a', kind: 'user_input', inputId: 'a' })!;
  const receipt = { ...pending, id: 'host-record-a', pending: undefined };
  assert.equal(conversationRowKey({ type: 'message', message: pending }), conversationRowKey({ type: 'message', message: receipt }));
  assert.notEqual(conversationRowKey({ type: 'message', message: receipt }), conversationRowKey({ type: 'message', message: { ...receipt, inputId: 'b' } }));
});

test('dense histories below 200 rows mount only the viewport and bounded overscan', () => {
  for (const count of [50, 150, 199]) {
    const offsets = conversationOffsets(Array.from({ length: count }, (_, i) => String(i)), new Map());
    const view = conversationViewport(offsets, 3000, 800);
    assert.ok(view.end - view.start <= 30);
    assert.ok(view.end < count || view.start > 0);
  }
});

test('variable heights cover the actual viewport with bounded overscan', () => {
  const keys = Array.from({ length: 1000 }, (_, i) => String(i));
  const heights = new Map(keys.map((key, i) => [key, i % 7 === 0 ? 1200 : 44]));
  const offsets = conversationOffsets(keys, heights);
  for (const index of [0, 55, 499, 998]) {
    const top = offsets[index]! + 10;
    const view = conversationViewport(offsets, top, 900);
    assert.ok(view.start <= index);
    assert.ok(view.end > conversationRowAt(offsets, top + 900));
    assert.ok(view.end - view.start <= 100);
    assert.equal(view.before + offsets[view.end]! - offsets[view.start]! + view.after, offsets.at(-1));
  }
});

test('prepending across 200 rows retains the same message and viewport offset', () => {
  const old = Array.from({ length: 163 }, (_, i) => `old-${i}`);
  const prefix = Array.from({ length: 50 }, (_, i) => `new-${i}`);
  const heights = new Map([...old, ...prefix].map((key, i) => [key, i % 2 ? 87 : 51]));
  const anchor = { key: old[0]!, delta: 35 };
  const before = restoreConversationOffset(old, conversationOffsets(old, heights), anchor, 52)!;
  const keys = [...prefix, ...old], offsets = conversationOffsets(keys, heights);
  const after = restoreConversationOffset(keys, offsets, anchor, 52)!;
  assert.equal(after - before, prefix.reduce((n, key) => n + heights.get(key)!, 0));
  assert.ok(conversationViewport(offsets, after - 52, 660).end > 50);
  assert.equal(restoreConversationOffset(keys, offsets, { key: 'missing', delta: 0 }), null);
});

test('light threads stay mounted and heavy threads open the window', () => {
  const message = (id: string, content: string) => ({ type: 'message' as const, message: normalizeBotMessage({ id, kind: 'agent_reply', role: 'assistant', content })! });
  const light = Array.from({ length: 20 }, (_, index) => message(String(index), '短句'));
  assert.equal(conversationVirtualizeAfter(light), 24);
  assert.equal(conversationViewport(conversationOffsets(light.map(row => row.message.id), new Map()), 0, 800, { virtualizeAfter: conversationVirtualizeAfter(light) }).end, 20);
  const bulky = [message('bulk', 'x'.repeat(12_001))];
  assert.equal(conversationVirtualizeAfter(bulky), 0);
  const fence = (count: number) => `\`\`\`ts\n${Array.from({ length: count }, (_, index) => `const n${index} = ${index};`).join('\n')}\n\`\`\``;
  assert.equal(conversationVirtualizeAfter([message('one', fence(40)), message('two', fence(40))]), 0);
  const table = ['| a | b |', '| --- | --- |', ...Array.from({ length: 8 }, (_, index) => `| ${index} | ${index} |`)].join('\n');
  assert.equal(conversationVirtualizeAfter([message('t1', table), message('t2', table)]), 0);
  const thirty = Array.from({ length: 30 }, (_, index) => message(`l${index}`, '轻'));
  const offsets = conversationOffsets(thirty.map((_, index) => String(index)), new Map());
  const view = conversationViewport(offsets, 0, 400, { overscan: 5, minRows: 24, virtualizeAfter: conversationVirtualizeAfter(thirty) });
  assert.ok(view.end < 30);
});

test('newly measured heights before an anchor adjust position without changing its identity', () => {
  const keys = Array.from({ length: 300 }, (_, i) => String(i));
  const anchor = { key: '200', delta: 120 };
  const estimated = restoreConversationOffset(keys, conversationOffsets(keys, new Map()), anchor)!;
  const measured = restoreConversationOffset(keys, conversationOffsets(keys, new Map([['10', 800], ['150', 36]])), anchor)!;
  assert.equal(measured - estimated, 800 - 72 + 36 - 72);
});

test('a focused row just outside the window stays mounted, and a distant one does not pull the slice', () => {
  const keys = Array.from({ length: 400 }, (_, index) => String(index));
  const offsets = conversationOffsets(keys, new Map());
  const view = conversationViewport(offsets, offsets[200]!, 600);
  const near = includeFocusedConversationRow(view, keys, offsets, String(view.start - 2));
  assert.equal(near.start, view.start - 2);
  assert.equal(near.end, view.end);
  assert.equal(includeFocusedConversationRow(view, keys, offsets, String(view.start + 1)).start, view.start);
  const far = includeFocusedConversationRow(view, keys, offsets, '10');
  assert.equal(far.start, view.start);
  assert.equal(far.end, view.end);
});
