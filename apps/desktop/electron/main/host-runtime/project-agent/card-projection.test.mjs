import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { projectCards } from './card-projection.mjs';

test('legacy handoff cards expose only structured decisions for the recorded reason', () => {
  const cases = JSON.parse(readFileSync(new URL('../../../../../../packages/protocol/test-fixtures/handoff-reasons.json', import.meta.url)));
  for (const [stoppedReason, , label, action] of cases) {
    const [card] = projectCards('w', { handoffs: [{ sessionId: 's', status: 'completed', accepted: true,
      title: 'Legacy', worktreePath: 'task', questionId: 'handoff-version', conflict: true,
      deliveryBinding: { targetBranch: 'PeerAgent/settings', baseRef: 'origin/PeerAgent/train' },
      handoff: { status: 'stopped', stoppedReason, detail: 'unsafe stderr' } }] });
    assert.equal(card.actions[0].id, action);
    assert.equal(card.handoff.baseDiverged, true);
    assert.equal(card.handoff.targetBranch, 'PeerAgent/settings');
    assert.ok(card.content.includes(label), card.content);
    assert.doesNotMatch(JSON.stringify(card), /源头|unsafe stderr|submit-input|answerTo/);
    assert.ok(card.actions.every(item => item.channel === 'project-agent:act-handoff-card'));
  }
});
