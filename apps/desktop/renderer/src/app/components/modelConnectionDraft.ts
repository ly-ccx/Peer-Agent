import type {
  LlmProviderType,
  LlmChannelDescriptor,
  LlmWireProtocol,
  LlmReasoningParamStyle,
  LlmAuthMethod,
} from '@peer-agent/protocol';

export interface FormState {
  provider: LlmProviderType;
  channelId: string;
  wireOverride: LlmWireProtocol | '';
  reasoningParamStyle: LlmReasoningParamStyle | '';
  reasoningEffortMapText: string;
  customHeadersText: string;
  // ADR 28: 鉴权方式(api_key | oauth_chatgpt),与协议族正交。
  authMethod: LlmAuthMethod;
  name: string;
  baseUrl: string;
  model: string;
  apiKey: string;
  contextWindow: string;
  maxOutputTokens: string;
  inputPrice: string;
  outputPrice: string;
  cacheWritePrice: string;
  cacheReadPrice: string;
  supportsVision: boolean;
  supportsReasoning: boolean;
  supportsPromptCaching: boolean;
}

const PRESETS: Record<LlmProviderType, { baseUrl: string; model: string }> = {
  openai: { baseUrl: 'https://api.openai.com/v1', model: 'gpt-4o' },
  anthropic: { baseUrl: 'https://api.anthropic.com', model: 'claude-sonnet-4-20250514' },
};

export const FALLBACK_CHANNELS: readonly LlmChannelDescriptor[] = [
  {
    id: 'openai',
    label: 'OpenAI 官方',
    legacyProvider: 'openai',
    defaultWire: 'openai-chat',
    allowedWires: ['openai-chat', 'openai-responses'],
    defaults: PRESETS.openai,
    capabilities: { reasoning: { supported: true, paramStyle: 'openai-effort' }, promptCache: true, vision: true },
    authMethods: { api_key: { wire: 'openai-chat' }, oauth_chatgpt: { wire: 'openai-responses' } },
  },
  {
    id: 'anthropic',
    label: 'Anthropic 官方',
    legacyProvider: 'anthropic',
    defaultWire: 'anthropic-messages',
    allowedWires: ['anthropic-messages'],
    defaults: PRESETS.anthropic,
    capabilities: {
      reasoning: { supported: true, paramStyle: 'anthropic-enabled-budget' },
      promptCache: true,
      vision: true,
    },
    authMethods: { api_key: { wire: 'anthropic-messages' } },
  },
  {
    id: 'openai-compatible',
    label: 'OpenAI 兼容',
    legacyProvider: 'openai',
    defaultWire: 'openai-chat',
    allowedWires: ['openai-chat', 'openai-responses'],
    defaults: PRESETS.openai,
    capabilities: {
      reasoning: { supported: false, paramStyle: 'openai-effort' },
      promptCache: false,
      vision: false,
    },
    authMethods: { api_key: { wire: 'openai-chat' } },
  },
  {
    id: 'anthropic-compatible',
    label: 'Anthropic 兼容',
    legacyProvider: 'anthropic',
    defaultWire: 'anthropic-messages',
    allowedWires: ['anthropic-messages'],
    defaults: PRESETS.anthropic,
    capabilities: {
      reasoning: { supported: false, paramStyle: 'anthropic-enabled-budget' },
      promptCache: false,
      vision: false,
    },
    authMethods: { api_key: { wire: 'anthropic-messages' } },
  },
  {
    id: 'google-ai',
    label: 'Google AI / Gemini',
    legacyProvider: 'openai',
    defaultWire: 'gemini',
    allowedWires: ['gemini'],
    defaults: { baseUrl: 'https://generativelanguage.googleapis.com/v1beta', model: 'gemini-2.5-pro' },
    capabilities: { reasoning: { supported: false, paramStyle: 'none' }, promptCache: false, vision: true },
    authMethods: {
      api_key: { wire: 'gemini' },
    },
  },
  {
    id: 'grok',
    label: 'Grok 官方',
    legacyProvider: 'openai',
    defaultWire: 'openai-responses',
    allowedWires: ['openai-responses'],
    defaults: { baseUrl: 'https://cli-chat-proxy.grok.com/v1', model: 'grok-4.5' },
    capabilities: {
      reasoning: { supported: true, paramStyle: 'openai-effort' },
      promptCache: false,
      vision: true,
    },
    authMethods: { oauth_grok: { wire: 'openai-responses' } },
  },
];

export function descriptorFor(channelId: string, channels: readonly LlmChannelDescriptor[]): LlmChannelDescriptor {
  return (
    channels.find((channel) => channel.id === channelId) ??
    channels.find((channel) => channel.id === 'openai-compatible') ??
    channels[0] ??
    FALLBACK_CHANNELS[2]
  );
}

const PROTECTED_HEADER_NAMES = new Set([
  'authorization',
  'x-api-key',
  'content-type',
  'anthropic-version',
  'openai-beta',
  'x-goog-api-key',
  'x-goog-user-project',
  'chatgpt-account-id',
  'x-xai-token-auth',
  'x-grok-client-surface',
  'x-grok-client-version',
]);

export function defaultAuthMethod(channel: LlmChannelDescriptor): LlmAuthMethod {
  if (channel.authMethods?.api_key) return 'api_key';
  const [first] = Object.keys(channel.authMethods || {});
  return (first || 'api_key') as LlmAuthMethod;
}

export function parseCustomHeaders(text: string): Record<string, string> | undefined {
  const headers: Record<string, string> = {};
  for (const rawLine of text.split('\n')) {
    const line = rawLine.trim();
    if (!line) continue;
    const idx = line.indexOf(':');
    if (idx <= 0) throw new Error('custom_header_invalid_line');
    const key = line.slice(0, idx).trim();
    const value = line.slice(idx + 1).trim();
    if (!key || !value) throw new Error('custom_header_invalid_line');
    const lowerKey = key.toLowerCase();
    if (PROTECTED_HEADER_NAMES.has(lowerKey)) throw new Error(`custom_header_protected:${lowerKey}`);
    headers[key] = value;
  }
  return Object.keys(headers).length ? headers : undefined;
}

/** 该错误是否指向折叠在「高级设置」里的字段（Base URL / 自定义 Header）。 */
export function isAdvancedFieldError(error: string | undefined): boolean {
  return (
    error === 'base_url_required' ||
    error === 'custom_header_invalid_line' ||
    Boolean(error?.startsWith('custom_header_protected:'))
  );
}

export function emptyForm(
  channels: readonly LlmChannelDescriptor[] = FALLBACK_CHANNELS,
  channelId = 'openai-compatible',
): FormState {
  const channel = descriptorFor(channelId, channels);
  const provider = channel.legacyProvider;
  const authMethod = defaultAuthMethod(channel);
  return {
    provider,
    channelId: channel.id,
    wireOverride: '',
    reasoningParamStyle: channel.capabilities?.reasoning?.paramStyle ?? '',
    reasoningEffortMapText: '',
    customHeadersText: '',
    authMethod,
    name: '',
    baseUrl: channel.defaults.baseUrl,
    model: channel.defaults.model,
    apiKey: '',
    contextWindow: '',
    maxOutputTokens: '',
    inputPrice: '',
    outputPrice: '',
    cacheWritePrice: '',
    cacheReadPrice: '',
    supportsVision: channel.capabilities?.vision ?? false,
    supportsReasoning: channel.capabilities?.reasoning?.supported ?? false,
    supportsPromptCaching: channel.capabilities?.promptCache ?? true,
  };
}
