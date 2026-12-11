import { memo, type ReactNode } from 'react';
import { useBotAvatarRuntime } from './botChannelCatalog';
import { isGlobalBotProfile, type BotListItem } from '@peer-agent/protocol';
import type { I18nRuntime } from '@peer-agent/i18n';
import { BotAvatar } from './BotAvatar';
import { BotAttentionBadge } from './BotAttentionBadge';
import { PeerIcon } from '../ui/icons';
import { SidebarSubtaskDisclosure, type SidebarSubtaskActivity } from './SidebarSubtaskDisclosure';
import { botAvatarMood, type BotAvatarMood } from './state/botAvatarState';
import { matterFailureCopy } from './state/matterFailurePresentation';
import { stripPreviewMarkdown } from './workspace/rosterPreviewFormat';

interface BotRowProps {
  readonly item: BotListItem;
  readonly avatarMood?: BotAvatarMood;
  readonly highlighted: boolean;
  readonly opened: boolean;
  readonly pinned?: boolean;
  readonly presence?: ReactNode;
  readonly subtasks?: SidebarSubtaskActivity;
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
  presence,
  subtasks,
  expanded = false,
  timeLabel,
  i18n,
  onOpen,
  onAttention,
  onToggleExpand,
}: BotRowProps) {
  const global = isGlobalBotProfile(item.profile);
  const runtime = useBotAvatarRuntime(item.profile, item.activeRuntimeBinding);
  const name = item.profile.displayName;
  const activeCount = item.state.running;
  const isZh = i18n.locale.startsWith('zh');
  const hasDisclosure = Boolean(subtasks && onToggleExpand);
  const card = item.lastPreviewCard;
  const cardPreview = card?.kind === 'matter_run_failure'
    ? i18n.t('projectAgent.matterFailure.sidebarRun', {
        title: matterFailureCopy(i18n, card, card.transition).title,
        number: card.number,
        matterTitle: card.title,
      }).trim()
    : card?.kind === 'matter_delivery' ? i18n.t('projectAgent.matterFailure.sidebarDelivery') : '';
  const preview = cardPreview || (activeCount > 0
    ? (isZh ? `${activeCount} 个工作中` : `${activeCount} working`)
    : stripPreviewMarkdown(item.preview).trim() || i18n.t(global ? 'globalBot.identity' : 'projectAgent.list.noPreview'));

  return (
    <div
      id={`bot-row-${item.workspaceId}`}
      className={`bot-row${highlighted ? ' is-highlighted' : ''}${opened ? ' is-open' : ''}${global ? ' bot-row-global' : ''}`}
      role="option"
      aria-selected={highlighted}
      aria-label={global ? i18n.t(pinned ? 'globalBot.row.pinned' : 'globalBot.row', { name }) : undefined}
      tabIndex={-1}
      onClick={() => onOpen(item.workspaceId)}
    >
      <span className="bot-row-avatar-wrap">
        <BotAvatar {...runtime} avatar={item.profile.avatar} label={name} workspaceId={item.workspaceId} animate mood={avatarMood ?? botAvatarMood(item.state)} />
        {presence}
      </span>
      <span className="bot-row-copy">
        <span className="bot-row-top">
          <span className="bot-row-name">{name}</span>
          <span className="bot-row-actions">
            <BotAttentionBadge item={item} i18n={i18n} onAttention={onAttention} />
            {subtasks && onToggleExpand ? (
              <SidebarSubtaskDisclosure kind="row" workspaceId={item.workspaceId} name={name}
                activity={subtasks} expanded={expanded} i18n={i18n} onToggle={() => onToggleExpand(item.workspaceId)} />
            ) : null}
            {!hasDisclosure && item.state.needsYou === 0 && item.state.unread > 0 && (
              <span className="bot-unread"><span className="bot-sr">{i18n.t('projectAgent.list.unread')}</span></span>
            )}
            {!hasDisclosure && global && item.state.needsYou === 0 && <PeerIcon className="bot-row-globe" name="globe" size={14} />}
            {!hasDisclosure && timeLabel && <span className="bot-row-time">{timeLabel}</span>}
          </span>
        </span>
        <span className="bot-row-preview">{preview}</span>
      </span>
    </div>
  );
});
