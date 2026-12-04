import { useDesktopI18n } from '../../app/I18nContext';
import { PeerIcon } from '../../ui/icons';
import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { createPortal } from 'react-dom';
import { isGlobalBotProfile, type BotListItem, type GroupChatView } from '@peer-agent/protocol';
import type { Directory } from './workspaceDirectory';
import { updateGlobalBotPreference } from '../state/globalBotPreferences';
import { GroupRowSummary, RosterActivity } from './RosterActivity';
import { movePin, parsePins, PIN_ORDER_KEY, visiblePins } from './pinOrder';
import { WorkspaceAvatar } from './WorkspaceAvatar';
import { BotSidebarTasks } from '../BotSidebarTasks';
import { BotAttentionBadge } from '../BotAttentionBadge';
import { SidebarSubtaskDisclosure } from '../SidebarSubtaskDisclosure';
import { PinnedSubtaskSummary, PinnedSubtaskTray, type SidebarSubtaskGroup } from './PinnedSidebarSubtasks';

export interface WorkspaceRosterProps {
  directory: Directory;
  catalog: readonly BotListItem[];
  groupId: string | null;
  onGroup: (id: string) => void;
  onCreateGroup: () => void;
}
interface Entry {
  key: string;
  name: string;
  group?: GroupChatView;
  bot?: BotListItem;
}
const states = {
  idle: ['空闲', 'Idle'],
  working: ['正在工作', 'Working'],
  blocked: ['已受阻', 'Blocked'],
  needs_you: ['等你确认', 'Needs you'],
  done_recent: ['刚完成', 'Just finished'],
};
const mime = 'application/x-peer-workspace-entry';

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
  const [popup, setPopup] = useState<{ key: string; menu: boolean; x: number; y: number }>();
  const panel = useRef<HTMLDivElement>(null);
  const opener = useRef<HTMLElement | null>(null);
  const delay = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const clear = () => {
    clearTimeout(delay.current);
    setPopup(undefined);
  };
  useEffect(() => {
    // A closed or removed task source should require a fresh disclosure.
    if (trayKey && !trayTasks) setTrayKey(null);
  }, [trayKey, trayTasks]);
  const toggleTray = (key: string) => {
    clear();
    setTrayKey(current => current === key ? null : key);
  };
  useLayoutEffect(() => {
    const node = panel.current;
    if (!node || !popup) return;
    const position = () => {
      const rect = node.getBoundingClientRect();
      node.style.left = Math.max(8, Math.min(innerWidth - rect.width - 8, popup.x)) + 'px';
      node.style.top = Math.max(8, Math.min(innerHeight - rect.height - 8, popup.y)) + 'px';
    };
    position();
    if (popup.menu) node.querySelector<HTMLButtonElement>('[role="menuitem"]')?.focus({ preventScroll: true });
    const observer = new ResizeObserver(position);
    observer.observe(node);
    const outside = (e: PointerEvent) => { if (e.target instanceof Node && !node.contains(e.target)) clear(); };
    const escape = (e: KeyboardEvent) => {
      if (e.key === 'Escape') { clear(); if (popup.menu) opener.current?.focus({ preventScroll: true }); }
    };
    document.addEventListener('pointerdown', outside, true);
    document.addEventListener('keydown', escape);
    window.addEventListener('resize', position);
    const scroll = () => { if (!popup.menu) clear(); };
    window.addEventListener('scroll', scroll, true);
    return () => {
      observer.disconnect();
      document.removeEventListener('pointerdown', outside, true);
      document.removeEventListener('keydown', escape);
      window.removeEventListener('resize', position);
      window.removeEventListener('scroll', scroll, true);
    };
  }, [popup]);
  useEffect(() => () => clearTimeout(delay.current), []);
  const pop = (element: HTMLElement, key: string, menu: boolean, subtaskPeek = false) => {
    clearTimeout(delay.current);
    const rect = element.getBoundingClientRect();
    const side = subtaskPeek ? element.closest('.ws-roster')?.getBoundingClientRect().right : undefined;
    const show = () =>
      setPopup({
        key,
        menu,
        x: (side ?? rect.right) + 6,
        y: rect.top,
      });
    if (menu) { opener.current = element; show(); }
    else delay.current = setTimeout(show, 200);
  };
  const laterClose = () => {
    clearTimeout(delay.current);
    delay.current = setTimeout(clear, 120);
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
      const next = pin ? movePin(current, key, before) : current.filter(id=>id!==key);
      localStorage.setItem(PIN_ORDER_KEY, JSON.stringify(next));
      setOrder(next);
      if (key === globalId && pin !== !!pinnedId) void updateGlobalBotPreference('pinned', pin);
      setError('');
    } catch (e) {
      setError(String(e));
    }
    clear();
  };
  const open = (entry: Entry) => {
    clear();
    if (entry.group) onGroup(entry.group.meta.id);
    else if (entry.bot) onBot(entry.bot.workspaceId);
  };
  const snapshot = (entry: Entry) => directory.states?.get(entry.key);
  const label = (entry: Entry) => {
    const state = snapshot(entry)?.state;
    return state ? states[state][zh ? 0 : 1] : zh ? '正在连接' : 'Connecting';
  };
  const avatar = (entry: Entry, tile = false) => (
    <WorkspaceAvatar members={entry.bot ? [entry.bot] : catalog} group={entry.group} tile={tile} />
  );
  const point = (entry: Entry) => (
    <span className="ws-point" data-state={snapshot(entry)?.state} aria-label={label(entry)} />
  );
  const present = (entry: Entry, tile = false) => {
    const selected = entry.group
      ? groupId === entry.group.meta.id
      : !groupId && entry.bot?.workspaceId === openedId;
    const tasks = tile && entry.bot && pins.includes(entry.key) ? taskGroups.get(entry.bot.workspaceId) : undefined;
    const peek = (element: HTMLElement) => {
      if (!drag && !popup?.menu && !(tasks && trayKey === entry.key)) pop(element, entry.key, false, Boolean(tasks));
    };
    const disclosure = entry.bot && tasks && (
      <SidebarSubtaskDisclosure workspaceId={entry.bot.workspaceId} name={entry.name} activity={tasks}
        kind={single ? 'hero' : 'corner'} expanded={trayKey === entry.key} i18n={tasks.i18n}
        onToggle={() => toggleTray(entry.key)} />
    );
    return (
      <div
        key={entry.key}
        id={tile && entry.bot ? 'bot-row-'+entry.bot.workspaceId : undefined}
        data-entry={entry.key}
        className={tile ? 'ws-pin' : 'ws-list-entry'}
        data-selected={selected}
        draggable
        tabIndex={0}
        role={tile || entry.group ? 'option' : 'group'}
        aria-selected={tile || entry.group ? selected : undefined}
        aria-label={(tile && entry.key === globalId ? i18n.t('globalBot.row.pinned', { name: entry.name }) : entry.name) + ' · ' + label(entry)}
        onClick={tile || entry.group ? () => open(entry) : undefined}
        onKeyDown={(event) => {
          if (event.target !== event.currentTarget) return;
          if (event.key === 'ContextMenu' || (event.shiftKey && event.key === 'F10')) {
            event.preventDefault();
            pop(event.currentTarget, entry.key, true);
          }
          if (event.key === 'Enter' || event.key === ' ') {
            event.preventDefault();
            event.stopPropagation();
            open(entry);
          }
        }}
        onContextMenu={(event) => {
          event.preventDefault();
          pop(event.currentTarget, entry.key, true);
        }}
        onPointerEnter={event => peek(event.currentTarget)}
        onPointerLeave={() => {
          if (!popup?.menu) laterClose();
        }}
        onFocus={event => {
          if (event.currentTarget === event.target) peek(event.currentTarget);
        }}
        onBlur={() => {
          if (!popup?.menu) clear();
        }}
        onDragStart={(event) => {
          event.dataTransfer.setData(mime, entry.key);
          event.dataTransfer.effectAllowed = 'move';
          setDrag(entry.key);
          clear();
        }}
        onDragEnd={() => {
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
  const active = entries.find((entry) => entry.key === popup?.key);
  const pinned = active && pins.includes(active.key);
  const peekTasks = popup && !popup.menu && pinned && active.bot ? taskGroups.get(active.bot.workspaceId) : undefined;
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
                onClick={() => void directory.toggle(team).catch((e) => setError(String(e)))}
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
      {popup &&
        active &&
        !(peekTasks && trayKey === active.key) &&
        createPortal(
          <div
            ref={panel}
            className={peekTasks ? 'ws-pop ws-subtask-peek' : 'ws-pop'}
            aria-label={active.name}
            onKeyDown={event => {
              if (!popup.menu || !['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(event.key)) return;
              const buttons = Array.from(event.currentTarget.querySelectorAll<HTMLButtonElement>('[role="menuitem"]:enabled'));
              const current = buttons.indexOf(document.activeElement as HTMLButtonElement);
              const next = event.key === 'Home' ? 0 : event.key === 'End' ? buttons.length - 1
                : (current + (event.key === 'ArrowDown' ? 1 : -1) + buttons.length) % buttons.length;
              event.preventDefault(); buttons[next]?.focus();
            }}
            style={{ left: popup.x, top: popup.y }}
            role={popup.menu ? 'menu' : 'tooltip'}
            onPointerEnter={() => clearTimeout(delay.current)}
            onPointerLeave={popup.menu ? undefined : laterClose}
          >
            {peekTasks ? (
              <>
                <div className="ws-subtask-peek-title">{active.name}</div>
                <BotSidebarTasks {...peekTasks} expandedMore={false} onOpenTask={undefined} onToggleMore={undefined} />
              </>
            ) : (
              <>
                <button role={popup.menu ? 'menuitem' : undefined} className="ws-preview" onClick={() => open(active)}>
                  {avatar(active)}
                  <b>{active.name}</b>
                  <small>{label(active)}</small>
                </button>
                <RosterActivity bot={active.bot} presence={snapshot(active)} zh={zh} />
                <time>{snapshot(active)?.updatedAt && new Date(snapshot(active)!.updatedAt).toLocaleString()}</time>
              </>
            )}
            {popup.menu && (
              <div className="ws-actions">
                <button role="menuitem" onClick={() => save(active.key, !pinned)}>
                  {pinned ? (zh ? '取消置顶' : 'Unpin') : zh ? '置顶到顶部大头像区' : 'Pin to top'}
                </button>
                {pinned && (
                  <>
                    <button role="menuitem"
                      disabled={pins.indexOf(active.key) < 1}
                      onClick={() => save(active.key, true, pins[pins.indexOf(active.key) - 1])}
                    >
                      {zh ? '前移' : 'Earlier'}
                    </button>
                    <button role="menuitem"
                      disabled={pins.at(-1) === active.key}
                      onClick={() => save(active.key, true, pins[pins.indexOf(active.key) + 2] ?? null)}
                    >
                      {zh ? '后移' : 'Later'}
                    </button>
                  </>
                )}
              </div>
            )}
          </div>,
          document.body,
        )}
    </div>
  );
}
