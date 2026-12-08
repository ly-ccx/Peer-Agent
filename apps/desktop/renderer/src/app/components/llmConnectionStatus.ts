import type { LlmConnectionState } from '@peer-agent/protocol';

export type ConnectionStateCarrier = {
  readonly connectionState?: LlmConnectionState;
};

const UNTESTED = new Set<LlmConnectionState | undefined>([
  undefined,
  'draft',
  'pending_verification',
]);

export type ModelConnectionBadge = {
  readonly text: string;
  readonly tone: 'bad' | 'warn' | 'good' | 'neutral';
};

export function modelConnectionBadge(state: LlmConnectionState | undefined, zh: boolean): ModelConnectionBadge | null {
  switch (state) {
    case 'available': return { text: zh ? '已连通' : 'Connected', tone: 'good' };
    case 'unavailable': return { text: zh ? '连接异常' : 'Connection issue', tone: 'bad' };
    case 'needs_attention': return { text: zh ? '连接异常' : 'Connection issue', tone: 'warn' };
    case 'disabled': return { text: zh ? '已停用' : 'Disabled', tone: 'neutral' };
    case 'checking': return { text: zh ? '测试中…' : 'Testing…', tone: 'neutral' };
    default: return null;
  }
}

export function connectionRepairField(category?: string) {
  switch (category) {
    case 'model_not_found': return 'model';
    case 'credential_invalid': case 'credential_missing': case 'permission_denied': case 'auth_expired': return 'apiKey';
    case 'endpoint_unreachable': case 'timeout': return 'baseUrl';
    default: return undefined;
  }
}

export function connectionAdvice(category: string | undefined, zh: boolean) {
  switch (category) {
    case 'credential_missing': case 'credential_invalid': case 'auth_expired': case 'permission_denied':
      return zh ? '请核对 API Key 或重新登录，并确认账号可访问此模型。' : 'Check your key or sign in again and verify model access.';
    case 'model_not_found': case 'capability_mismatch': return zh ? '请核对模型名称与所支持的能力。' : 'Check the model ID and supported capabilities.';
    case 'protocol_mismatch': return zh ? '请在兼容性设置中核对服务协议。' : 'Check the protocol in compatibility settings.';
    case 'request_incompatible':
      return zh
        ? '请求参数或模型与当前接口协议不兼容，请检查所选模型或切换接口协议。'
        : 'The request parameters or model are incompatible with this protocol. Check the selected model or switch the API protocol.';
    case 'rate_limited': case 'gemini_rate_limited': return zh ? '请求过于频繁，请稍后重试。' : 'The service is rate limiting requests. Retry shortly.';
    case 'gemini_spend_or_quota_exhausted': case 'gemini_usage_limit_unknown': case 'quota_exhausted':
      return zh ? '请查看服务商账户的额度和用量限制。' : 'Check the quota and usage limits in your provider account.';
    case 'local_runtime_stopped': return zh ? '请启动本机模型服务后重试。' : 'Start the local model service and retry.';
    default: return zh ? '请检查网络和服务地址后重新测试。' : 'Check the network and endpoint, then test again.';
  }
}

/**
 * 渠道卡片看的是组状态，不是组里第一条模型。
 * 只有组内全部（未停用）模型都不可用时才返回 unavailable；
 * 有的可用、有的不可用，或失败与未测并存，都归成 partial。
 */
export function aggregateGroupConnectionState(
  models: readonly ConnectionStateCarrier[],
): LlmConnectionState | undefined {
  if (models.length === 0) return undefined;

  const states = models.map((model) => model.connectionState);
  if (states.some((state) => state === 'checking')) return 'checking';

  const active = states.filter((state) => state !== 'disabled');
  if (active.length === 0) return 'disabled';

  const allMatch = (expected: LlmConnectionState) => active.every((state) => state === expected);
  if (allMatch('unavailable')) return 'unavailable';
  if (allMatch('available')) return 'available';
  if (allMatch('needs_attention')) return 'needs_attention';
  if (allMatch('partial')) return 'partial';

  const hasUnavailable = active.some((state) => state === 'unavailable');
  const hasUsable = active.some((state) => state === 'available' || state === 'partial');
  const hasUntested = active.some((state) => UNTESTED.has(state));
  const hasAttention = active.some((state) => state === 'needs_attention');

  if (hasUnavailable && (hasUsable || hasUntested || hasAttention)) return 'partial';
  if (hasUsable && (hasUntested || hasAttention)) return 'partial';
  if (active.some((state) => state === 'partial')) return 'partial';
  if (active.some((state) => state === 'available')) return 'available';
  if (hasAttention) return 'needs_attention';

  return active.find((state) => state !== undefined);
}
