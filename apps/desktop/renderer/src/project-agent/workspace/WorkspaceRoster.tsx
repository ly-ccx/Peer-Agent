import { useDesktopI18n } from '../../app/I18nContext';
import { PeerIcon } from '../../ui/icons';
import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { createPortal } from 'react-dom';
import { isGlobalBotProfile, type BotListItem, type GroupChatView } from '@peer-agent/protocol';
import type { Directory } from './workspaceDirectory';
import { updateGlobalBotPreference } from '../state/globalBotPreferences';
import { GroupRowSummary } from './RosterActivity';
import { movePin, parsePins, PIN_ORDER_KEY, visiblePins } from './pinOrder';
import { WorkspaceAvatar } from './WorkspaceAvatar';
import { BotSidebarTasks } from '../BotSidebarTasks';
import { BotAttentionBadge } from '../BotAttentionBadge';
import { SidebarSubtaskDisclosure } from '../SidebarSubtaskDisclosure';
import { PinnedSubtaskSummary, PinnedSubtaskTray, type SidebarSubtaskGroup } from './PinnedSidebarSubtasks';
import { RosterContextMenu } from './RosterContextMenu';
import { RosterPeek } from './RosterPeekCard';
import type { RosterCommands } from './rosterCommands';
import {
  availableRosterMenu,
  buildRosterMenu,
  buildTeamMenu,
  rosterDirectoryPlatform,
  type RosterMenuActionId,
} from './rosterMenuModel';
import { rosterStateLabel } from './rosterPreviewFormat';
import '../styles/roster-surfaces.css';

export interface WorkspaceRosterProps {
  directory: Directory;
  catalog: readonly BotListItem[];
  groupId: string | null;
  onGroup: (id: string) => void;
  onCreateGroup: () => void;
  commands?: RosterCommands;
}
interface Entry {
  key: string;
  name: string;
  group?: GroupChatView;
  bot?: BotListItem;
}
interface PopAnchor {
  key: string;
  x: number;
  y: number;
}
const mime = 'application/x-peer-workspace-entry';

function isKeyboardFocusVisible(element: HTMLElement): boolean {
  if (typeof element.matches !== 'function') return true;
  try {
    return element.matches(':focus-visible');
  } catch {
    return true;
  }
}

function rosterFailure(error: unknown, zh: boolean): string {
  const text = error instanceof Error ? error.message : String(error);
  if (text.includes('BOT_TURN_IN_FLIGHT')) {
    return zh ? '这台机器人还在回复，稍后再开新对话。' : 'This bot is still replying. Try a new chat in a moment.';
  }
  return zh ? '这项操作没有完成，请再试一次。' : 'That action did not finish. Try again.';
}

function SubtaskPeek({
  name,
  tasks,
  anchor,
  onHold,
  onRelease,
}: {
  name: string;
  tasks: SidebarSubtaskGroup;
  anchor: PopAnchor;
  onHold: () => void;
  onRelease: () => void;
}) {
  const panel = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const node = panel.current;
    if (!node) return;
    const place = () => {
      const rect = node.getBoundingClientRect();
      node.style.left = `${Math.max(8, Math.min(window.innerWidth - rect.width - 8, anchor.x))}px`;
      node.style.top = `${Math.max(8, Math.min(window.innerHeight - rect.height - 8, anchor.y))}px`;
    };
    place();
    const observer = new ResizeObserver(place);
    observer.observe(node);
    window.addEventListener('resize', place);
    return () => {
      observer.disconnect();
      window.removeEventListener('resize', place);
    };
  }, [anchor]);
  return (
    <div
      ref={panel}
      className="ws-pop ws-subtask-peek"
      role="tooltip"
      aria-label={name}
      style={{ left: anchor.x, top: anchor.y }}
      onPointerEnter={onHold}
      onPointerLeave={onRelease}
    >
      <div className="ws-subtask-peek-title">{name}</div>
      <BotSidebarTasks {...tasks} expandedMore={false} onOpenTask={undefined} onToggleMore={undefined} />
    </div>
  );
}

