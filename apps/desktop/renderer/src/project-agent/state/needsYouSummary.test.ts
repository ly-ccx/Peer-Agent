import {test} from 'node:test';
import assert from 'node:assert/strict';
import type { NeedsYouActionProjection as Action } from '@peer-agent/protocol';
import {availableActions} from './needsYouSummary.ts';

test('only one highest priority enabled action leads, independent of arrival order', () => {
  const choices = ['candidate_review','retry_attempt','reconcile','decision_gate'].map((kind,i) =>
    ({kind, enabled:true, priority:3-i} as Action));
  for (const order of [choices,[...choices].reverse()]) {
    assert.equal(availableActions(order,false)[0]?.kind,'decision_gate');
    assert.deepEqual(availableActions(order,true),[choices[2]]);
    assert.deepEqual(availableActions(order.map(a => ({...a,enabled:false})),false),[]);
  }
  assert.deepEqual(availableActions(choices.slice(0,2),true),[]);
});
