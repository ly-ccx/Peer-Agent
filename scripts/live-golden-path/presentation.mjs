import assert from 'node:assert/strict';
import { createI18n } from '../../packages/i18n/src/index.ts';
import { classifyProjectAgentFailure } from '../../packages/protocol/src/project-agent-failure.ts';

const EXTERNAL_FAILURE_MESSAGE_KEYS = {
  codex_unauthorized: 'projectAgent.chat.runtimeAuthRequired',
  claude_unauthorized: 'projectAgent.chat.runtimeAuthRequired',
  runtime_acp_auth_required: 'projectAgent.chat.runtimeAuthRequired',
  codex_usage_limit: 'projectAgent.chat.runtimeUsageLimit',
  claude_usage_limit: 'projectAgent.chat.runtimeUsageLimit',
  codex_rate_limit: 'projectAgent.chat.runtimeRateLimited',
  claude_rate_limit: 'projectAgent.chat.runtimeRateLimited',
  runtime_turn_timeout: 'projectAgent.chat.runtimeTurnTimeout',
  runtime_protocol_timeout: 'projectAgent.chat.runtimeTurnTimeout',
  runtime_transport_unavailable: 'projectAgent.chat.runtimeTransportUnavailable',
  runtime_acp_transport_unavailable: 'projectAgent.chat.runtimeTransportUnavailable',
  runtime_disconnected: 'projectAgent.chat.runtimeTransportUnavailable',
  runtime_model_unavailable: 'projectAgent.chat.runtimeModelUnavailable',
  frozen_runtime_unavailable: 'projectAgent.chat.runtimeModelUnavailable',
  acp_permission_interrupted: 'projectAgent.chat.acpPermissionInterrupted',
  acp_empty_reply: 'projectAgent.chat.acpEmptyReply',
  acp_turn_incomplete: 'projectAgent.chat.acpTurnIncomplete',
  codex_turn_failed: 'projectAgent.chat.codexTurnFailed',
  claude_turn_failed: 'projectAgent.chat.claudeTurnFailed',
  runtime_acp_session_missing: 'projectAgent.chat.runtimeSessionMissing',
  runtime_authority_changed: 'projectAgent.chat.runtimeAuthorityChanged',
};

function accountAdmissionMessage(code) {
  switch (code) {
    case 'config_lock_busy': return 'projectAgent.delivery.configLockBusy';
    case 'account_db_busy': return 'projectAgent.delivery.accountDbBusy';
    case 'account_version_changed': return 'projectAgent.delivery.accountVersionChanged';
    case 'account_state_unavailable': return 'projectAgent.delivery.accountUnavailable';
    default: return undefined;
  }
}

function rejectionLabelKey(code) {
  if (code === 'QUESTION_CLOSED') return 'projectAgent.chat.inputRejectedQuestionClosed';
  if (code === 'CONVERSATION_RUNTIME_IMAGE_UNSUPPORTED') return 'projectAgent.chat.inputRejectedImageUnsupported';
  if (code === 'CONVERSATION_ATTACHMENT_MIME_UNSUPPORTED') return 'projectAgent.chat.inputRejectedAttachmentMimeUnsupported';
  if (code === 'CONVERSATION_ATTACHMENT_TOO_LARGE') return 'projectAgent.chat.inputRejectedAttachmentTooLarge';
  if (code === 'CONVERSATION_ATTACHMENT_UNSUPPORTED' || code === 'RUNTIME_ATTACHMENT_UNSUPPORTED') {
    return 'projectAgent.chat.inputRejectedAttachmentUnsupported';
  }
  if (code === 'RUNTIME_BINDING_REJECTED'
    || code === 'RUNTIME_ADMISSION_BLOCKED'
    || code === 'CONVERSATION_RUNTIME_UNAVAILABLE'
    || code === 'CONVERSATION_RUNTIME_REJECTED'
    || code === 'invalid_runtime_binding') {
    return 'projectAgent.chat.inputRejectedRuntimeUnavailable';
  }
  return 'projectAgent.chat.inputRejected';
}

function deliveryBlockerMessageKey(code, stage) {
  const account = accountAdmissionMessage(code);
  if (account) return account;
  switch (code) {
    case 'INPUT_EXECUTION_FAILED': return 'projectAgent.delivery.executionFailed';
    case 'INPUT_COMMIT_FAILED': return 'projectAgent.delivery.commitFailed';
    case 'CORRUPT_INPUT_QUEUE':
    case 'INPUT_QUEUE_LIMIT': return 'projectAgent.delivery.queueCorrupt';
    case 'STORE_LOCK_BUSY':
    case 'IO_ERROR': return 'projectAgent.delivery.storeBusy';
    case 'MODEL_UNAVAILABLE':
    case 'MODEL_PREPARATION_TIMEOUT':
    case 'runtime_model_unavailable':
    case 'frozen_runtime_unavailable': return 'projectAgent.delivery.model';
    case 'runtime_acp_transport_unavailable':
    case 'runtime_disconnected': return 'projectAgent.delivery.runtimeDisconnected';
    case 'codex_unauthorized':
    case 'claude_unauthorized':
    case 'runtime_acp_auth_required':
    case 'model_auth_rejected': return 'projectAgent.delivery.runtimeAuthRequired';
    case 'codex_usage_limit':
    case 'claude_usage_limit':
    case 'model_usage_limit': return 'projectAgent.delivery.runtimeUsageLimit';
    case 'codex_rate_limit':
    case 'claude_rate_limit':
    case 'gemini_rate_limited': return 'projectAgent.delivery.runtimeRateLimited';
    default:
      return stage === 'model' ? 'projectAgent.delivery.model' : 'projectAgent.delivery.blocked';
  }
}

function failureMessageKey(card) {
  const errorCode = card.meta?.errorCode;
  if (errorCode && Object.hasOwn(EXTERNAL_FAILURE_MESSAGE_KEYS, errorCode)) {
    return EXTERNAL_FAILURE_MESSAGE_KEYS[errorCode];
  }
  const failure = classifyProjectAgentFailure(card.content, undefined, card.meta);
  const byKind = {
    authentication: 'projectAgent.chat.recoveryAuthentication',
    configuration: 'projectAgent.chat.recoveryConfiguration',
    invalid_request: 'projectAgent.chat.recoveryInvalidRequest',
    permission: 'projectAgent.chat.recoveryPermission',
    budget_exhausted: 'projectAgent.chat.budgetExhausted',
    execution_outcome_unknown: 'projectAgent.chat.recoveryUnknownOutcome',
    cancelled: 'projectAgent.chat.stopped',
  };
  return byKind[failure.kind] ?? 'projectAgent.chat.unavailable';
}

export async function checkPresentation(codes) {
  for (const locale of ['zh-CN', 'en-US']) {
    const { t } = createI18n(locale);
    for (const code of codes) {
      const card = { kind: 'agent_unavailable', content: `Assistant temporarily unavailable: ${code}`, meta: { errorCode: code } };
      const classification = classifyProjectAgentFailure(card.content, undefined, card.meta);
      if (code.endsWith('_unauthorized')) assert.equal(classification.kind, 'authentication');
      const title = t(failureMessageKey(card));
      for (const copy of [title, t(rejectionLabelKey(code)), t(deliveryBlockerMessageKey(code, 'execution'))]) {
        assert.ok(copy.length > 0);
        assert.doesNotMatch(copy, /\b[A-Z]{2,}(?:_[A-Z0-9]+)+\b|\b(?:codex|claude|runtime|acp)_[a-z_]+\b|\{code\}/);
      }
    }
  }
}
