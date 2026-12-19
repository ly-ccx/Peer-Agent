import assert from 'node:assert/strict';
import test from 'node:test';
import type { MatterRun } from '@peer-agent/protocol';
import { deriveMatterDisplayState, isActiveMatterStatus, isActiveReviewPhase, latestMatterRunFailure, matterPresentation, type MatterDisplayInput } from './matterDisplayState.ts';

const matter = (extra: Partial<MatterDisplayInput> = {}): MatterDisplayInput => ({
  status: 'pending', needsYou: false, ...extra,
});

test('one display state covers the honest matrix', () => {
  assert.equal(deriveMatterDisplayState(matter({ needsYou: true, status: 'in_progress' })), 'attention');
  assert.equal(deriveMatterDisplayState(matter({
    pendingDecision: true,
  })), 'attention');
  assert.equal(deriveMatterDisplayState(matter({
    needsYouDecision: { requestId: 'ask-1', settledAt: null },
  })), 'attention');
  assert.equal(deriveMatterDisplayState(matter({
    needsYouDecision: { requestId: 'ask-1', answerReceiptId: 'receipt-1' },
  })), 'idle');
  assert.equal(deriveMatterDisplayState(matter({ status: 'in_progress' })), 'running');
  assert.equal(deriveMatterDisplayState(matter({
    status: 'pending', runCount: 1, latestRunHostStatus: 'result_ready',
  })), 'review');
  assert.equal(deriveMatterDisplayState(matter({
    status: 'pending', runs: [{ hostStatus: 'result_ready' }, { hostStatus: 'failed' }],
  })), 'review');
  assert.equal(deriveMatterDisplayState(matter({
    status: 'pending', runCount: 2, latestRunHostStatus: 'failed',
  })), 'blocked');
  assert.equal(deriveMatterDisplayState(matter({
    status: 'pending', runs: [{ hostStatus: 'verification_failed' }],
  })), 'verification_failed');
  assert.equal(deriveMatterDisplayState(matter({
    status: 'pending', runs: [{ state: 'blocked' }, { hostStatus: 'failed' }],
  })), 'blocked');
  assert.equal(deriveMatterDisplayState(matter({ status: 'waiting' })), 'waiting');
  assert.equal(deriveMatterDisplayState(matter({ status: 'pending' })), 'idle');
  assert.equal(deriveMatterDisplayState(matter({ status: 'pending', runCount: 0 })), 'idle');
  assert.equal(deriveMatterDisplayState(matter({ status: 'delivered', needsYou: true })), 'delivered');
  assert.equal(deriveMatterDisplayState(matter({ status: 'cancelled', runCount: 3, latestRunHostStatus: 'result_ready' })), 'cancelled');
  assert.equal(deriveMatterDisplayState(matter({
    status: 'pending', runCount: 1, latestRunHostStatus: 'running',
  })), 'running');
});

test('authoritative lifecycle and waiting role stay aligned across list, card and dossier', () => {
  const states = ['queued', 'working', 'waiting_input', 'in_review', 'done', 'cancelled'] as const;
  const displays = { queued: 'idle', working: 'running', waiting_input: 'waiting', in_review: 'review', done: 'delivered', cancelled: 'cancelled' };
  for (const lifecycleState of states) {
    const presented = matterPresentation(matter({ lifecycleState, status: 'pending', needsYou: true }));
    assert.equal(presented.lifecycle, lifecycleState);
    assert.equal(presented.display, displays[lifecycleState]);
    assert.equal(presented.labelKey, `projectAgent.workPanel.lifecycle.${lifecycleState}`);
    assert.equal(deriveMatterDisplayState(matter({ lifecycleState })), displays[lifecycleState]);
  }
  const owner = matterPresentation(matter({ lifecycleState: 'waiting_input', waitingOn: 'owner', status: 'in_progress' }));
  assert.equal(owner.display, 'attention');
  assert.equal(owner.labelKey, 'projectAgent.workPanel.matter.attention');
  assert.equal(owner.hintKey, undefined);
  const parent = matterPresentation(matter({ lifecycleState: 'waiting_input', waitingOn: 'parent_bot' }));
  assert.equal(parent.display, 'waiting');
  assert.equal(parent.hintKey, 'projectAgent.workPanel.lifecycle.wait.parent_bot');
  const external = matterPresentation(matter({ lifecycleState: 'waiting_input', waitingOn: 'external' }));
  assert.equal(external.hintKey, 'projectAgent.workPanel.lifecycle.wait.external');
  const dossierWait = matterPresentation(matter({ lifecycleState: 'working', waitingOn: { reason: 'older dossier' } }));
  assert.equal(dossierWait.display, 'running');
  assert.equal(dossierWait.hintKey, undefined);
  assert.equal(matterPresentation(matter({ status: 'pending' })).labelKey, 'projectAgent.workPanel.matter.idle');
});

