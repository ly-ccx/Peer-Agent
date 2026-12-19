import type { DelegationEvent } from './delegation.ts';

export type ProjectRecoveryFailureKind = 'response_headers_timeout' | 'network' | 'stream_interrupted'
  | 'provider_transient' | 'rate_limited' | 'authentication' | 'invalid_request' | 'configuration'
  | 'permission' | 'budget_exhausted' | 'execution_outcome_unknown' | 'cancelled' | 'fatal';

/** Structured host facts. Message text and credentials are never copied here. */
export interface ProjectAgentFailureFacts {
  readonly errorCode?: string;
  readonly httpStatus?: number;
  readonly providerCode?: string;
  readonly httpDetail?: string;
  readonly providerParam?: string;
  readonly diagnostic?: AcpDenialDiagnostic;
}

const ACP_DENIAL_REASONS = [
  'managed_worktree_write_denied', 'protected_tool_target_denied', 'protected_payload_denied',
  'protected_command_denied', 'read_only_tool_denied', 'runtime_policy_denied', 'approval_denied',
] as const;
const ACP_DENIED_TOOLS = [
  'file_edit', 'file_delete', 'file_move', 'file_read', 'search', 'command', 'mcp', 'fetch', 'tool', 'external_tool',
] as const;
const ACP_DENIED_TARGETS = [
  'workspace_file', 'outside_workspace', 'protected_path', 'managed_worktree', 'git_metadata',
  'credential_payload', 'command_policy', 'runtime_policy',
] as const;

export interface AcpDenialDiagnostic {
  readonly denialReasonCode?: typeof ACP_DENIAL_REASONS[number];
  readonly deniedTool?: typeof ACP_DENIED_TOOLS[number];
  readonly deniedToolName?: string;
  readonly deniedTargetCategory?: typeof ACP_DENIED_TARGETS[number];
  readonly deniedTargetSummary?: string;
  readonly upstreamRpcCode?: number;
}

const CREDENTIAL_PREVIEW = /(?:\bsk-(?:proj-|ant-|live-|test-)?[a-z0-9_-]{8,}|gh[pousr]_[a-z0-9_]{8,}|github_pat_[a-z0-9_]{8,}|xox[baprs]-[a-z0-9-]{8,}|akia[a-z0-9]{16}|eyJ[a-z0-9_-]{8,}\.[a-z0-9_-]{8,}\.[a-z0-9_-]{8,}|-----BEGIN .*PRIVATE KEY-----|bearer\s+|(?:api[_-]?key|token|password|secret|cookie)\s*[:=])/i;
const PROTECTED_COMPONENT = /^(?:\.git|\.claude|\.peer-agent|\.ssh|credentials(?:\.json|\.vault\.json)?|\.git-credentials|\.netrc|\.aws|id_rsa(?:\..*)?|\.env.*)$/i;
const ENV_TEMPLATES = new Set(['.env.example', '.env.sample', '.env.template']);

export function readAcpDenialDiagnostic(value: unknown): AcpDenialDiagnostic | undefined {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return undefined;
  const raw = value as Record<string, unknown>;
  const denialReasonCode = ACP_DENIAL_REASONS.find(code => code === raw.denialReasonCode);
  const deniedTool = ACP_DENIED_TOOLS.find(tool => tool === raw.deniedTool);
  const deniedToolName = typeof raw.deniedToolName === 'string'
    && /^[A-Za-z0-9_.:-]{1,48}$/.test(raw.deniedToolName) && /[A-Za-z]/.test(raw.deniedToolName)
    && !CREDENTIAL_PREVIEW.test(raw.deniedToolName) ? raw.deniedToolName : undefined;
  const deniedTargetCategory = ACP_DENIED_TARGETS.find(category => category === raw.deniedTargetCategory);
  const path = raw.deniedTargetSummary;
  const deniedTargetSummary = typeof path === 'string' && path.length <= 160
    && (deniedTargetCategory === 'workspace_file' || deniedTargetCategory === 'credential_payload')
    && /^[\p{L}\p{N} /._-]+$/u.test(path) && !CREDENTIAL_PREVIEW.test(path)
    && path.split('/').every(part => part && part !== '.' && part !== '..'
      && (!PROTECTED_COMPONENT.test(part) || ENV_TEMPLATES.has(part.toLowerCase()))) ? path : undefined;
  const upstreamRpcCode = typeof raw.upstreamRpcCode === 'number' && Number.isSafeInteger(raw.upstreamRpcCode)
    ? raw.upstreamRpcCode : undefined;
  return denialReasonCode || deniedTool || deniedToolName || deniedTargetCategory || deniedTargetSummary || upstreamRpcCode !== undefined
    ? {
      ...(denialReasonCode ? { denialReasonCode } : {}),
      ...(deniedTool ? { deniedTool } : {}),
      ...(deniedToolName ? { deniedToolName } : {}),
      ...(deniedTargetCategory ? { deniedTargetCategory } : {}),
      ...(deniedTargetSummary ? { deniedTargetSummary } : {}),
      ...(upstreamRpcCode !== undefined ? { upstreamRpcCode } : {}),
    }
    : undefined;
}

