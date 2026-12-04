import { WorkspaceRoster, type WorkspaceRosterProps } from './workspace/WorkspaceRoster';
import { useLayoutEffect, useRef } from 'react';
import type { BotListItem } from '@peer-agent/protocol';
import type { I18nRuntime } from '@peer-agent/i18n';
import { formatBotListTime } from './state/botListState';
import { botListKey } from './state/botListKeyboard';
import { BotRow, BotRowActions } from './BotRow';
import { BotSidebarTasks } from './BotSidebarTasks';
import type { BotAvatarMood } from './state/botAvatarState';
import type { DrawerSession } from './state/drawerState';
import { sidebarActiveSessionsOf } from './state/botNavigationState';

interface BotListProps {
  readonly roster?: WorkspaceRosterProps;
  readonly pinnedId?: string;
  readonly onCreate?: () => void;
  readonly createTrigger?: React.RefObject<HTMLButtonElement | null>;
  readonly items: readonly BotListItem[];
  readonly avatarMoods?: ReadonlyMap<string, BotAvatarMood>;
  readonly highlightedId: string | null;
  readonly openedId: string | null;
  readonly activeSessionId?: string | null;
  readonly openedLiveSessions?: readonly DrawerSession[] | null;
  readonly expandedBots?: Readonly<Record<string, boolean>>;
  readonly expandedMoreBots?: Readonly<Record<string, boolean>>;
  readonly emptyLabel: string;
  readonly i18n: I18nRuntime;
  readonly onHighlight: (workspaceId: string) => void;
  readonly onAttention?: (workspaceId: string) => void;
  readonly onOpen: (workspaceId: string) => void;
  readonly onToggleExpand?: (workspaceId: string) => void;
  readonly onToggleMoreTasks?: (workspaceId: string) => void;
  readonly onOpenTask?: (workspaceId: string, sessionId: string) => void;
  readonly now?: number;
}

export function BotList({
  items,
  roster,
  pinnedId,
  onCreate,
  createTrigger,
  avatarMoods,
  highlightedId,
  openedId,
  activeSessionId = null,
  openedLiveSessions = null,
  expandedBots = {},
  expandedMoreBots = {},
  emptyLabel,
  i18n,
  onHighlight,
  onOpen,
  onAttention,
  onToggleExpand,
  onToggleMoreTasks,
  onOpenTask,
  now,
}: BotListProps) {
  const container = useRef<HTMLDivElement>(null);
  const focusWithin = useRef(false);
  const lastIds = useRef(items.map(item => item.workspaceId));
  const currentHighlight = items.some(item => item.workspaceId === highlightedId) ? highlightedId : null;

  useLayoutEffect(() => {
    const prior = lastIds.current;
    lastIds.current = items.map(item => item.workspaceId);
    if (!highlightedId || currentHighlight || !prior.includes(highlightedId)) return;
    const neighbor = items[Math.min(prior.indexOf(highlightedId), items.length - 1)];
    if (neighbor) onHighlight(neighbor.workspaceId);
    if (focusWithin.current) (neighbor ? container.current : createTrigger?.current)?.focus({ preventScroll: true });
  }, [items, currentHighlight, highlightedId, onHighlight, createTrigger]);

  const renderGroup = (item: BotListItem, tile = false) => {
    const live = item.workspaceId === openedId ? openedLiveSessions : null;
    const active = sidebarActiveSessionsOf(item, live);
    const hasTasks = active.items.length > 0;
    const expanded = hasTasks && (expandedBots[item.workspaceId] ?? item.workspaceId === openedId);
    const isBotViewSelected = item.workspaceId === openedId && !activeSessionId;
    return (
      <div key={item.workspaceId} className={`bot-group${expanded ? ' is-expanded' : ''}`}>
        {tile ? <BotRowActions tile item={item} i18n={i18n} expanded={expanded} hasTasks={hasTasks}
          onAttention={onAttention} onToggleExpand={onToggleExpand} /> : <BotRow
          item={item}
          avatarMood={avatarMoods?.get(item.workspaceId)}
          pinned={item.workspaceId === pinnedId}
          highlighted={item.workspaceId === highlightedId}
          opened={isBotViewSelected}
          hasTasks={hasTasks}
          expanded={expanded}
          timeLabel={formatBotListTime(item.lastActiveAt, now)}
          i18n={i18n}
          onOpen={onOpen}
          onAttention={onAttention}
          onToggleExpand={onToggleExpand}
        />}
        {expanded && onOpenTask ? (
          <BotSidebarTasks
            workspaceId={item.workspaceId}
            botName={item.profile.displayName}
            tasks={active.items}
            total={active.total}
            activeSessionId={item.workspaceId === openedId ? activeSessionId : null}
            expandedMore={expandedMoreBots[item.workspaceId] === true}
            i18n={i18n}
            onOpenTask={onOpenTask}
            onToggleMore={(wsId) => onToggleMoreTasks?.(wsId)}
          />
        ) : null}
      </div>
    );
  };
  const pinned = items.find(item => item.workspaceId === pinnedId);
  const projects = pinned ? items.filter(item => item !== pinned) : items;
  return (
    <div
      id="bot-list"
      ref={container}
      className="bot-list"
      onFocus={() => { focusWithin.current = true; }}
      onBlur={event => { if (!event.currentTarget.contains(event.relatedTarget)) focusWithin.current = false; }}
      tabIndex={0}
      onKeyDown={(event) => {
        if (roster && event.currentTarget !== event.target) return;
        if ((event.target as HTMLElement).closest('.bot-list-project-entry') || event.isDefaultPrevented() || event.nativeEvent.isComposing || event.altKey || event.ctrlKey || event.metaKey) return;
        if ((event.key === 'ArrowRight' || event.key === 'ArrowLeft') && highlightedId && onToggleExpand) {
          const isOpen = expandedBots[highlightedId] === true;
          if ((event.key === 'ArrowRight' && !isOpen) || (event.key === 'ArrowLeft' && isOpen)) {
            event.preventDefault();
            onToggleExpand(highlightedId);
            return;
          }
        }
        const action = botListKey(items.map(item => item.workspaceId), highlightedId, event.key);
        if (!action) return;
        event.preventDefault();
        onHighlight(action.id);
        if (action.open) onOpen(action.id);
        document.getElementById(`bot-row-${action.id}`)?.scrollIntoView({ block: 'nearest' });
      }}
      role="listbox"
      aria-label={i18n.t('projectAgent.list.brand')}
      aria-activedescendant={currentHighlight ? `bot-row-${currentHighlight}` : undefined}
    >
      {roster ? <WorkspaceRoster {...roster} bots={items} renderBot={renderGroup} onBot={onOpen} openedId={openedId} pinnedId={pinnedId} zh={i18n.locale.startsWith('zh')}>
        {onCreate ? <button className="bot-list-project-entry ui-button" type="button" onClick={onCreate}>{i18n.t('globalBot.createProject')}</button> : items.length===0 ? <p className="bot-list-empty">{emptyLabel}</p> : null}
      </WorkspaceRoster> : <>{pinned ? <div className="bot-list-pinned">
        {renderGroup(pinned)}
        <div className="bot-list-pinned-divider" aria-hidden="true" />
      </div> : null}
      <div className="bot-list-scroll">
        {projects.map(item => renderGroup(item))}
        {onCreate ? <button className="bot-list-project-entry ui-button" type="button" onClick={onCreate}>
          {i18n.t('globalBot.createProject')}
        </button> : items.length === 0 ? <p className="bot-list-empty">{emptyLabel}</p> : null}
      </div></>}
    </div>
  );
}
