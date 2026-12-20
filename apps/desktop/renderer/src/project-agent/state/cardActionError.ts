import type { TranslationKey } from '@peer-agent/i18n';

export function cardActionErrorKey(code?: string): TranslationKey {
  if (code === 'HOST_OFFLINE') return 'projectAgent.host.notOwnerAction';
  if (code === 'INPUT_OUTCOME_UNKNOWN' || code === 'INPUT_PENDING_ANSWER') return 'projectAgent.chat.inputUnconfirmed';
  if (code === 'HANDOFF_FAILED') return 'projectAgent.chat.inputDeliveryIssue';
  if (code?.startsWith('DRAFT_')) return 'projectAgent.chat.draftSaveFailed';
  if (code === 'QUESTION_CLOSED') return 'projectAgent.attention.closed';
  if (code === 'TURN_FAILED' || code === 'RECOVERY_FAILED') return 'projectAgent.chat.recoveryAttemptFailed';
  if (['session_not_completed', 'stale_completion_review', 'not_confirmable', 'NOT_CONFIRMABLE'].includes(code || '')) return 'projectAgent.chat.resultChanged';
  if (code === 'EXECUTION_OUTCOME_UNKNOWN' || code === 'CHECKPOINT_PERSISTENCE_FAILED') return 'projectAgent.chat.recoveryUnknownOutcome';
  if (code === 'STALE_TURN' || code === 'WORK_NOT_RECOVERABLE' || code === 'RECOVERY_RESERVATION_CHANGED') return 'projectAgent.chat.recoveryStale';
  if (code === 'NO_CONTINUATION_CHECKPOINT' || code === 'RECOVERY_CHECKPOINT_UNAVAILABLE' || code === 'PROVIDER_CHECKPOINT_MISMATCH') return 'projectAgent.chat.recoveryMissingCheckpoint';
  if (code === 'WORK_BUDGET_LIMITED' || code === 'WORK_BUDGET_EXHAUSTED') return 'projectAgent.chat.budgetExhausted';
  if (code === 'REVISION_CONFLICT') return 'projectAgent.chat.cardActionRevisionConflict';
  if (code === 'APPROVAL_STALE_REVISION') return 'projectAgent.chat.cardActionApprovalStale';
  if (code === 'APPROVAL_NOT_LIVE') return 'projectAgent.chat.cardActionApprovalNotLive';
  if (code === 'PERSISTENT_RULE_NOT_ALLOWED') return 'projectAgent.chat.cardActionPersistentRuleNotAllowed';
  if (code === 'RETRY_IN_FLIGHT') return 'projectAgent.chat.cardActionRetryInFlight';
  if (code === 'BROWSER_UPLOAD_SELECTION_REQUIRED') return 'projectAgent.chat.cardActionBrowserUploadRequired';
  return 'projectAgent.chat.actionFailed';
}
