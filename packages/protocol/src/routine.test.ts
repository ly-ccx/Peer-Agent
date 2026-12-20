import assert from 'node:assert/strict';
import test from 'node:test';
import { readFileSync } from 'node:fs';
import type { RoutineTrigger } from './routine.ts';

test('interval wire accepts missing, legacy null and ISO anchors', () => {
  const fixtures = [
    { kind: 'interval_secs', seconds: 60 },
    { kind: 'interval_secs', seconds: 60, anchorAt: null },
    { kind: 'interval_secs', seconds: 60, anchorAt: '2026-12-03T00:00:00.000Z' },
  ] satisfies RoutineTrigger[];
  const wire = JSON.parse(readFileSync(new URL(
    '../../../crates/peer-protocol/tests/fixtures/routine-interval-anchors.json', import.meta.url
  ), 'utf8'));
  assert.deepEqual(fixtures, wire.map((row: { input: unknown }) => row.input));
  for (const [index, trigger] of fixtures.entries()) {
    const rustOutput: RoutineTrigger = wire[index].canonical;
    assert.deepEqual(rustOutput, trigger.anchorAt === null ? fixtures[0] : trigger);
  }
});
