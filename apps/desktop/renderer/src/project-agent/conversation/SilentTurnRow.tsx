import { useContext } from 'react';
import type { QuietTimelineItem } from '@peer-agent/protocol';
import { PeerIcon } from '../../ui/icons';
import { QuietContext, type RailProps } from './QuietEventRow';
import { BotAvatar } from '../BotAvatar';
import { quietDuration } from '../state/quietFeedGrouping';
export function SilentTurnRow({
  item,
  avatar,
  label,
  workspaceId,
  i18n,
  beforeProcessToggle,
}: RailProps & { item: QuietTimelineItem }) {
  const { state, dispatch, open } = useContext(QuietContext)!;
  const expanded = state.expandedSilentTurns.has(item.id);
  if (item.payload.kind !== 'silent_turn') return null;
  const { commandCount, toolCount, durationMs } = item.payload.summary;
  return (
    <div>
      <button
        type="button"
        className="quiet-row quiet-turn"
        aria-expanded={expanded}
        onClick={() => {
          beforeProcessToggle();
          dispatch({ type: 'turn', id: item.id });
        }}
      >
        <BotAvatar {...{ avatar, label, workspaceId }} />
        {quietDuration(durationMs, i18n)}
        <PeerIcon name={expanded ? 'chevronDown' : 'chevronRight'} size={12} />
      </button>
      {expanded && (
        <button
          type="button"
          className="quiet-row quiet-steps"
          aria-current={state.activeQuietInspect?.itemId === item.id}
          onClick={(e) => open(item.inspectTarget, e.currentTarget, item.id)}
        >
          <PeerIcon name="terminal" size={14} />
          {i18n.t(commandCount ? 'projectAgent.quiet.commands' : 'projectAgent.quiet.checks', {
            count: commandCount || toolCount,
          })}
          <PeerIcon name="check" size={12} />
          <PeerIcon name="chevronRight" size={12} />
        </button>
      )}
    </div>
  );
}