test('a failed run stays blocked when lifecycle still says working and verification_failed is never masked by in_review', () => {
  for (const latestRunHostStatus of ['failed', 'blocked']) {
    const failed = matter({ status: 'in_progress', lifecycleState: 'working', runCount: 1, latestRunHostStatus });
    assert.equal(deriveMatterDisplayState(failed), 'blocked');
    const presented = matterPresentation(failed);
    assert.equal(presented.display, 'blocked');
    assert.equal(presented.labelKey, 'projectAgent.workPanel.matter.blocked');
    assert.equal(presented.hintKey, undefined);
  }
  for (const lifecycleState of ['in_review', 'working', 'waiting_input'] as const) {
    const vf = matter({ status: 'pending', lifecycleState, runCount: 1, latestRunHostStatus: 'verification_failed' });
    assert.equal(deriveMatterDisplayState(vf), 'verification_failed');
    const presented = matterPresentation(vf);
    assert.equal(presented.display, 'verification_failed');
    assert.equal(presented.labelKey, 'projectAgent.workPanel.matter.verificationFailed');
    assert.equal(presented.hintKey, undefined);
  }
  const sessionFallback = matterPresentation(matter({
    status: 'pending', lifecycleState: 'in_review', runCount: 1, latestRunHostStatus: 'result_ready',
    workSessions: [{ status: 'result_ready', followUp: { reason: 'verification_failed' } }],
  }));
  assert.equal(sessionFallback.display, 'verification_failed');
  assert.equal(sessionFallback.labelKey, 'projectAgent.workPanel.matter.verificationFailed');
  assert.equal(deriveMatterDisplayState(matter({
    status: 'delivered', lifecycleState: 'done', runCount: 1, latestRunHostStatus: 'verification_failed',
  })), 'delivered');
  assert.equal(deriveMatterDisplayState(matter({
    status: 'cancelled', lifecycleState: 'cancelled', runCount: 1, latestRunHostStatus: 'verification_failed',
  })), 'cancelled');
  const normalReview = matterPresentation(matter({
    status: 'pending', lifecycleState: 'in_review', runCount: 1, latestRunHostStatus: 'result_ready',
  }));
  assert.equal(normalReview.display, 'review');
  assert.equal(normalReview.labelKey, 'projectAgent.workPanel.lifecycle.in_review');
  const stopped = matter({ status: 'pending', lifecycleState: 'waiting_input', runCount: 1, runs: [{ hostStatus: 'failed' }] });
  assert.equal(deriveMatterDisplayState(stopped), 'blocked');
  assert.equal(matterPresentation(stopped).labelKey, 'projectAgent.workPanel.matter.blocked');
  const asked = matter({
    status: 'in_progress', lifecycleState: 'waiting_input', waitingOn: 'parent_bot', runCount: 1, latestRunHostStatus: 'failed',
  });
  assert.equal(deriveMatterDisplayState(asked), 'waiting');
  assert.equal(matterPresentation(asked).hintKey, 'projectAgent.workPanel.lifecycle.wait.parent_bot');
});

test('a draft with no run is not started instead of queued', () => {
  const draft = matter({ status: 'pending', lifecycleState: 'queued', runCount: 0, latestRunHostStatus: null });
  assert.equal(deriveMatterDisplayState(draft), 'idle');
  const presented = matterPresentation(draft);
  assert.equal(presented.display, 'idle');
  assert.equal(presented.labelKey, 'projectAgent.workPanel.matter.idle');
  const owed = matterPresentation(matter({ status: 'pending', lifecycleState: 'queued', needsYou: true, runCount: 0 }));
  assert.equal(owed.display, 'idle');
  assert.equal(owed.labelKey, 'projectAgent.workPanel.lifecycle.queued');
  const ready = matterPresentation(matter({
    status: 'in_progress', lifecycleState: 'working', runCount: 1, latestRunHostStatus: 'result_ready',
  }));
  assert.equal(ready.display, 'review');
  assert.equal(ready.labelKey, 'projectAgent.workPanel.matter.review');
});

