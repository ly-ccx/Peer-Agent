import type { I18nRuntime, TranslationKey } from '@peer-agent/i18n';
import { classifyProjectAgentFailure, type AcpDenialDiagnostic, type ProjectAgentFailureFacts, type ProjectRecoveryFailureKind } from '@peer-agent/protocol';
import type { BotChatCard } from './botConversationState';

/** Only explicit host retirement removes action feedback; pending work stays actionable. */
export function isRetiredRecovery(cards: readonly BotChatCard[]): boolean {
  return cards.length > 0 && cards.every(card => card.kind === 'agent_unavailable' && card.resolvedState === 'resolved'
    && (!card.failureStatus || ['superseded', 'recovered'].includes(card.failureStatus.phase)));
}

export function stoppedReplyMessage(card: BotChatCard, actionsReady: boolean): TranslationKey {
  return actionsReady && card.resolvedState !== 'resolved' && card.actions?.some(action => action.id === 'retry')
    ? 'projectAgent.chat.stoppedWithRetry' : 'projectAgent.chat.stoppedReply';
}

export function accountAdmissionMessage(code: string | undefined): TranslationKey | undefined {
  switch (code) {
    case 'config_lock_busy': return 'projectAgent.delivery.configLockBusy';
    case 'account_db_busy': return 'projectAgent.delivery.accountDbBusy';
    case 'account_version_changed': return 'projectAgent.delivery.accountVersionChanged';
    case 'account_state_unavailable': return 'projectAgent.delivery.accountUnavailable';
  }
}

