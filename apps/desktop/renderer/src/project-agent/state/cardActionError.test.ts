import assert from 'node:assert/strict';
import test from 'node:test';
import { cardActionErrorKey } from './cardActionError.ts';

test('stale task actions explain state changes without exposing backend codes', () => {
  for (const code of ['session_not_completed', 'stale_completion_review', 'not_confirmable']) assert.equal(cardActionErrorKey(code), 'projectAgent.chat.resultChanged');
  assert.equal(cardActionErrorKey('raw-provider-json'), 'projectAgent.chat.actionFailed');
});

test('recovery refusal explains the required next step without raw error codes', () => {
  assert.equal(cardActionErrorKey('HOST_OFFLINE'), 'projectAgent.host.notOwnerAction');
  assert.equal(cardActionErrorKey('TURN_FAILED'), 'projectAgent.chat.recoveryAttemptFailed');
  assert.equal(cardActionErrorKey('RECOVERY_FAILED'), 'projectAgent.chat.recoveryAttemptFailed');
  assert.equal(cardActionErrorKey('EXECUTION_OUTCOME_UNKNOWN'), 'projectAgent.chat.recoveryUnknownOutcome');
  assert.equal(cardActionErrorKey('STALE_TURN'), 'projectAgent.chat.recoveryStale');
  assert.equal(cardActionErrorKey('NO_CONTINUATION_CHECKPOINT'), 'projectAgent.chat.recoveryMissingCheckpoint');
  assert.equal(cardActionErrorKey('RECOVERY_CHECKPOINT_UNAVAILABLE'), 'projectAgent.chat.recoveryMissingCheckpoint');
  assert.equal(cardActionErrorKey('WORK_BUDGET_LIMITED'), 'projectAgent.chat.budgetExhausted');
});

test('approval, revision, retry, and browser upload action conflicts map to specific localized keys', () => {
  assert.equal(cardActionErrorKey('REVISION_CONFLICT'), 'projectAgent.chat.cardActionRevisionConflict');
  assert.equal(cardActionErrorKey('APPROVAL_STALE_REVISION'), 'projectAgent.chat.cardActionApprovalStale');
  assert.equal(cardActionErrorKey('APPROVAL_NOT_LIVE'), 'projectAgent.chat.cardActionApprovalNotLive');
  assert.equal(cardActionErrorKey('PERSISTENT_RULE_NOT_ALLOWED'), 'projectAgent.chat.cardActionPersistentRuleNotAllowed');
  assert.equal(cardActionErrorKey('RETRY_IN_FLIGHT'), 'projectAgent.chat.cardActionRetryInFlight');
  assert.equal(cardActionErrorKey('BROWSER_UPLOAD_SELECTION_REQUIRED'), 'projectAgent.chat.cardActionBrowserUploadRequired');
});
