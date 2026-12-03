import test from 'node:test';
import assert from 'node:assert/strict';
import { movePin, parsePins, visiblePins } from './pinOrder.ts';
test('mixed pins survive a restart, reordering, removal and archived identities', () => {
  const all = new Set(['bot:peer', 'group:g', 'bot:a', 'bot:b', 'bot:c']);
  let order = visiblePins([], all, 'bot:peer', true);
  assert.deepEqual(order, ['bot:peer']);
  for (const key of [...all].slice(1)) order = movePin(order, key, null);
  order = movePin(order, 'group:g', 'bot:peer');
  order = order.filter((key) => key !== 'bot:b');
  all.delete('bot:a');
  assert.deepEqual(visiblePins(parsePins(JSON.stringify(order)), all, 'bot:peer', true), [
    'group:g',
    'bot:peer',
    'bot:c',
  ]);
  assert.deepEqual(visiblePins(order, all, 'bot:peer', false), ['group:g', 'bot:c']);
});
