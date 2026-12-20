import { useSyncExternalStore } from 'react';
import type { BotListItem } from '@peer-agent/protocol';
import type { I18nRuntime } from '@peer-agent/i18n';
import {
  resolveAttentionBadgeCount,
  subscribeProjectionAttention,
} from './state/projectionAttentionStore';

export function BotAttentionBadge({ item, i18n, onAttention }: {
  readonly item: BotListItem;
  readonly i18n: I18nRuntime;
  readonly onAttention?: (workspaceId: string) => void;
}) {
  const count = useSyncExternalStore(
    subscribeProjectionAttention,
    () => resolveAttentionBadgeCount(item.workspaceId, item.state.needsYou),
    () => resolveAttentionBadgeCount(item.workspaceId, item.state.needsYou),
  );
  if (count === 0 || !onAttention) return null;
  return (
    <button type="button" className="bot-badge" aria-haspopup="dialog"
      aria-label={i18n.t('projectAgent.list.needsYouBadge', { count })}
      onClick={event => { event.stopPropagation(); onAttention(item.workspaceId); }}>
      {count}
    </button>
  );
}