export function WorkspaceRoster({
  directory,
  catalog,
  bots,
  renderBot,
  taskGroups,
  groupId,
  onGroup,
  onCreateGroup,
  onBot,
  onAttention,
  openedId,
  pinnedId,
  zh,
  commands,
  children,
}: WorkspaceRosterProps & {
  bots: readonly BotListItem[];
  renderBot: (bot: BotListItem, presence: ReactNode) => ReactNode;
  taskGroups: ReadonlyMap<string, SidebarSubtaskGroup>;
  onBot: (id: string) => void;
  onAttention?: (id: string) => void;
  openedId: string | null;
  pinnedId?: string;
  zh: boolean;
  children: ReactNode;
}) {
  const i18n = useDesktopI18n();
  const [order, setOrder] = useState(() => parsePins(localStorage.getItem(PIN_ORDER_KEY)));
  useEffect(() => {
    const receive = (e: StorageEvent) => {
      if (e.key === PIN_ORDER_KEY) setOrder(parsePins(e.newValue));
    };
    window.addEventListener('storage', receive);
    return () => window.removeEventListener('storage', receive);
  }, []);
  const entries: Entry[] = [
    ...bots.map((bot) => ({ key: 'bot:' + bot.workspaceId, name: bot.profile.displayName, bot })),
    ...(directory.chats.data ?? []).map((group) => ({
      key: 'group:' + group.meta.id,
      name: group.meta.title,
      group,
    })),
  ];
  const global = catalog.find((bot) => isGlobalBotProfile(bot.profile));
  const globalId = global && 'bot:' + global.workspaceId;
  const available = new Set(entries.map((row) => row.key));
  const pins = visiblePins(order, available, globalId, !!pinnedId);
  const [trayKey, setTrayKey] = useState<string | null>(null);
  const trayEntry = entries.find(entry => entry.key === trayKey && pins.includes(entry.key));
  const trayTasks = trayEntry?.bot && taskGroups.get(trayEntry.bot.workspaceId);
  const [drag, setDrag] = useState<string>();
  const [over, setOver] = useState(false);
  const [previewPins, setPreviewPins] = useState<string[]>();
  const dock = over && previewPins ? previewPins : pins;
  const single = dock.length === 1;
  const [collapsed, setCollapsed] = useState(false);
  const [error, setError] = useState('');
  const [notice, setNotice] = useState('');
  const [menu, setMenu] = useState<PopAnchor>();
  const [peek, setPeek] = useState<PopAnchor & { subtask: boolean }>();
  const [pathVersion, setPathVersion] = useState(0);
  const opener = useRef<HTMLElement | null>(null);
  const delay = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const suppressFocusPeek = useRef(false);
  const suppressFocusTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const noticeTimer = useRef<number | undefined>(undefined);
  const menuRef = useRef(menu);
  const dragRef = useRef(drag);
  const commandsRef = useRef(commands);
  const paths = useRef(new Map<string, string | null>());
  menuRef.current = menu;
  dragRef.current = drag;
  commandsRef.current = commands;
  const clearPointerFocusSuppression = () => {
    clearTimeout(suppressFocusTimer.current);
    suppressFocusTimer.current = undefined;
    suppressFocusPeek.current = false;
  };
  const armPointerFocusSuppression = () => {
    clearTimeout(suppressFocusTimer.current);
    suppressFocusPeek.current = true;
    suppressFocusTimer.current = setTimeout(() => {
      suppressFocusTimer.current = undefined;
      suppressFocusPeek.current = false;
    }, 0);
  };
  const clearPeek = () => {
    clearTimeout(delay.current);
    delay.current = undefined;
    setPeek(undefined);
  };
  const clearPopovers = () => {
    clearPeek();
    menuRef.current = undefined;
    setMenu(undefined);
  };
  const closeMenu = () => {
    const restore = opener.current;
    menuRef.current = undefined;
    setMenu(undefined);
    armPointerFocusSuppression();
    restore?.focus({ preventScroll: true });
  };
  useEffect(() => {
    if (trayKey && !trayTasks) setTrayKey(null);
  }, [trayKey, trayTasks]);
  const toggleTray = (key: string) => {
    clearPopovers();
    setTrayKey(current => current === key ? null : key);
  };
  useEffect(() => () => {
    clearTimeout(delay.current);
    clearTimeout(suppressFocusTimer.current);
    window.clearTimeout(noticeTimer.current);
  }, []);
  useEffect(() => {
    clearPeek();
  }, [openedId, groupId]);
  useEffect(() => {
    const close = () => clearPeek();
    window.addEventListener('resize', close);
    return () => window.removeEventListener('resize', close);
  }, []);
  useEffect(() => {
    if (!peek) return;
    const close = () => clearPeek();
    window.addEventListener('scroll', close, true);
    return () => window.removeEventListener('scroll', close, true);
  }, [peek]);
  const anchorOf = (element: HTMLElement, subtask: boolean) => {
    const rect = element.getBoundingClientRect();
    const side = subtask ? element.closest('.ws-roster')?.getBoundingClientRect().right : undefined;
    return { x: (side ?? rect.right) + 6, y: rect.top };
  };
  const openMenu = (element: HTMLElement, key: string) => {
    clearPeek();
    opener.current = element;
    const next = { key, ...anchorOf(element, false) };
    menuRef.current = next;
    setMenu(next);
  };
  const openPeek = (element: HTMLElement, key: string, subtask: boolean) => {
    if (menuRef.current || dragRef.current) return;
    clearTimeout(delay.current);
    const next = { key, ...anchorOf(element, subtask), subtask };
    delay.current = setTimeout(() => {
      delay.current = undefined;
      if (menuRef.current || dragRef.current) return;
      setPeek(next);
    }, 200);
  };
  const laterClose = () => {
    if (menuRef.current) return;
    clearTimeout(delay.current);
    delay.current = setTimeout(() => {
      delay.current = undefined;
      if (!menuRef.current) setPeek(undefined);
    }, 120);
  };
  const holdPeek = () => {
    clearTimeout(delay.current);
    delay.current = undefined;
  };
  const save = (key: string, pin: boolean, before: string | null = null) => {
    if (!available.has(key)) return;
    const valid = new Set([
      ...catalog.map((item) => 'bot:' + item.workspaceId),
      ...(directory.chats.data ?? []).map((item) => 'group:' + item.meta.id),
    ]);
    try {
      const stored = parsePins(localStorage.getItem(PIN_ORDER_KEY));
      const current = directory.chats.data ? stored.filter(id => valid.has(id)) : stored;
      if (globalId && pinnedId && !current.includes(globalId)) current.unshift(globalId);
      const next = pin ? movePin(current, key, before) : current.filter(id => id !== key);
      localStorage.setItem(PIN_ORDER_KEY, JSON.stringify(next));
      setOrder(next);
      if (key === globalId && pin !== !!pinnedId) void updateGlobalBotPreference('pinned', pin);
      setError('');
    } catch (e) {
      setError(rosterFailure(e, zh));
    }
    clearPopovers();
  };
  const open = (entry: Entry) => {
    clearPointerFocusSuppression();
    clearPopovers();
    if (entry.group) onGroup(entry.group.meta.id);
    else if (entry.bot) onBot(entry.bot.workspaceId);
  };
  const snapshot = (entry: Entry) => directory.states?.get(entry.key);
  const label = (entry: Entry) => rosterStateLabel(snapshot(entry)?.state, zh);
  const avatar = (entry: Entry, tile = false, className?: string) => (
    <WorkspaceAvatar className={className} members={entry.bot ? [entry.bot] : catalog} group={entry.group} tile={tile} />
  );
  const point = (entry: Entry) => (
    <span className="ws-point" data-state={snapshot(entry)?.state} aria-label={label(entry)} />
  );
  const menuEntry = entries.find((entry) => entry.key === menu?.key);
  const peekEntry = entries.find((entry) => entry.key === peek?.key);
  const surfaceKey = menu?.key ?? peek?.key;
  const entriesRef = useRef(entries);
  entriesRef.current = entries;
  useEffect(() => {
    const entry = entriesRef.current.find((item) => item.key === surfaceKey);
    const id = entry?.bot && !isGlobalBotProfile(entry.bot.profile) ? entry.bot.workspaceId : undefined;
    if (!id || paths.current.has(id)) return;
    const resolve = commandsRef.current?.resolvePath;
    if (!resolve) {
      paths.current.set(id, null);
      return;
    }
    let cancel = false;
    void resolve(id).then((path) => {
      if (cancel) return;
      paths.current.set(id, path);
      setPathVersion((version) => version + 1);
    }).catch(() => {
      if (cancel) return;
      paths.current.set(id, null);
      setPathVersion((version) => version + 1);
    });
    return () => { cancel = true; };
  }, [surfaceKey]);
  const present = (entry: Entry, tile = false) => {
    const selected = entry.group
      ? groupId === entry.group.meta.id
      : !groupId && entry.bot?.workspaceId === openedId;
    const tasks = tile && entry.bot && pins.includes(entry.key) ? taskGroups.get(entry.bot.workspaceId) : undefined;
    const peekRow = (element: HTMLElement) => {
      if (!dragRef.current && !menuRef.current && !(tasks && trayKey === entry.key)) openPeek(element, entry.key, Boolean(tasks));
    };
    const disclosure = entry.bot && tasks && (
      <SidebarSubtaskDisclosure workspaceId={entry.bot.workspaceId} name={entry.name} activity={tasks}
        kind={single ? 'hero' : 'corner'} expanded={trayKey === entry.key} i18n={tasks.i18n}
        onToggle={() => toggleTray(entry.key)} />
    );
    return (
      <div
        key={entry.key}
        id={tile && entry.bot ? 'bot-row-' + entry.bot.workspaceId : undefined}
        data-entry={entry.key}
        className={tile ? 'ws-pin' : 'ws-list-entry'}
        data-selected={selected}
        draggable
        tabIndex={0}
        role={tile || entry.group ? 'option' : 'group'}
        aria-selected={tile || entry.group ? selected : undefined}
        aria-label={(tile && entry.key === globalId ? i18n.t('globalBot.row.pinned', { name: entry.name }) : entry.name) + ' · ' + label(entry)}
        onPointerDown={(event) => {
          if (event.button !== 0) return;
          armPointerFocusSuppression();
          clearPeek();
        }}
        onClickCapture={() => {
          clearPointerFocusSuppression();
          clearPeek();
        }}
        onClick={tile || entry.group ? () => open(entry) : () => {
          clearPointerFocusSuppression();
          clearPeek();
        }}
        onKeyDown={(event) => {
          clearPointerFocusSuppression();
          if (event.target !== event.currentTarget) return;
          if (event.key === 'ContextMenu' || (event.shiftKey && event.key === 'F10')) {
            event.preventDefault();
            openMenu(event.currentTarget, entry.key);
          }
          if (event.key === 'Enter' || event.key === ' ') {
            event.preventDefault();
            event.stopPropagation();
            open(entry);
          }
        }}
        onContextMenu={(event) => {
          event.preventDefault();
          openMenu(event.currentTarget, entry.key);
        }}
        onPointerEnter={event => peekRow(event.currentTarget)}
        onPointerLeave={() => {
          if (!menuRef.current) laterClose();
        }}
        onFocus={event => {
          if (event.currentTarget !== event.target) return;
          if (suppressFocusPeek.current) {
            clearPointerFocusSuppression();
            return;
          }
          if (isKeyboardFocusVisible(event.currentTarget)) peekRow(event.currentTarget);
        }}
        onBlur={() => {
          if (!menuRef.current) clearPeek();
        }}
        onDragStart={(event) => {
          event.dataTransfer.setData(mime, entry.key);
          event.dataTransfer.effectAllowed = 'move';
          dragRef.current = entry.key;
          setDrag(entry.key);
          clearPopovers();
        }}
        onDragEnd={() => {
          dragRef.current = undefined;
          setDrag(undefined);
          setOver(false);
          setPreviewPins(undefined);
        }}
      >
        {tile ? (
          <>
            <span className="ws-pin-portrait" data-working={Boolean(tasks?.running)}>
              {avatar(entry, true)}
              {entry.key === globalId ? <span className="ws-star"><PeerIcon name="star" size={11} /></span> : point(entry)}
              {entry.bot && <BotAttentionBadge item={entry.bot} i18n={i18n} onAttention={onAttention} />}
              {!single && disclosure}
            </span>
            <span className="ws-pin-name">{entry.name}</span>
            {single && disclosure}
          </>
        ) : entry.bot ? (
          renderBot(entry.bot, point(entry))
        ) : (
          <div className="ws-group-row">
            <span className="ws-pin-portrait">
              {avatar(entry)}
              {point(entry)}
            </span>
            <GroupRowSummary group={entry.group!} zh={zh} />
          </div>
        )}
      </div>
    );
  };
  const listed = entries.filter((entry) => !pins.includes(entry.key));
  const teamMembers = new Set(directory.teams.flatMap((team) => team.memberBotIds));
  const flash = (text: string) => {
    setNotice(text);
    window.clearTimeout(noticeTimer.current);
    noticeTimer.current = window.setTimeout(() => setNotice(''), 1600);
  };
  const run = async (entry: Entry, id: RosterMenuActionId, teamId?: string | null) => {
    const api = commandsRef.current;
    if (!api) return;
    try {
      if (id === 'new-chat') await api.newConversation?.({ bot: entry.bot, group: entry.group });
      else if (id === 'mark-read' && entry.bot) await api.markRead?.(entry.bot.workspaceId);
      else if ((id === 'settings' || id === 'brain') && entry.bot) api.openSettings?.(entry.bot.workspaceId, id === 'brain' ? 'brain' : 'general');
      else if (id === 'move-team' && entry.bot) await api.moveToTeam?.(entry.bot.workspaceId, teamId ?? null);
      else if (id === 'open-folder' && entry.bot) {
        const target = paths.current.get(entry.bot.workspaceId);
        if (target) await api.openDirectory?.(target);
      } else if (id === 'copy-path' && entry.bot) {
        const target = paths.current.get(entry.bot.workspaceId);
        if (!target) return;
        const copied = await api.copyPath?.(target);
        if (copied) flash(zh ? '已复制项目路径' : 'Project path copied');
        else setError(rosterFailure(new Error('copy'), zh));
      } else if (id === 'delete' && entry.bot) await api.deleteBot?.(entry.bot);
      else if (id === 'edit-group' && entry.group) api.editGroup?.(entry.group);
      else if (id === 'archive' && entry.group) await api.archiveGroup?.(entry.group);
    } catch (reason) {
      setError(rosterFailure(reason, zh));
    }
  };
  const menuModel = (entry: Entry) => {
    const pinIndex = pins.indexOf(entry.key);
    const pinned = pinIndex >= 0;
    const globalBot = Boolean(entry.bot && isGlobalBotProfile(entry.bot.profile));
    const projectPath = entry.bot && !globalBot && pathVersion >= 0 ? paths.current.get(entry.bot.workspaceId) : undefined;
    const currentTeam = entry.bot ? directory.teams.find((team) => team.memberBotIds.includes(entry.bot!.workspaceId)) : undefined;
    const platform = rosterDirectoryPlatform(navigator.userAgent, document.documentElement.dataset.os ?? '');
    const offered = new Set<RosterMenuActionId>();
    const api = commands;
    if (api?.newConversation) offered.add('new-chat');
    if (entry.bot && api?.markRead) offered.add('mark-read');
    if (entry.bot && api?.openSettings) {
      offered.add('settings');
      offered.add('brain');
    }
    if (entry.bot && !globalBot && api?.moveToTeam && directory.teams.length > 0) offered.add('move-team');
    if (entry.bot && !globalBot && projectPath && api?.openDirectory) offered.add('open-folder');
    if (entry.bot && !globalBot && projectPath && api?.copyPath) offered.add('copy-path');
    if (entry.bot && !globalBot && api?.deleteBot) offered.add('delete');
    if (entry.group && api?.editGroup) offered.add('edit-group');
    if (entry.group && api?.archiveGroup) offered.add('archive');
    return availableRosterMenu(buildRosterMenu({
      kind: entry.group ? 'group' : 'bot',
      global: globalBot,
      pinned,
      pinIndex,
      pinCount: pins.length,
      unread: entry.bot?.state.unread,
      teamCount: directory.teams.length,
      currentTeamTitle: currentTeam?.title,
      hasPath: Boolean(projectPath),
      platform,
      zh,
    }), offered);
  };
  const invoke = (entry: Entry, id: RosterMenuActionId, teamId?: string | null) => {
    closeMenu();
    if (id === 'toggle-pin') save(entry.key, !pins.includes(entry.key));
    else if (id === 'move-earlier' || id === 'move-later') {
      const index = pins.indexOf(entry.key);
      save(entry.key, true, id === 'move-earlier' ? pins[index - 1] : pins[index + 2] ?? null);
    } else void run(entry, id, teamId);
  };
  const peekTasks = peek?.subtask && peekEntry?.bot ? taskGroups.get(peekEntry.bot.workspaceId) : undefined;
  return (
    <div className="ws-roster">
      <div
        className="ws-pins"
        data-single={single}
        data-over={over}
        onDragOver={(event) => {
          if (!drag) return;
          event.preventDefault();
          setOver(true);
          const tile = (event.target as HTMLElement).closest<HTMLElement>('[data-entry]');
          const target = tile?.dataset.entry;
          if (target === drag) return;
          const bounds = tile?.getBoundingClientRect();
          const without = pins.filter((id) => id !== drag);
          const after = bounds && event.clientX > bounds.left + bounds.width / 2;
          const before = target && after ? without[without.indexOf(target) + 1] : target;
          setPreviewPins(movePin(pins, drag, before ?? null));
        }}
        onDragLeave={(event) => {
          if (!event.currentTarget.contains(event.relatedTarget as Node | null)) setOver(false);
        }}
        onDrop={(event) => {
          event.preventDefault();
          const key = event.dataTransfer.getData(mime);
          const target = (event.target as HTMLElement).closest<HTMLElement>('[data-entry]')?.dataset.entry;
          const before = previewPins ? previewPins[previewPins.indexOf(key) + 1] : target;
          save(key, true, before ?? null);
          setOver(false);
          setDrag(undefined);
          setPreviewPins(undefined);
        }}
      >
        {dock
          .map((key) => entries.find((e) => e.key === key))
          .filter((e) => !!e)
          .map((e) => present(e, true))}
      </div>
      {trayEntry && trayTasks ? (
        <PinnedSubtaskTray group={trayTasks} avatar={!single && avatar(trayEntry)} onClose={() => toggleTray(trayEntry.key)} />
      ) : pins.length > 1 && (
        <PinnedSubtaskSummary groups={pins.flatMap(key => key.startsWith('bot:') ? taskGroups.get(key.slice('bot:'.length)) ?? [] : [])}
          onOpen={workspaceId => toggleTray(`bot:${workspaceId}`)} />
      )}
      <div
        className="ws-lists"
        onDragOver={(e) => {
          if (drag && pins.includes(drag)) e.preventDefault();
        }}
        onDrop={(e) => {
          e.preventDefault();
          save(e.dataTransfer.getData(mime), false);
          setDrag(undefined);
          setPreviewPins(undefined);
        }}
      >
        {directory.teams.map((team) => {
          const members = listed.filter((entry) => entry.bot && team.memberBotIds.includes(entry.bot.workspaceId));
          if (!members.length) return null;
          return (
            <section key={team.id}>
              <button
                className="ws-team"
                aria-expanded={!team.collapsed}
                onClick={() => void directory.toggle(team).catch((e) => setError(rosterFailure(e, zh)))}
              >
                <PeerIcon name={team.collapsed ? 'chevronRight' : 'chevronDown'} size={12} /> {team.title} (
                {members.length})
              </button>
              {!team.collapsed && members.map((e) => present(e))}
            </section>
          );
        })}
        {listed.filter((entry) => entry.bot && !teamMembers.has(entry.bot.workspaceId)).map((e) => present(e))}
        <header className="ws-group-head">
          <button className="ws-team" aria-expanded={!collapsed} onClick={() => setCollapsed(!collapsed)}>
            <PeerIcon name={collapsed ? 'chevronRight' : 'chevronDown'} size={12} /> {zh ? '群聊' : 'Group chats'}
          </button>
          <button aria-label={zh ? '新建群聊' : 'Create group chat'} onClick={onCreateGroup}>
            <PeerIcon name="plus" size={14} />
          </button>
        </header>
        {!collapsed && listed.filter((e) => e.group).map((e) => present(e))}
        {children}
        {error && <p role="alert">{error}</p>}
      </div>
      {menu && menuEntry && createPortal(
        <RosterContextMenu
          name={menuEntry.name}
          state={snapshot(menuEntry)?.state}
          stateLabel={label(menuEntry)}
          entries={menuModel(menuEntry)}
          teams={buildTeamMenu(directory.teams.map((team) => ({ id: team.id, title: team.title })),
            directory.teams.find((team) => menuEntry.bot && team.memberBotIds.includes(menuEntry.bot.workspaceId))?.id ?? null, zh)}
          avatar={avatar(menuEntry, false, 'roster-menu-avatar')}
          anchor={menu}
          zh={zh}
          onClose={closeMenu}
          onAction={(id) => invoke(menuEntry, id)}
          onMoveTeam={(teamId) => invoke(menuEntry, 'move-team', teamId)}
        />,
        document.body,
      )}
      {peek && peekEntry && createPortal(peekTasks && trayKey !== peekEntry.key ? (
        <SubtaskPeek name={peekEntry.name} tasks={peekTasks} anchor={peek} onHold={holdPeek} onRelease={laterClose} />
      ) : (
        <RosterPeek
          name={peekEntry.name}
          bot={peekEntry.bot}
          group={peekEntry.group}
          members={peekEntry.bot ? [peekEntry.bot] : catalog}
          presence={snapshot(peekEntry)}
          path={peekEntry.bot ? paths.current.get(peekEntry.bot.workspaceId) : undefined}
          zh={zh}
          anchor={peek}
          onHold={holdPeek}
          onRelease={laterClose}
          onDismiss={clearPeek}
        />
      ), document.body)}
      {notice && createPortal(<div className="roster-notice" role="status"><PeerIcon name="check" size={14} />{notice}</div>, document.body)}
    </div>
  );
}
