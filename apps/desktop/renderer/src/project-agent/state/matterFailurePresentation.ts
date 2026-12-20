import type { I18nRuntime, TranslationKey } from '@peer-agent/i18n';
import type { MatterPresentationV1, MatterRunFailure, MatterRunFailureReceipt } from '@peer-agent/protocol';

export const matterFailureReasonKeys = {
  tool_not_projected: 'projectAgent.matterFailure.tool_not_projected',
  agent_loop_exhausted: 'projectAgent.matterFailure.agent_loop_exhausted',
  model_timeout: 'projectAgent.matterFailure.model_timeout',
  model_transport_failed: 'projectAgent.matterFailure.model_transport_failed',
  model_stream_interrupted: 'projectAgent.matterFailure.model_stream_interrupted',
  model_http_rejected: 'projectAgent.matterFailure.model_http_rejected',
  BACKGROUND_VERSION_CHANGED: 'projectAgent.matterFailure.BACKGROUND_VERSION_CHANGED',
  execution_stalled: 'projectAgent.matterFailure.execution_stalled',
  runtime_protocol_timeout: 'projectAgent.matterFailure.runtime_protocol_timeout',
  timeout: 'projectAgent.matterFailure.runtime_protocol_timeout',
  protected_tool_target_denied: 'projectAgent.matterFailure.permission_denied',
  permission_denied: 'projectAgent.matterFailure.permission_denied',
  git_path_not_found: 'projectAgent.matterFailure.git_path_not_found',
  verifier_timeout: 'projectAgent.matterFailure.verifier_timeout',
  verifier_permission_denied: 'projectAgent.matterFailure.verifier_permission_denied',
  verifier_report_invalid: 'projectAgent.matterFailure.verifier_report_invalid',
  verifier_host_interrupted: 'projectAgent.matterFailure.verifier_host_interrupted',
  matter_worker_spec_changed: 'projectAgent.matterFailure.matter_worker_spec_changed',
  matter_worker_spec_unavailable: 'projectAgent.matterFailure.matter_worker_spec_unavailable',
  matter_worker_spec_mcp_required: 'projectAgent.matterFailure.matter_worker_spec_mcp_required',
  matter_delivery_persist_failed: 'projectAgent.matterFailure.matter_delivery_persist_failed',
  matter_delivery_report_rejected: 'projectAgent.matterFailure.matter_delivery_report_rejected',
  matter_delivery_report_too_large: 'projectAgent.matterFailure.matter_delivery_report_too_large',
  matter_delivery_write_failed: 'projectAgent.matterFailure.matter_delivery_write_failed',
  matter_delivery_artifact_unavailable: 'projectAgent.matterFailure.matter_delivery_artifact_unavailable',
  matter_delivery_lookup_failed: 'projectAgent.matterFailure.matter_delivery_lookup_failed',
  matter_delivery_scope_unavailable: 'projectAgent.matterFailure.matter_delivery_scope_unavailable',
  artifact_invalid: 'projectAgent.matterFailure.artifact_invalid',
  parent_conversation_missing: 'projectAgent.matterFailure.parent_conversation_missing',
  parent_conversation_owner_mismatch: 'projectAgent.matterFailure.parent_conversation_owner_mismatch',
  parent_conversation_untrusted: 'projectAgent.matterFailure.parent_conversation_untrusted',
  matter_binding_mismatch: 'projectAgent.matterFailure.matter_binding_mismatch',
  worktree_root_unmanaged: 'projectAgent.matterFailure.worktree_root_unmanaged',
  worktree_git_missing: 'projectAgent.matterFailure.worktree_git_missing',
  worktree_identity_mismatch: 'projectAgent.matterFailure.worktree_identity_mismatch',
  scope_mismatch: 'projectAgent.matterFailure.scope_mismatch',
  lease_changed: 'projectAgent.matterFailure.lease_changed',
  runtime_turn_failed: 'projectAgent.matterFailure.runtime_turn_failed',
  runtime_authority_changed: 'projectAgent.matterFailure.runtime_authority_changed',
  runtime_worker_worktree_required: 'projectAgent.matterFailure.runtime_worker_worktree_required',
  WORKER_MODEL_UNAVAILABLE: 'projectAgent.matterFailure.WORKER_MODEL_UNAVAILABLE',
  permission_policy_changed: 'projectAgent.matterFailure.permission_policy_changed',
} as const satisfies Record<string, TranslationKey>;

const stageTitles = {
  preflight: ['projectAgent.matterFailure.preflightTitle', 'projectAgent.matterFailure.preflightDescription'],
  failed: ['projectAgent.matterFailure.failedTitle', 'projectAgent.matterFailure.failedDescription'],
  unknown: ['projectAgent.matterFailure.unknownTitle', 'projectAgent.matterFailure.unknownDescription'],
  verification: ['projectAgent.matterFailure.verificationTitle', 'projectAgent.matterFailure.verificationDescription'],
  idle: ['projectAgent.matterFailure.idleTitle', 'projectAgent.matterFailure.idleDescription'],
  blocked: ['projectAgent.matterFailure.blockedTitle', 'projectAgent.matterFailure.blockedDescription'],
} as const satisfies Record<string, readonly [TranslationKey, TranslationKey]>;

function safeCode(value: unknown): string | undefined {
  return typeof value === 'string' && /^[a-z0-9_]{1,96}$/i.test(value) ? value : undefined;
}

