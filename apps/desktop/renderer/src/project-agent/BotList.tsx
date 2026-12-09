import { WorkspaceRoster, type WorkspaceRosterProps } from './workspace/WorkspaceRoster';
import { useLayoutEffect, useRef } from 'react';
import type { BotListItem } from '@peer-agent/protocol';
import type { I18nRuntime } from '@peer-agent/i18n';
import { formatBotListTime } from './state/botListState';
import { botListKey } from './state/botListKeyboard';
import { BotRow } from './BotRow';
import { BotSidebarTasks } from './BotSidebarTasks';
import { sidebarSubtaskRegionId } from './SidebarSubtaskDisclosure';
import { sidebarSubtaskActivity } from './state/sidebarSubtasks';
import type { SidebarSubtaskGroup } from './workspace/PinnedSidebarSubtasks';
import './styles/sidebar-subtasks.css';
import type { BotAvatarMood } from './state/botAvatarState';
import type { DrawerSession } from './state/drawerState';
import { sidebarActiveSessionsOf } from './state/botNavigationState';

interface BotListProps {
  readonly roster: WorkspaceRosterProps;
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

  const taskGroups = new Map<string, SidebarSubtaskGroup>();
  if (onOpenTask) for (const item of items) {
    const workspaceId = item.workspaceId;
    const selected = workspaceId === openedId;
    const { items: tasks, total } = sidebarActiveSessionsOf(item, selected ? openedLiveSessions : null);
    if (tasks.length === 0) continue;
    const pendingDecisions = Math.max(item.state.needsYou, roster.directory.states?.get(`bot:${workspaceId}`)?.pendingApprovalCount ?? 0);
    const activity = sidebarSubtaskActivity(tasks, pendingDecisions, i18n);
    taskGroups.set(workspaceId, {
      ...activity,
      title: tasks[0].title,
      workspaceId,
      botName: item.profile.displayName,
      tasks,
      total,
      activeSessionId: selected ? activeSessionId : null,
      expandedMore: expandedMoreBots[workspaceId] === true,
      i18n,
      onOpenTask,
      onToggleMore: onToggleMoreTasks,
    });
  }

  const renderGroup = (item: BotListItem, presence: React.ReactNode) => {
    const workspaceId = item.workspaceId;
    const tasks = taskGroups.get(workspaceId);
    const expanded = Boolean(tasks && expandedBots[workspaceId]);
    return (
      <div className="bot-group">
        <BotRow
          item={item}
          avatarMood={avatarMoods?.get(workspaceId)}
          presence={presence}
          pinned={workspaceId === pinnedId}
          highlighted={workspaceId === highlightedId}
          opened={workspaceId === openedId && !activeSessionId}
          subtasks={onToggleExpand ? tasks : undefined}
          expanded={expanded}
          timeLabel={formatBotListTime(item.lastActiveAt, now)}
          i18n={i18n}
          onOpen={onOpen}
          onAttention={onAttention}
          onToggleExpand={onToggleExpand}
        />
        {expanded && tasks && (
          <div className="bot-subtask-tree">
            <BotSidebarTasks {...tasks} id={sidebarSubtaskRegionId(workspaceId)} />
          </div>
        )}
      </div>
    );
  };
  return (
    <div
      id="bot-list"
      ref={container}
      className="bot-list"
      onFocus={() => { focusWithin.current = true; }}
      onBlur={event => { if (!event.currentTarget.contains(event.relatedTarget)) focusWithin.current = false; }}
      tabIndex={0}
      onKeyDown={(event) => {
        if (event.currentTarget !== event.target) return;
        if ((event.target as HTMLElement).closest('.bot-list-project-entry') || event.isDefaultPrevented() || event.nativeEvent.isComposing || event.altKey || event.ctrlKey || event.metaKey) return;
        if ((event.key === 'ArrowRight' || event.key === 'ArrowLeft') && highlightedId) {
          const disclosure = document.getElementById(`bot-row-${highlightedId}`)?.querySelector<HTMLButtonElement>('.bot-subtask-toggle');
          if (disclosure && disclosure.getAttribute('aria-expanded') !== String(event.key === 'ArrowRight')) {
            event.preventDefault();
            disclosure.click();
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
      <WorkspaceRoster {...roster} commands={roster.commands} bots={items} taskGroups={taskGroups} renderBot={renderGroup} onBot={onOpen} onAttention={onAttention} openedId={openedId} pinnedId={pinnedId} zh={i18n.locale.startsWith('zh')}>
        {onCreate ? <button className="bot-list-project-entry ui-button" type="button" onClick={onCreate}>{i18n.t('globalBot.createProject')}</button> : items.length===0 ? <p className="bot-list-empty">{emptyLabel}</p> : null}
      </WorkspaceRoster>
    </div>
  );
}