/** Produced by the host request boundary; never inferred from assistant prose. */
export interface ProviderRequestRecovery {
  readonly kind: ProjectRecoveryFailureKind;
  readonly phase?: 'response_headers' | 'stream' | 'request';
  readonly requestId?: string;
  readonly attempts?: number;
  readonly maxAttempts?: number;
  readonly exhausted?: boolean;
  readonly replaySafe?: boolean;
  readonly retryable: boolean;
}

const RECOVERABLE = new Set<ProjectRecoveryFailureKind>(['response_headers_timeout', 'network', 'stream_interrupted', 'provider_transient', 'rate_limited']);
const FAILURE_KINDS = new Set<ProjectRecoveryFailureKind>([...RECOVERABLE, 'authentication', 'invalid_request', 'configuration', 'permission', 'budget_exhausted', 'execution_outcome_unknown', 'cancelled', 'fatal']);
const DIAGNOSTIC_PREFIX = /^(?:代理暂时不可用：|Assistant temporarily unavailable:)\s*/;
/** Rust diagnostics may end, continue after whitespace, or append `: ...` / `[failure_phase=...]`. */
const RUST_DIAGNOSTIC_TAIL = String.raw`(?:\s*[:\[]|\s|$)`;

function diagnosticCode(reason: unknown): string {
  return typeof reason === 'string' ? reason.trim().replace(DIAGNOSTIC_PREFIX, '') : '';
}

function matchesRustCode(code: string, name: string): boolean {
  return new RegExp(`^${name}${RUST_DIAGNOSTIC_TAIL}`).test(code);
}

const QUOTA_CODES = new Set(['insufficient_quota', 'quota_exceeded', 'billing_hard_limit_reached', 'billing_not_active', 'billing_error', 'usage_limit_reached', 'monthly_limit_exceeded', 'credits_exhausted']);

function isUsageFact(facts: ProjectAgentFailureFacts): boolean {
  return facts.httpStatus === 429
    || QUOTA_CODES.has(facts.providerCode || '')
    || facts.errorCode === 'model_usage_limit'
    || (facts.providerCode || '').includes('rate_limit');
}

function isAuthFact(facts: ProjectAgentFailureFacts): boolean {
  return facts.httpStatus === 401
    || facts.httpStatus === 403
    || facts.errorCode === 'model_auth_rejected'
    || facts.providerCode === 'authentication_error'
    || facts.providerCode === 'invalid_api_key';
}

const EXTERNAL_ERROR_CODE_MAP: Readonly<Record<string, ProjectRecoveryFailureKind>> = {
  codex_unauthorized: 'authentication',
  claude_unauthorized: 'authentication',
  runtime_acp_auth_required: 'authentication',
  codex_usage_limit: 'budget_exhausted',
  claude_usage_limit: 'budget_exhausted',
  codex_rate_limit: 'rate_limited',
  claude_rate_limit: 'rate_limited',
  runtime_turn_timeout: 'response_headers_timeout',
  runtime_protocol_timeout: 'response_headers_timeout',
  runtime_acp_transport_unavailable: 'network',
  runtime_disconnected: 'network',
  runtime_model_unavailable: 'configuration',
  frozen_runtime_unavailable: 'configuration',
  runtime_attempt_effect_unknown: 'execution_outcome_unknown',
};

function classifyExternalErrorCode(code: string | undefined): { kind: ProjectRecoveryFailureKind; retryable: boolean } | undefined {
  if (!code) return undefined;
  const kind = EXTERNAL_ERROR_CODE_MAP[code];
  return kind ? { kind, retryable: RECOVERABLE.has(kind) } : undefined;
}

function classifyFacts(facts: ProjectAgentFailureFacts | undefined): { kind: ProjectRecoveryFailureKind; retryable: boolean } | undefined {
  if (!facts) return undefined;
  const external = classifyExternalErrorCode(facts.errorCode);
  if (external) return external;
  if (isAuthFact(facts) || isUsageFact(facts)) return undefined;
  if (facts.httpStatus === 400 || facts.httpStatus === 422 || facts.errorCode === 'model_request_invalid') {
    return { kind: 'invalid_request', retryable: false };
  }
  return undefined;
}

