import { useEffect, useLayoutEffect, useRef, type ReactNode } from 'react';
import { isGlobalBotProfile, type BotListItem, type GroupChatView, type PresenceSnapshot, type PresenceState } from '@peer-agent/protocol';
import { PeerIcon } from '../../ui/icons';
import { botAvatarRuntimeProps } from '../botChannelBadge';
import { runtimeBrandLabel } from '../runtimeBrandCatalog';
import { useGroupPreviewLine, useRosterActivityLine } from './RosterActivity';
import { WorkspaceAvatar } from './WorkspaceAvatar';
import { placeFixed } from './rosterPopoverPlacement';
import {
  formatRosterRelativeTime,
  rosterGlobalScopeLabel,
  rosterMemberLabel,
  rosterPeekHint,
  rosterStateLabel,
  stripPreviewMarkdown,
} from './rosterPreviewFormat';

function engineLabel(bot: BotListItem | undefined, group: boolean, zh: boolean): string {
  if (group) return zh ? '多 Bot 群聊' : 'Multi-bot group';
  if (!bot || isGlobalBotProfile(bot.profile)) return 'Peer Core';
  const runtime = botAvatarRuntimeProps(bot.profile, { activeRuntimeBinding: bot.activeRuntimeBinding });
  if (!runtime.runtimeManifestId || runtime.executorKind === 'peer') return 'Peer Core';
  return runtimeBrandLabel(runtime.runtimeManifestId);
}

export function RosterPeekCard({
  name,
  state,
  stateLabel,
  engine,
  relative,
  task,
  summary,
  foot,
  hint,
  avatar,
}: {
  readonly name: string;
  readonly state?: PresenceState;
  readonly stateLabel: string;
  readonly engine: string;
  readonly relative: string;
  readonly task: string;
  readonly summary: string;
  readonly foot: string;
  readonly hint: string;
  readonly avatar: ReactNode;
}) {
  return (
    <>
      <div className="roster-peek-top">
        {avatar}
        <div className="roster-peek-ident">
          <div className="roster-peek-name-row">
            <span className="roster-peek-name">{name}</span>
            <span className="roster-peek-state">
              <span className="roster-status-dot" data-state={state} />
              {stateLabel}
            </span>
          </div>
          <div className="roster-peek-meta">
            <span>{engine}</span>
            {relative ? <span> · {relative}</span> : null}
          </div>
        </div>
      </div>
      {task ? (
        <div className="roster-peek-task">
          <span className="roster-status-dot" data-state={state ?? 'working'} />
          <span>{task}</span>
        </div>
      ) : (
        <p className="roster-peek-summary">{summary}</p>
      )}
      <div className="roster-peek-foot">
        {foot ? (
          <span className="roster-peek-path">
            <PeerIcon name="folder" size={12} />
            <span>{foot}</span>
          </span>
        ) : <span className="roster-peek-path" />}
        <span className="roster-peek-hint">{hint}</span>
      </div>
    </>
  );
}

export function RosterPeek({
  name,
  bot,
  group,
  members,
  presence,
  path,
  zh,
  anchor,
  onHold,
  onRelease,
  onDismiss,
}: {
  readonly name: string;
  readonly bot?: BotListItem;
  readonly group?: GroupChatView;
  readonly members: readonly BotListItem[];
  readonly presence?: PresenceSnapshot;
  readonly path?: string | null;
  readonly zh: boolean;
  readonly anchor: { readonly x: number; readonly y: number };
  readonly onHold: () => void;
  readonly onRelease: () => void;
  readonly onDismiss: () => void;
}) {
  const panel = useRef<HTMLDivElement>(null);
  const taskLine = useRosterActivityLine(bot, presence);
  const groupLine = useGroupPreviewLine(group, zh);
  const dismiss = useRef(onDismiss);
  dismiss.current = onDismiss;
  useLayoutEffect(() => {
    const node = panel.current;
    if (!node) return;
    const place = () => {
      const next = placeFixed(anchor, node.getBoundingClientRect(), { width: window.innerWidth, height: window.innerHeight });
      node.style.left = `${next.left}px`;
      node.style.top = `${next.top}px`;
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
  useEffect(() => {
    const onPointer = (event: PointerEvent) => {
      if (event.button !== 0) return;
      if (event.target instanceof Node && panel.current?.contains(event.target)) return;
      dismiss.current();
    };
    document.addEventListener('pointerdown', onPointer, true);
    return () => document.removeEventListener('pointerdown', onPointer, true);
  }, []);
  const relative = formatRosterRelativeTime(presence?.updatedAt || bot?.lastActiveAt || group?.meta.updatedAt || '', Date.now(), zh);
  const summary = group
    ? groupLine
    : stripPreviewMarkdown(bot?.preview ?? '').trim() || (zh ? '还没有消息' : 'No messages yet');
  const task = taskLine
    ? presence?.state === 'working'
      ? `${zh ? '正在执行：' : 'Working: '}${taskLine}`
      : taskLine
    : '';
  const foot = group
    ? rosterMemberLabel(group.meta.memberBotIds.length, zh)
    : bot && isGlobalBotProfile(bot.profile)
      ? rosterGlobalScopeLabel(zh)
      : path || '';
  return (
    <div
      ref={panel}
      className="ws-pop roster-peek"
      role="tooltip"
      aria-label={name}
      style={{ left: anchor.x, top: anchor.y }}
      onPointerEnter={onHold}
      onPointerLeave={onRelease}
    >
      <RosterPeekCard
        name={name}
        state={presence?.state}
        stateLabel={rosterStateLabel(presence?.state, zh)}
        engine={engineLabel(bot, Boolean(group), zh)}
        relative={relative}
        task={task}
        summary={summary}
        foot={foot}
        hint={rosterPeekHint(zh)}
        avatar={<WorkspaceAvatar className="roster-peek-avatar" members={members} group={group} />}
      />
    </div>
  );
}
