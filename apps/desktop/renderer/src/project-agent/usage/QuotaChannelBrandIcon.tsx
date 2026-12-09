import { LlmBrandIcon } from '../../app/components/LlmBrandIcon';
import { ExecutorIcon } from '../ExecutorIcon';
import './quota-channel-card.css';

const executors: Readonly<Record<string, { readonly kind?: string; readonly manifestId?: string }>> = {
  openai: { kind: 'codex' },
  chatgpt: { kind: 'codex' },
  codex: { kind: 'codex' },
  cursor: { manifestId: 'cursor' },
  antigravity: { manifestId: 'antigravity-acp' },
  'antigravity-acp': { manifestId: 'antigravity-acp' },
  grok: { manifestId: 'grok-build' },
  xai: { manifestId: 'grok-build' },
  'grok-build': { manifestId: 'grok-build' },
  claude: { kind: 'claude_code' },
  'claude-code': { kind: 'claude_code' },
  anthropic: { kind: 'claude_code' },
  'glm-coding-plan-cn': { manifestId: 'glm-acp-agent' },
  'glm-coding-plan-global': { manifestId: 'glm-acp-agent' },
  zhipu: { manifestId: 'glm-acp-agent' },
  glm: { manifestId: 'glm-acp-agent' },
  'opencode-go': { manifestId: 'opencode' },
  opencode: { manifestId: 'opencode' },
};

/** Frost badge around the vendor mark already shipped for executors and model providers. */
export function QuotaChannelBrandIcon({ channelId, providerName, size = 'card' }: {
  readonly channelId: string;
  readonly providerName?: string;
  readonly size?: 'card' | 'nav';
}) {
  const executor = executors[channelId.trim().toLowerCase()];
  const icon = size === 'nav' ? 13 : 15;
  return <span className="quota-brand-badge" data-size={size} data-channel-id={channelId}>
    {executor
      ? <ExecutorIcon kind={executor.kind ?? 'peer'} manifestId={executor.manifestId ?? null} size={icon} />
      : <LlmBrandIcon tile className="quota-brand-llm" channelId={channelId} providerName={providerName} />}
  </span>;
}
