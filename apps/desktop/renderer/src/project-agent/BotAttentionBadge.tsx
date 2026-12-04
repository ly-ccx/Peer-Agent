import type { BotListItem } from '@peer-agent/protocol';
import type { I18nRuntime } from '@peer-agent/i18n';

export function BotAttentionBadge({ item, i18n, onAttention }: {
  readonly item: BotListItem;
  readonly i18n: I18nRuntime;
  readonly onAttention?: (workspaceId: string) => void;
}) {
  const count = item.state.needsYou;
  if (count === 0 || !onAttention) return null;
  return (
    <button type="button" className="bot-badge" aria-haspopup="dialog"
      aria-label={i18n.t('projectAgent.list.needsYouBadge', { count })}
      onClick={event => { event.stopPropagation(); onAttention(item.workspaceId); }}>
      {count}
    </button>
  );
}
