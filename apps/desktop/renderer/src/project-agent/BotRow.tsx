import { memo } from 'react';
import { isGlobalBotProfile, type BotListItem } from '@peer-agent/protocol';
import type { I18nRuntime } from '@peer-agent/i18n';
import { BotAvatar } from './BotAvatar';
import { PeerIcon } from '../ui/icons';
import { botAvatarMood, type BotAvatarMood } from './state/botAvatarState';

interface BotRowProps {
  readonly item: BotListItem;
  readonly avatarMood?: BotAvatarMood;
  readonly highlighted: boolean;
  readonly opened: boolean;
  readonly pinned?: boolean;
  readonly hasTasks?: boolean;
  readonly expanded?: boolean;
  readonly timeLabel: string;
  readonly i18n: I18nRuntime;
  readonly onAttention?: (workspaceId: string) => void;
  readonly onOpen: (workspaceId: string) => void;
  readonly onToggleExpand?: (workspaceId: string) => void;
}

export const BotRow = memo(function BotRow({
  item,
  avatarMood,
  highlighted,
  opened,
  pinned,
  hasTasks = false,
  expanded = false,
  timeLabel,
  i18n,
  onOpen,
  onAttention,
  onToggleExpand,
}: BotRowProps) {
  const global = isGlobalBotProfile(item.profile);
  const name = item.profile.displayName;
  const activeCount = item.state.running;
  const isZh = i18n.locale.startsWith('zh');
  const preview = activeCount > 0
    ? (isZh ? `${activeCount} 个工作中` : `${activeCount} working`)
    : item.preview.trim() || i18n.t(global ? 'globalBot.identity' : 'projectAgent.list.noPreview');

  return (
    <div
      id={`bot-row-${item.workspaceId}`}
      className={`bot-row${highlighted ? ' is-highlighted' : ''}${opened ? ' is-open' : ''}${global ? ' bot-row-global' : ''}`}
      role="option"
      aria-selected={highlighted}
      aria-label={global ? i18n.t(pinned ? 'globalBot.row.pinned' : 'globalBot.row', { name }) : undefined}
      aria-expanded={hasTasks ? expanded : undefined}
      tabIndex={-1}
      onClick={() => onOpen(item.workspaceId)}
    >
      <span className="bot-row-avatar-wrap">
        <BotAvatar avatar={item.profile.avatar} label={name} workspaceId={item.workspaceId} animate mood={avatarMood ?? botAvatarMood(item.state)} />
      </span>
      <span className="bot-row-copy">
        <span className="bot-row-name">{name}</span>
        <span className="bot-row-preview">{preview}</span>
      </span>
      <span className="bot-row-side">
        {timeLabel ? <span className="bot-row-time">{timeLabel}</span> : <span className="bot-row-time" />}
        <BotRowActions item={item} i18n={i18n} expanded={expanded} hasTasks={hasTasks} onAttention={onAttention} onToggleExpand={onToggleExpand} />

      </span>
    </div>
  );
});

export function BotRowActions({ item, i18n, expanded, hasTasks, onAttention, onToggleExpand, tile }:
  Pick<BotRowProps, 'item' | 'i18n' | 'expanded' | 'hasTasks' | 'onAttention' | 'onToggleExpand'> & { tile?: boolean }) {
  const zh = i18n.locale.startsWith('zh');
  const count = item.state.needsYou;
  return <span className="bot-row-actions">
    {count > 0 && <button type="button" className="bot-badge" aria-label={i18n.t('projectAgent.list.needsYouBadge', { count })}
      title={i18n.t('projectAgent.list.needsYouBadge', { count })}
      onClick={e => { e.stopPropagation(); onAttention?.(item.workspaceId); }}>{tile && (zh ? '待办 ' : 'To do ')}{count}</button>}
    {!count && item.state.unread > 0 && <span className="bot-unread"><span className="bot-sr">{i18n.t('projectAgent.list.unread')}</span></span>}
    {isGlobalBotProfile(item.profile) && !count && <PeerIcon className="bot-row-globe" name="globe" size={14} />}
    {hasTasks && <button type="button" className={`bot-expand-chevron${expanded ? ' is-open' : ''}`} aria-expanded={expanded}
      aria-label={expanded ? (zh ? '收起任务' : 'Collapse tasks') : (zh ? '展开任务' : 'Expand tasks')}
      onClick={e => { e.stopPropagation(); onToggleExpand?.(item.workspaceId); }}><PeerIcon name="chevronRight" size={12} /></button>}
  </span>;
}
