import test from 'node:test';
import assert from 'node:assert/strict';
import type { MatterSummary, MatterCandidateReviewReceipt } from '@peer-agent/protocol';
import { currentReceipt, summarizeMatters } from './needsYouSummary.ts';

const candidate = { runId: 'run', briefRevision: 1, followUpEpoch: 0, resultRevision: 'r1' };
function row(id: number, fields: Partial<MatterSummary>): MatterSummary {
  return { matterId: String(id), number: id, title: '测试', status: 'in_progress', revision: 1, briefRevision: 1,
    cancelSettling: false, cancelReason: null, waitReason: null, needsYou: false, lastEffectiveChangeAt: '2026-12-01', ...fields };
}

test('actions deduplicate by revision, order by decision, confirmation and retry, and disappear after handling', () => {
  const decision = row(1, { pendingDecision: true, decisionQuestion: '需要继续吗？', candidateReview: { phase: 'awaiting_confirmation' } });
  const confirm = row(2, { candidateReview: { phase: 'awaiting_confirmation' } });
  const failed = row(3, { finalizationState: { kind: 'exhausted', canRetry: true } });
  const recent = row(4, { pendingDecision: true, updatedAt: '2026-12-02' });
  const rows = [failed, confirm, decision, recent, decision];
  const { actions } = summarizeMatters('ws', rows);
  assert.deepEqual(actions.map(a => a.matter.number), [4, 1, 2, 3]);
  assert.equal(actions[1]?.text, '#1 需要继续吗？');
  const handled = summarizeMatters('ws', [...rows, row(1, { revision: 2 }), row(2, { revision: 2, status: 'delivered' }),
    row(3, { revision: 2, finalizationState: { kind: 'queued', canRetry: false } }), row(4, { revision: 2, status: 'cancelled' })]);
  assert.equal(handled.actions.length, 0);
  assert.equal(handled.live[0]?.running, false);
});

test('a historical error follows only the matching candidate across retries', () => {
  const receipt: MatterCandidateReviewReceipt = { ...candidate, matterId: '1', number: 1, title: '测试', disposition: 'review_failed' };
  const live = row(1, { candidateReview: { phase: 'reviewing', candidate } });
  assert.equal(currentReceipt(receipt, live)?.[0], '主 Bot 验收中');
  assert.equal(currentReceipt({ ...receipt, followUpEpoch: 1 }, live), undefined);
  assert.equal(currentReceipt({ ...receipt, resultRevision: 'r2' }, live), undefined);
  assert.equal(currentReceipt(receipt, row(1, { candidateReview: { candidate, phase: 'review_failed' } })), undefined);
});

test('an open gate must match both workspace and matter, even when a receipt is present', () => {
  const openGate = { gateId: 'g', workspaceId: 'ws', matterId: '1', status: 'open', version: 1, expectedMatterVersion: 1,
    contextMd: '', createdAt: '', updatedAt: '', questions: [{ questionId: 'q', prompt: '如何处理？', options: [] }] } as const;
  const m = row(1, { openGate, candidateReview: { phase: 'awaiting_confirmation' } });
  assert.equal(summarizeMatters('ws', [m]).actions[0]?.text, '#1 如何处理？');
  assert.equal(summarizeMatters('other', [m]).actions[0]?.priority, 1);
  assert.equal(summarizeMatters('ws', [row(2, { openGate })]).actions.length, 0);
});
