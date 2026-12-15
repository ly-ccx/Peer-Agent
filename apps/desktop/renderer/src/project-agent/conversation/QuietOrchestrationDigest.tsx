import { useContext, useId, useState, type KeyboardEvent } from 'react';
import type { QuietTimelineItem, LiveWaitItem } from '@peer-agent/protocol';
import { PeerIcon } from '../../ui/icons';
import {
  quietDuration,
  groupQuietTimeline,
  sliceExpandedDigestItems,
  type QuietTimelineSegment,
} from '../state/quietFeedGrouping';
import { QuietContext, QuietEventRow, QuietIcon, type RailProps } from './QuietEventRow';
import { SilentTurnRow } from './SilentTurnRow';
import { LiveWaitRow } from './LiveWaitRow';

type Segment = Exclude<QuietTimelineSegment, { type: 'visible' }>;
export function quietSlots(input: Parameters<typeof groupQuietTimeline>[0]) {
  const before = new Map<(typeof input.rows)[number], Segment[]>();
  let tail: Segment[] = [];
  for (const segment of groupQuietTimeline(input)) {
    if (segment.type === 'visible') {
      if (tail.length) before.set(segment.row, tail);
      tail = [];
    } else tail.push(segment);
  }
  return { before, tail };
}
function navigate(e: KeyboardEvent) {
  if (!['ArrowUp', 'ArrowDown'].includes(e.key)) return;
  const rows = Array.from(
    e.currentTarget.closest('.bot-thread')?.querySelectorAll<HTMLElement>('.quiet-row') ?? [],
  );
  const next = rows[rows.indexOf(e.target as HTMLElement) + (e.key === 'ArrowUp' ? -1 : 1)];
  if (next) {
    e.preventDefault();
    e.stopPropagation();
    next.focus();
  }
}
export function QuietRail({ segments, ...props }: RailProps & { segments?: Segment[] }) {
  const ctx = useContext(QuietContext);
  if (!ctx || !segments?.length) return null;
  return (
    <div className="quiet-stack" onKeyDown={navigate}>
      {segments.map((segment) => (
        <QuietOrchestrationDigest key={segment.id} segment={segment} {...props} />
      ))}
    </div>
  );
}
function QuietOrchestrationDigest({ segment, ...props }: RailProps & { segment: Segment }) {
  const { state, dispatch } = useContext(QuietContext)!;
  const { i18n, beforeProcessToggle } = props;
  const id = useId();
  const [middle, setMiddle] = useState(false);
  const event = (item: QuietTimelineItem) =>
    item.payload.kind === 'silent_turn' ? (
      <SilentTurnRow key={item.id} item={item} {...props} />
    ) : (
      <QuietEventRow key={item.id} item={item} />
    );
  const live = (wait: LiveWaitItem) => <LiveWaitRow key={wait.waitId} wait={wait} i18n={i18n} />;
  switch (segment.type) {
    case 'quiet_lead_pair':
      return (
        <>
          {event(segment.mail)}
          {event(segment.silentTurn)}
        </>
      );
    case 'quiet_single':
      return event(segment.item);
    case 'quiet_live_waits':
      return segment.waits.map(live);
  }
  const expanded = state.expandedDigests.get(segment.id) ?? false;
  const { head, hiddenCount, tail } = sliceExpandedDigestItems(segment.items, middle);
  const last = segment.items.at(-1)!.payload;
  const headline =
    last.kind === 'silent_turn' ? quietDuration(last.summary.durationMs, i18n) : segment.latestHeadline;
  return (
    <div>
      <button
        type="button"
        className="quiet-row quiet-header"
        aria-controls={id}
        aria-expanded={expanded}
        title={headline}
        onClick={() => {
          beforeProcessToggle();
          dispatch({ type: 'digest', id: segment.id });
        }}
      >
        <span className="quiet-icons">
          {segment.icons.map((item) => (
            <QuietIcon key={item.id} item={item} size={14} />
          ))}
        </span>
        {i18n.t('projectAgent.quiet.updates', { count: segment.items.length })}
        <span className="quiet-note">{headline}</span>
        <PeerIcon name={expanded ? 'chevronDown' : 'chevronRight'} size={12} />
      </button>
      <div id={id} className={expanded ? 'quiet-track' : undefined}>
        {expanded && (
          <>
            {head.map(event)}
            {hiddenCount > 0 && (
              <button
                type="button"
                className="quiet-row"
                onClick={() => {
                  beforeProcessToggle();
                  setMiddle(true);
                }}
              >
                {i18n.t('projectAgent.quiet.middle', { count: hiddenCount })}
              </button>
            )}
            {tail.map(event)}
          </>
        )}
        {segment.activeWaits.map(live)}
      </div>
    </div>
  );
}
