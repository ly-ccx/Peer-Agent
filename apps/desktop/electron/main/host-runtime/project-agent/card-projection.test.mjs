import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { projectCards } from './card-projection.mjs';
import { projectBotAttention } from './attention.mjs';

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

test('matter-owned confirmations and completion reviews are excluded from legacy cards and attention', () => {
  const cards = projectCards('w', {
    confirmations: [
      { sessionId: 's-matter-top', summary: 'Matter top', matterId: 'm-1' },
      { sessionId: 's-matter-origin', summary: 'Matter origin', delegationOrigin: { matterId: 'm-2' } },
      { sessionId: 's-plain', summary: 'Plain result' },
    ],
    completionReviews: [
      { sessionId: 's-matter-rev', reviewToken: 'tok-m', report: 'Done', criteria: [{ id: 'c1' }], delegationOrigin: { matterId: 'm-3' } },
      { sessionId: 's-plain-rev', reviewToken: 'tok-p', report: 'Done', criteria: [{ id: 'c2' }] },
    ],
  });
  assert.deepEqual(cards.map(c => c.cardId), [
    'card:completion_review:s-plain-rev:tok-p',
    'card:confirm_result:s-plain',
  ]);

  const attention = projectBotAttention({
    profile: { workspaceId: 'w', displayName: 'Bot', acceptancePolicy: 'confirm' },
    sessions: [
      { sessionId: 's-matter-ready', title: 'Matter Ready', status: 'result_ready', matterId: 'm-1' },
      { sessionId: 's-matter-dod', title: 'Matter DoD', status: 'waiting_user', delegationOrigin: { matterId: 'm-2' }, completionReviewRequired: true },
      { sessionId: 's-plain-ready', title: 'Plain Ready', status: 'result_ready', resultConfirmationRequired: true },
      { sessionId: 's-plain-dod', title: 'Plain DoD', status: 'waiting_user', completionReviewRequired: true },
    ],
    confirmations: [
      { sessionId: 's-matter-ready', summary: 'Matter Ready', matterId: 'm-1' },
    ],
  });
  assert.deepEqual(attention.map(item => item.id), [
    'card:confirm_result:s-plain-ready',
    'completion:s-plain-dod',
  ]);
});