/** Legacy diagnostics are admitted only at this seam; structured host failure takes precedence. */
export function classifyProjectAgentFailure(reason: unknown, detail?: unknown, facts?: ProjectAgentFailureFacts): { kind: ProjectRecoveryFailureKind; retryable: boolean } {
  if (detail && typeof detail === 'object' && 'kind' in detail && FAILURE_KINDS.has(detail.kind as ProjectRecoveryFailureKind)) {
    const kind = detail.kind as ProjectRecoveryFailureKind;
    return { kind, retryable: RECOVERABLE.has(kind) && !('retryable' in detail && detail.retryable === false) };
  }
  const fromFacts = classifyFacts(facts);
  if (fromFacts) return fromFacts;
  const code = diagnosticCode(reason);
  const directCode = code.match(/^([a-z][a-z0-9_]+)(?:\s*[:\[]|\s|$)/)?.[1];
  const externalFromReason = classifyExternalErrorCode(directCode);
  if (externalFromReason) return externalFromReason;
  let kind: ProjectRecoveryFailureKind = 'fatal';
  if (/^(agent_tool_budget_exhausted|agent_loop_exhausted|work_budget_limited)(?:\s*:|$)/.test(code)) kind = 'budget_exhausted';
  else if (/^(execution_outcome_unknown|checkpoint_persistence_failed)(?:\s*:|$)/.test(code)) kind = 'execution_outcome_unknown';
  else if (/^(work_execution_stopped|aborted|AbortError|user_stopped)(?:\s*:|$)/i.test(code)) kind = 'cancelled';
  else if (/^(permission_denied|permission_revoked|authorization_denied)(?:\s*:|$)/i.test(code)) kind = 'permission';
  else if (matchesRustCode(code, 'model_timeout')) {
    kind = /(?:^|[\[,\s])failure_phase=MidStream(?=,|\]|\s|$)/.test(code) ? 'stream_interrupted' : 'response_headers_timeout';
  }
  else if (matchesRustCode(code, 'model_stream_interrupted') || /^(provider_stream_idle_timeout|provider_stream_interrupted)(?:\s*:|$)/.test(code)) kind = 'stream_interrupted';
  else if (matchesRustCode(code, 'model_transport_failed')) kind = 'network';
  else if (matchesRustCode(code, 'model_auth_rejected')) kind = 'authentication';
  else if (matchesRustCode(code, 'model_request_invalid')) kind = 'invalid_request';
  else if (matchesRustCode(code, 'gemini_rate_limited')) kind = 'rate_limited';
  else if (/^(connect timeout after|response_headers_timeout)|ConnectTimeoutError/.test(code)) kind = 'response_headers_timeout';
  else if (/^(HTTP\s*)?(401|403)(?:\s|:|$)|^(authentication_error|invalid_api_key|credential_unavailable)(?:\s*:|$)/i.test(code)
    || /(?:^|[\s(（])HTTP\s*(?:401|403)\b/i.test(code)) kind = 'authentication';
  else if (/^(HTTP\s*)?429(?:\s|:|$)/i.test(code) || /(?:^|[\s(（])HTTP\s*429\b/i.test(code)) kind = 'rate_limited';
  else if (/^(HTTP\s*)?(500|502|503|504)(?:\s|:|$)|^(server_error|server_is_overloaded)(?:\s*:|$)/i.test(code)
    || /(?:^|[\s(（])HTTP\s*(?:500|502|503|504)\b/i.test(code)) kind = 'provider_transient';
  else if (/^(HTTP\s*)?(400|404|422)(?:\s|:|$)|^(invalid_request|provider_checkpoint_mismatch)(?:\s*:|$)/i.test(code)
    || /(?:^|[\s(（])HTTP\s*(?:400|404|422)\b/i.test(code)
    || /\bmodel_http_rejected\b/.test(code)
    || /\bmodel_request_invalid\b/.test(code)) kind = 'invalid_request';
  else if (/^(CERT_|ERR_CERT_|UNABLE_TO_VERIFY|SELF_SIGNED|DEPTH_ZERO_SELF_SIGNED_CERT|provider_not_configured|work_budget_host_unavailable)/i.test(code)) kind = 'configuration';
  else if (/^(fetch failed|network|ECONNRESET|ECONNREFUSED|ENOTFOUND|ETIMEDOUT|EAI_AGAIN|UND_ERR_(SOCKET|CONNECT_TIMEOUT)|(?:net::)?ERR_(CONNECTION|NETWORK|TIMED_OUT|NAME_NOT_RESOLVED|PROXY_CONNECTION_FAILED|TUNNEL_CONNECTION_FAILED|SOCKS_CONNECTION_FAILED|INTERNET_DISCONNECTED))/i.test(code)) kind = 'network';
  return { kind, retryable: RECOVERABLE.has(kind) };
}

/** Host failure classification, including the persisted diagnostic prefix used by older cards. */
export function projectAgentFailureKind(reason: unknown): 'budget_exhausted' | 'unavailable' {
  const code = diagnosticCode(reason);
  if (!code) return 'unavailable';
  return /^(agent_tool_budget_exhausted|agent_loop_exhausted|work_budget_limited)(?:\s*:|$)/.test(code)
    ? 'budget_exhausted' : 'unavailable';
}

/** Durable host facts for an explicit retry; never a new user authorization. */
export interface ProjectAgentTurnRecovery {
  readonly events: readonly DelegationEvent[];
  readonly throughSeq: number;
}

/** Factual recovery data returned by post_reply after anchor validation fails. */
export interface ReplyAnchorCandidate {
  readonly messageId: string;
  readonly text: string;
}
