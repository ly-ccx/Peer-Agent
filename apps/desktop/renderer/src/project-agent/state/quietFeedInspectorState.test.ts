import assert from 'node:assert/strict';
import test from 'node:test';
import { quietReducer, initialQuietState } from './quietFeedInspectorState.ts';
test('manual pin survives inspection and independent turn disclosure', () => {
  const toggle = { type: 'digest', id: 'digest:a' } as const;
  const pinned = quietReducer(initialQuietState, toggle);
  const expanded = quietReducer(pinned, { type: 'turn', id: 't' });
  const value = { target: { kind: 'event_wait', waitId: 'w' }, itemId: 'w', triggerRowId: 'r' } as const;
  const open = quietReducer(expanded, { type: 'inspect', value });
  assert.equal(open.activeQuietInspect, value);
  assert.deepEqual(quietReducer(open, { type: 'inspect', value: null }), expanded);
  assert.equal(open.expandedDigests.get(toggle.id), true);
  assert.equal(quietReducer(open, toggle).expandedDigests.get(toggle.id), false);
  assert.equal(pinned.expandedSilentTurns.size, 0);
  assert.deepEqual(quietReducer(expanded, { type: 'turn', id: 't' }), pinned);
  assert.equal(initialQuietState.expandedDigests.size, 0);
});