const EXTERNAL_FAILURE_MESSAGE_KEYS: Readonly<Record<string, TranslationKey>> = {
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

function externalFailureKey(code?: string): TranslationKey | undefined {
  return code && Object.hasOwn(EXTERNAL_FAILURE_MESSAGE_KEYS, code) ? EXTERNAL_FAILURE_MESSAGE_KEYS[code] : undefined;
}

const RAW_DIAGNOSTIC_PREFIX = /^(?:代理暂时不可用：|Assistant temporarily unavailable:)\s*/;
const GENERIC_FALLBACK_COPY = new Set([
  '主机器人本次回复未完成',
  '代理暂时无法处理这条消息，请重试',
  '主机器人暂时无法完成这次回复',
  '暂时无法完成这次回复',
  'this main bot reply could not be completed',
  'assistant temporarily unavailable',
]);

function normalizeCompare(text: string): string {
  return text.trim().replace(/[。．.！!？?]+$/g, '').toLocaleLowerCase();
}

/**
 * Returns a concise, sanitized human-readable detail line for an agent failure card,
 * or null when the content is empty, duplicates the title, or contains raw error codes / diagnostics.
 */
export function agentFailureDetail(card: Pick<BotChatCard, 'content' | 'meta'>, title: string): string | null {
  if (card.meta?.errorCode === 'acp_permission_interrupted') return null;
  const raw = card.content.trim().replace(RAW_DIAGNOSTIC_PREFIX, '').trim();
  if (!raw) return null;
  const line = raw.split(/\r?\n/).find(part => part.trim())?.trim() ?? '';
  if (!line) return null;
  if (normalizeCompare(line) === normalizeCompare(title)) return null;
  if (GENERIC_FALLBACK_COPY.has(normalizeCompare(line))) return null;
  // Never leak raw snake_case/UPPER_SNAKE error codes, bracketed host diagnostics, HTTP traces, or JSON blobs.
  if (/^[a-z0-9_.:-]+$/i.test(line)) return null;
  if (/\b[A-Z]{2,}(?:_[A-Z0-9]+)+\b/.test(line)) return null;
  if (/\b(?:codex|claude|acp|runtime|model|provider|agent|http|err|frozen|continuity|work|checkpoint|permission|execution)_[a-z0-9_]+\b/i.test(line)) return null;
  if (/\[failure_phase=|HTTP\s+\d{3}\b|\{.*".*":/.test(line)) return null;
  if (/https?:\/\/\S*[?&](?:key|token|secret)=/i.test(line)) return null;
  if (/Bearer\s+[A-Za-z0-9._-]+|\bsk-[A-Za-z0-9_-]{8,}/.test(line)) return null;
  return line.length > 160 ? `${line.slice(0, 159).trimEnd()}…` : line;
}

const ACP_DENIAL_DETAIL_KEYS = {
  protected_payload_denied: 'projectAgent.chat.acpProtectedPayloadDetail',
  protected_tool_target_denied: 'projectAgent.chat.acpProtectedTargetDetail',
  protected_command_denied: 'projectAgent.chat.acpProtectedCommandDetail',
  managed_worktree_write_denied: 'projectAgent.chat.acpManagedWorktreeDetail',
  read_only_tool_denied: 'projectAgent.chat.acpReadOnlyDetail',
  runtime_policy_denied: 'projectAgent.chat.acpRuntimePolicyDetail',
  approval_denied: 'projectAgent.chat.acpApprovalDeniedDetail',
} satisfies Record<NonNullable<AcpDenialDiagnostic['denialReasonCode']>, TranslationKey>;

const ACP_TARGET_KEYS = {
  workspace_file: 'projectAgent.chat.acpTargetWorkspaceFile',
  outside_workspace: 'projectAgent.chat.acpTargetOutsideWorkspace',
  protected_path: 'projectAgent.chat.acpTargetProtectedPath',
  managed_worktree: 'projectAgent.chat.acpTargetManagedWorktree',
  git_metadata: 'projectAgent.chat.acpTargetGitMetadata',
  credential_payload: 'projectAgent.chat.acpTargetCredentialPayload',
  command_policy: 'projectAgent.chat.acpTargetCommand',
  runtime_policy: 'projectAgent.chat.acpTargetRuntimePolicy',
} satisfies Record<NonNullable<AcpDenialDiagnostic['deniedTargetCategory']>, TranslationKey>;

export function acpDenialPresentation(denial: AcpDenialDiagnostic, i18n: I18nRuntime) {
  const reason = denial.denialReasonCode ? i18n.t(ACP_DENIAL_DETAIL_KEYS[denial.denialReasonCode]) : '';
  const target = denial.deniedTargetSummary
    ?? (denial.deniedTargetCategory ? i18n.t(ACP_TARGET_KEYS[denial.deniedTargetCategory]) : '');
  const tool = denial.deniedToolName ?? denial.deniedTool;
  return { reason, target, tool };
}

export function acpDenialCardDetail(denial: AcpDenialDiagnostic, i18n: I18nRuntime): string {
  const { reason, tool, target } = acpDenialPresentation(denial, i18n);
  return [reason, tool ? i18n.t('projectAgent.chat.acpDeniedTool', { tool }) : '',
    target ? i18n.t('projectAgent.chat.acpDeniedTarget', { target }) : ''].filter(Boolean).join(' ');
}

/** Current host projection, never a local retry scheduler or a promise inferred from prose. */
export function agentFailurePresentation(card: BotChatCard): {
  messageKey: TranslationKey; detailKey?: TranslationKey; recovering: boolean; retryAllowed: boolean;
} {
  const failure = classifyProjectAgentFailure(
    card.content,
    card.recovery ? { kind: card.recovery.failureKind, retryable: card.recovery.retryable } : undefined,
    card.meta,
  );
  const phaseKeys = { recovered: 'projectAgent.chat.recoveryEnded', superseded: 'projectAgent.chat.recoveryEarlierReply',
    cancelled: 'projectAgent.chat.recoveryCancelled', paused: 'projectAgent.chat.recoveryPaused', retrying: 'projectAgent.chat.recoveryContinuing' } as const;
  const phase = card.failureStatus?.phase;
  if (phase && phase !== 'current') return { messageKey: phaseKeys[phase], recovering: phase === 'retrying', retryAllowed: false };
  if (!phase && card.resolvedState === 'resolved') return { messageKey: 'projectAgent.chat.recoveryEarlierReply', recovering: false, retryAllowed: false };
  const accountMessage = accountAdmissionMessage(card.refs?.errorCode);
  if (accountMessage) return { messageKey: accountMessage, recovering: false,
    retryAllowed: card.actions?.some(action => action.id === 'retry') === true };
  if (card.recovery?.blockedCode === 'RECOVERY_CHECKPOINT_UNAVAILABLE') {
    return { messageKey: 'projectAgent.chat.recoveryMissingCheckpoint', recovering: false, retryAllowed: false };
  }
  const continuing = Boolean(card.recovery) && card.recoveryWorkState === 'runnable'
    && failure.kind !== 'execution_outcome_unknown' && failure.kind !== 'cancelled';
  if (continuing) return { messageKey: 'projectAgent.chat.recoveryContinuing', recovering: true, retryAllowed: false };
  const recovering = failure.retryable && card.recoveryWorkState === 'retry_wait'
    && Boolean(card.recovery?.reservationId && card.recovery.retryAt);
  if (recovering) return { messageKey: 'projectAgent.chat.recoveryScheduled', recovering: true, retryAllowed: false };
  if (failure.kind === 'fatal' && card.content.trim().replace(/^代理暂时不可用：\s*/, '') === '所选模型不支持该推理强度') {
    return { messageKey: 'projectAgent.chat.recoveryReasoning', recovering: false, retryAllowed: card.recoveryAction?.canContinue !== false };
  }
  if (failure.kind === 'fatal' && /\bcontinuity_model_changed\b/.test(card.content)) return { messageKey: 'projectAgent.chat.recoveryModelChanged', recovering: false, retryAllowed: false };
  const errorCode = card.meta?.errorCode ?? card.refs?.errorCode;
  const externalKey = externalFailureKey(errorCode);
  if (externalKey) {
    const denial = errorCode === 'acp_permission_interrupted' ? card.meta?.diagnostic?.denialReasonCode : undefined;
    const managedWorktree = denial === 'managed_worktree_write_denied';
    const detailKey = denial ? ACP_DENIAL_DETAIL_KEYS[denial] : undefined;
    return {
      messageKey: managedWorktree ? 'projectAgent.chat.acpManagedWorktreeDenied' : externalKey,
      detailKey,
      recovering: false,
      retryAllowed: card.recoveryAction?.canContinue !== false
        && (failure.kind !== 'budget_exhausted' || card.recoveryAction?.canContinue === true)
        && failure.kind !== 'execution_outcome_unknown'
        && failure.kind !== 'cancelled',
    };
  }
  if (failure.kind === 'fatal' && /\b(?:empty_model_response|model_empty_response)\b/.test(card.content)) return { messageKey: 'projectAgent.chat.recoveryEmptyResponse', recovering: false, retryAllowed: card.recoveryAction?.canContinue !== false };
  if (failure.kind === 'fatal' && /^代理暂时不可用：\s*agent_no_progress$/.test(card.content)) {
    return { messageKey: 'projectAgent.chat.noProgress', recovering: false, retryAllowed: card.recoveryAction?.canContinue !== false };
  }
  const keys: Partial<Record<ProjectRecoveryFailureKind, TranslationKey>> = {
    response_headers_timeout: 'projectAgent.chat.recoveryExhausted',
    network: 'projectAgent.chat.recoveryExhausted',
    stream_interrupted: 'projectAgent.chat.recoveryExhausted',
    provider_transient: 'projectAgent.chat.recoveryExhausted',
    rate_limited: 'projectAgent.chat.recoveryExhausted',
    authentication: 'projectAgent.chat.recoveryAuthentication',
    configuration: 'projectAgent.chat.recoveryConfiguration',
    invalid_request: 'projectAgent.chat.recoveryInvalidRequest',
    permission: 'projectAgent.chat.recoveryPermission',
    budget_exhausted: card.recoveryAction?.budget?.reason === 'reservation_pending'
      ? card.recoveryAction.canContinue ? 'projectAgent.chat.budgetAvailable' : 'projectAgent.chat.budgetReserved'
      : card.recoveryAction?.canContinue ? 'projectAgent.chat.budgetReady'
      : card.recoveryAction?.budget?.reason === 'usage_unknown' ? 'projectAgent.chat.budgetUnconfirmed'
      : card.recoveryAction?.budget ? 'projectAgent.chat.budgetExhausted' : 'projectAgent.chat.recoveryLegacyLimit',
    execution_outcome_unknown: 'projectAgent.chat.recoveryUnknownOutcome',
    cancelled: 'projectAgent.chat.stopped',
  };
  return { messageKey: keys[failure.kind] ?? 'projectAgent.chat.unavailable',
    recovering: false, retryAllowed: card.recoveryAction?.canContinue !== false
      && (failure.kind !== 'budget_exhausted' || card.recoveryAction?.canContinue === true)
      && failure.kind !== 'execution_outcome_unknown' && failure.kind !== 'cancelled' };
}

export function unavailablePreview(meta: NonNullable<BotChatCard['meta']>, i18n: I18nRuntime): string {
  return protocolTimeoutDetail({ meta }, i18n)
    ?? i18n.t(externalFailureKey(meta.errorCode) ?? 'projectAgent.chat.unavailable');
}

export function protocolTimeoutDetail(card: Pick<BotChatCard, 'meta'>, i18n: I18nRuntime): string | undefined {
  const meta = card.meta;
  if (meta?.errorCode !== 'runtime_protocol_timeout' && !meta?.restoreTimeout) return;
  const stages = [meta.restoreTimeout, meta.timeout].flatMap(stage => {
    if (!stage) return [];
    const key = stage.phase === 'write' ? 'projectAgent.chat.timeoutWrite'
      : ['session/load', 'session/resume'].includes(stage.method) ? 'projectAgent.chat.timeoutResume'
      : stage.method === 'session/new' ? 'projectAgent.chat.timeoutNew' : 'projectAgent.chat.timeoutResponse';
    return [i18n.t(key, { method: stage.method, elapsed: (stage.elapsedMs / 1000).toFixed(1), budget: String(stage.budgetMs / 1000) })];
  });
  if (meta.restoreTimeout && meta.errorCode !== 'runtime_protocol_timeout') {
    stages.push(i18n.t(externalFailureKey(meta.errorCode) ?? 'projectAgent.chat.unavailable'));
  }
  return stages.join('\n') || i18n.t('projectAgent.chat.timeoutUnknown');
}
