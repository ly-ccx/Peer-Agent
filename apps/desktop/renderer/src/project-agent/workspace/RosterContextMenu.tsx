import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import type { PresenceState } from '@peer-agent/protocol';
import { PeerIcon } from '../../ui/icons';
import {
  teamMenuTitle,
  type RosterMenuActionId,
  type RosterMenuEntry,
  type RosterTeamChoice,
} from './rosterMenuModel';
import { placeCascade, placeFixed, type RosterPoint } from './rosterPopoverPlacement';

export function RosterContextMenu({
  name,
  state,
  stateLabel,
  entries,
  teams,
  avatar,
  anchor,
  zh,
  onClose,
  onAction,
  onMoveTeam,
}: {
  readonly name: string;
  readonly state?: PresenceState;
  readonly stateLabel: string;
  readonly entries: readonly RosterMenuEntry[];
  readonly teams: readonly RosterTeamChoice[];
  readonly avatar: ReactNode;
  readonly anchor: RosterPoint;
  readonly zh: boolean;
  readonly onClose: () => void;
  readonly onAction: (id: RosterMenuActionId) => void;
  readonly onMoveTeam: (teamId: string | null) => void;
}) {
  const panel = useRef<HTMLDivElement>(null);
  const submenu = useRef<HTMLDivElement>(null);
  const focused = useRef(false);
  const close = useRef(onClose);
  const [subOpen, setSubOpen] = useState(false);
  const subOpenRef = useRef(false);
  close.current = onClose;
  subOpenRef.current = subOpen;

  useLayoutEffect(() => {
    const node = panel.current;
    if (!node) return;
    const place = () => {
      const next = placeFixed(anchor, node.getBoundingClientRect(), { width: window.innerWidth, height: window.innerHeight });
      node.style.left = `${next.left}px`;
      node.style.top = `${next.top}px`;
      const sub = submenu.current;
      const trigger = node.querySelector<HTMLElement>('[data-action="move-team"]');
      if (!sub || !trigger) return;
      const placed = placeCascade(
        node.getBoundingClientRect(),
        trigger.getBoundingClientRect().top,
        sub.getBoundingClientRect(),
        { width: window.innerWidth, height: window.innerHeight },
      );
      sub.style.left = `${placed.left}px`;
      sub.style.top = `${placed.top}px`;
    };
    place();
    const observer = new ResizeObserver(place);
    observer.observe(node);
    if (submenu.current) observer.observe(submenu.current);
    window.addEventListener('resize', place);
    if (!focused.current) {
      focused.current = true;
      node.querySelector<HTMLButtonElement>('[role="menuitem"]:enabled')?.focus({ preventScroll: true });
    }
    return () => {
      observer.disconnect();
      window.removeEventListener('resize', place);
    };
  }, [anchor, subOpen, entries]);

  useEffect(() => {
    const buttons = (surface: ParentNode | null) => (
      surface ? Array.from(surface.querySelectorAll<HTMLButtonElement>(':scope > [role="menuitem"]:enabled')) : []
    );
    const onKey = (event: KeyboardEvent) => {
      const main = panel.current;
      const sub = submenu.current;
      const inSub = Boolean(sub?.contains(document.activeElement));
      if (event.key === 'Escape') {
        event.preventDefault();
        event.stopImmediatePropagation();
        if (subOpenRef.current) {
          setSubOpen(false);
          main?.querySelector<HTMLButtonElement>('[data-action="move-team"]')?.focus();
          return;
        }
        close.current();
        return;
      }
      if (event.key === 'ArrowRight' && document.activeElement instanceof HTMLButtonElement
        && document.activeElement.dataset.action === 'move-team') {
        event.preventDefault();
        setSubOpen(true);
        requestAnimationFrame(() => submenu.current?.querySelector<HTMLButtonElement>('[role="menuitem"]:enabled')?.focus());
        return;
      }
      if (event.key === 'ArrowLeft' && inSub) {
        event.preventDefault();
        setSubOpen(false);
        main?.querySelector<HTMLButtonElement>('[data-action="move-team"]')?.focus();
        return;
      }
      if (!['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(event.key)) return;
      const items = buttons(inSub ? sub : main);
      if (!items.length) return;
      event.preventDefault();
      const current = items.indexOf(document.activeElement as HTMLButtonElement);
      const next = event.key === 'Home' ? 0
        : event.key === 'End' ? items.length - 1
        : (current + (event.key === 'ArrowDown' ? 1 : -1) + items.length) % items.length;
      items[next]?.focus();
    };
    const onPointer = (event: PointerEvent) => {
      if (event.button !== 0) return;
      if (!(event.target instanceof Node)) return;
      if (panel.current?.contains(event.target) || submenu.current?.contains(event.target)) return;
      close.current();
    };
    document.addEventListener('keydown', onKey);
    document.addEventListener('pointerdown', onPointer, true);
    return () => {
      document.removeEventListener('keydown', onKey);
      document.removeEventListener('pointerdown', onPointer, true);
    };
  }, []);

  const openSub = (focus: boolean) => {
    setSubOpen(true);
    if (focus) requestAnimationFrame(() => submenu.current?.querySelector<HTMLButtonElement>('[role="menuitem"]:enabled')?.focus());
  };

  return (
    <>
      <div
        ref={panel}
        className="ws-pop roster-menu"
        role="menu"
        aria-label={name}
        style={{ left: anchor.x, top: anchor.y }}
        onContextMenu={(event) => event.preventDefault()}
      >
        <div className="roster-menu-head">
          {avatar}
          <span className="roster-menu-name">{name}</span>
          <span className="roster-menu-state">
            <span className="roster-status-dot" data-state={state} />
            {stateLabel}
          </span>
        </div>
        <div className="roster-menu-sep" />
        {entries.map((entry, index) => entry.kind === 'separator' ? (
          <div className="roster-menu-sep" key={`sep-${index}`} />
        ) : (
          <button
            key={entry.id}
            type="button"
            role="menuitem"
            data-action={entry.id}
            disabled={entry.disabled}
            className={entry.danger ? 'is-danger' : entry.id === 'move-team' && subOpen ? 'is-sub-open' : undefined}
            aria-haspopup={entry.cascade ? 'menu' : undefined}
            aria-expanded={entry.cascade ? subOpen : undefined}
            onPointerEnter={() => {
              if (entry.id === 'move-team') openSub(false);
              else setSubOpen(false);
            }}
            onClick={() => {
              if (entry.disabled) return;
              if (entry.id === 'move-team') openSub(true);
              else onAction(entry.id);
            }}
          >
            <PeerIcon name={entry.icon} size={15} />
            <span className="roster-menu-label">{entry.label}</span>
            {entry.cascade ? (
              <span className="roster-menu-tail">
                {entry.tail ? <span>{entry.tail}</span> : null}
                <PeerIcon name="chevronRight" size={12} />
              </span>
            ) : null}
          </button>
        ))}
      </div>
      {subOpen ? (
        <div
          ref={submenu}
          className="ws-pop roster-menu roster-submenu"
          role="menu"
          aria-label={teamMenuTitle(zh)}
          style={{ left: anchor.x, top: anchor.y }}
          onContextMenu={(event) => event.preventDefault()}
        >
          <div className="roster-submenu-title">{teamMenuTitle(zh)}</div>
          {teams.filter((choice) => choice.id !== null).map((choice) => (
            <button
              key={choice.id}
              type="button"
              role="menuitem"
              data-team={choice.id ?? ''}
              onClick={() => onMoveTeam(choice.id)}
            >
              <PeerIcon className="roster-menu-check" data-on={choice.selected ? 'true' : 'false'} name="check" size={14} />
              <span className="roster-menu-label">{choice.label}</span>
            </button>
          ))}
          <div className="roster-menu-sep" />
          {teams.filter((choice) => choice.id === null).map((choice) => (
            <button key="none" type="button" role="menuitem" data-team="" onClick={() => onMoveTeam(null)}>
              <PeerIcon className="roster-menu-check" data-on={choice.selected ? 'true' : 'false'} name="check" size={14} />
              <span className="roster-menu-label">{choice.label}</span>
            </button>
          ))}
        </div>
      ) : null}
    </>
  );
}