export function matterFailureCopy(
  i18n: I18nRuntime,
  fact?: MatterRunFailure & { hostStatus?: string; state?: string },
  status?: string,
  surface: 'detail' | 'receipt' = 'detail',
  presentation?: MatterPresentationV1 | null,
): { title: string; reason: string; plainReason: string; displayedCode?: string } {
  if (presentation && (presentation.phase === 'failed' || presentation.phase === 'effect_unknown' || presentation.phase === 'needs_user')) {
    const locale = i18n.locale.startsWith('zh') ? 'zh' : 'en';
    const title = presentation.badgeLabel[locale];
    const detail = presentation.detailLine?.[locale] ?? title;
    return { title, reason: detail, plainReason: detail };
  }
  const signal = fact?.hostStatus ?? status;
  const stage = fact?.failureStage;
  const code = safeCode(fact?.failureCode);
  const classified = stage === 'outcome_unknown' || code === 'execution_outcome_unknown'
    || signal === 'interrupted' || signal === 'awaiting_outcome' || signal === 'outcome_unknown' || signal === 'unknown'
    || fact?.state === 'unknown' ? 'unknown'
    : stage === 'verification' || status === 'verification_failed' || signal === 'verification_failed' ? 'verification'
    : stage === 'preflight' || stage === 'launch' || code === 'runtime_checkout_unverified' ? 'preflight'
    : signal === 'blocked' ? 'blocked'
    : stage === 'execution' || code || signal === 'failed' ? 'failed'
    : status === 'idle' ? 'idle' : 'blocked';
  const [title, fallback] = stageTitles[classified];
  const deliveryCode = safeCode(fact?.deliveryReasonCode);
  const checkoutCode = safeCode(fact?.failureReasonCode);
  const reasonCode = deliveryCode ?? checkoutCode ?? code;
  if (reasonCode === 'coordination_binding_invalid') {
    const reason = i18n.t('projectAgent.matterFailure.coordination_binding_invalid');
    return { title: i18n.t(title), reason, plainReason: reason };
  }
  const displayedCode = deliveryCode ?? code ?? checkoutCode;
  const key = reasonCode && Object.hasOwn(matterFailureReasonKeys, reasonCode)
    ? matterFailureReasonKeys[reasonCode as keyof typeof matterFailureReasonKeys]
    : surface === 'receipt' && classified === 'failed' ? 'projectAgent.matterFailure.receiptDescription' : fallback;
  const denial = fact?.workerDenial;
  const tool = denial?.deniedTool === 'file_read' || denial?.deniedTool === 'search'
    ? 'workerToolRead'
    : denial?.deniedTool === 'command' ? 'workerToolCommand'
      : ['file_edit', 'file_delete', 'file_move'].includes(denial?.deniedTool ?? '') ? 'workerToolWrite' : 'workerToolOther';
  const reason = code === 'permission_denied' && denial
    ? i18n.t(denial.denialReasonCode === 'protected_tool_target_denied'
      ? 'projectAgent.matterFailure.workerProtectedPathDenied'
      : 'projectAgent.matterFailure.workerPermissionDenied', { tool: i18n.t(`projectAgent.matterFailure.${tool}`) })
    : i18n.t(key);
  return {
    title: i18n.t(title),
    reason: surface === 'detail' && displayedCode ? i18n.t('projectAgent.matterFailure.withCode', { reason, code: displayedCode }) : reason,
    plainReason: reason,
    ...(displayedCode ? { displayedCode } : {}),
  };
}

export function readMatterFailureDiagnostic(row: Record<string, unknown>): MatterRunFailure {
  const stage = row.failureStage;
  const reason = safeCode(row.failureReasonCode);
  const deliveryReason = safeCode(row.deliveryReasonCode);
  const bytes = row.deliveryReportBytes;
  const denial = row.workerDenial as Record<string, unknown> | undefined;
  const denialReasonCode = safeCode(denial?.denialReasonCode);
  const deniedTool = safeCode(denial?.deniedTool);
  return {
    ...(stage === 'preflight' || stage === 'launch' || stage === 'execution'
      || stage === 'verification' || stage === 'cancelled' || stage === 'outcome_unknown'
      ? { failureStage: stage } : {}),
    ...(reason ? { failureReasonCode: reason } : {}),
    ...(deliveryReason ? { deliveryReasonCode: deliveryReason } : {}),
    ...(typeof bytes === 'number' && Number.isSafeInteger(bytes) && bytes >= 0 ? { deliveryReportBytes: bytes } : {}),
    ...(denialReasonCode && deniedTool ? { workerDenial: { denialReasonCode, deniedTool } } : {}),
  };
}

export function readMatterRunFailureReceipt(row: Record<string, unknown>): MatterRunFailureReceipt | undefined {
  const { matterId, number, title, transition } = row;
  if (row.kind !== 'matter_run_failure' || typeof matterId !== 'string' || !/^[a-z0-9_-]{1,128}$/i.test(matterId)
    || typeof number !== 'number' || !Number.isSafeInteger(number) || number < 1
    || typeof title !== 'string' || !title.trim()
    || (transition !== 'failed' && transition !== 'blocked' && transition !== 'outcome_unknown')) return undefined;
  return {
    matterId, number, title, transition,
    ...readMatterFailureDiagnostic(row),
    failureCode: safeCode(row.failureCode),
  };
}