test('only the authoritative latest failure appears alongside a real wait', () => {
  const question = matter({ lifecycleState: 'waiting_input', waitingOn: 'parent_bot' });
  const failed: MatterRun = {
    sessionId: 'failed', followUpEpoch: 0, role: 'worker', state: 'settled', hostStatus: 'failed',
  };
  assert.equal(matterPresentation(question).display, 'waiting');
  assert.equal(latestMatterRunFailure(question, [failed]), failed);
  for (const state of ['running', 'queued'] as const) {
    assert.equal(latestMatterRunFailure(question, [{ ...failed, state, hostStatus: state }, failed]), undefined);
  }
  for (const status of ['delivered', 'cancelled'] as const) {
    assert.equal(latestMatterRunFailure({ ...question, status }, [failed]), undefined);
  }
});

test('a candidate waiting for owner confirmation never has a live review label', () => {
  const awaited = matterPresentation({
    status: 'pending', lifecycleState: 'in_review',
    candidateReview: { phase: 'awaiting_confirmation', verification: 'passed' },
  });
  assert.equal(awaited.labelKey, 'projectAgent.matterReview.awaitingConfirmation');
  assert.equal(awaited.reviewPhase, 'awaiting_confirmation');
  assert.equal(isActiveMatterStatus(awaited.display, awaited.reviewPhase), false);

  const live = matterPresentation({
    status: 'pending', lifecycleState: 'in_review',
    candidateReview: { phase: 'reviewing', verification: 'passed' },
  });
  assert.equal(live.labelKey, 'projectAgent.matterReview.reviewing');
  assert.equal(live.reviewPhase, 'reviewing');
  assert.equal(isActiveMatterStatus(live.display, live.reviewPhase), true);
});

test('matterPresentation exposes reviewPhase and isActiveMatterStatus separates active vs waiting vs failed phases', () => {
  for (const activePhase of ['reviewing', 'verifying', 'submitting'] as const) {
    assert.equal(isActiveReviewPhase(activePhase), true);
    const presented = matterPresentation({
      status: 'in_progress',
      lifecycleState: 'in_review',
      candidateReview: { phase: activePhase, startedAt: '2026-12-13T10:00:00.000Z' },
    });
    assert.equal(presented.reviewPhase, activePhase);
    assert.equal(isActiveMatterStatus(presented.display, presented.reviewPhase), true);
  }

  for (const staticPhase of ['awaiting_review', 'awaiting_confirmation', 'needs_owner_decision', 'review_failed', 'revision_requested'] as const) {
    assert.equal(isActiveReviewPhase(staticPhase), false);
    const presented = matterPresentation({
      status: 'pending',
      lifecycleState: 'in_review',
      candidateReview: { phase: staticPhase },
    });
    assert.equal(presented.reviewPhase, staticPhase);
    assert.equal(isActiveMatterStatus(presented.display, presented.reviewPhase), false);
  }

  assert.equal(isActiveMatterStatus('running', undefined), true);
  assert.equal(isActiveMatterStatus('waiting', undefined), false);
  assert.equal(isActiveMatterStatus('attention', undefined), false);
  assert.equal(isActiveMatterStatus('review', undefined), false);
  assert.equal(isActiveMatterStatus('idle', undefined), false);
  assert.equal(isActiveMatterStatus('delivered', 'reviewing'), false);
  assert.equal(isActiveMatterStatus('cancelled', 'reviewing'), false);
  assert.equal(isActiveMatterStatus('blocked', 'verifying'), false);
  assert.equal(isActiveMatterStatus('verification_failed', 'verifying'), false);

  // Terminal / verification_failed displays strip stale reviewPhase from presentation.
  const delivered = matterPresentation({
    status: 'delivered',
    lifecycleState: 'done',
    candidateReview: { phase: 'reviewing' },
  });
  assert.equal(delivered.reviewPhase, undefined);
  const failedVerify = matterPresentation({
    status: 'pending',
    lifecycleState: 'in_review',
    latestRunHostStatus: 'verification_failed',
    candidateReview: { phase: 'verifying' },
  });
  assert.equal(failedVerify.reviewPhase, undefined);
});

test('repository selection and cancelled history have distinct labels', () => {
  assert.equal(matterPresentation(matter({ lifecycleState: 'waiting_input', waitingOn: 'target_repository' })).labelKey,
    'projectAgent.workPanel.lifecycle.wait.target_repository');
  assert.equal(matterPresentation(matter({ lifecycleState: 'cancelled', latestRunHostStatus: 'cancelled' })).display, 'cancelled');
});
