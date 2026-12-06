import type { I18nRuntime } from '@peer-agent/i18n';
import { ReplyContext } from './ReplyContext';
import type { BotReplyRow } from '../state/botReplyContinuity';
import { replyPresenceState } from '../state/replyPresenceState';
import { useTraceClock } from './BotProcess';
import { activityToolProgress } from '../state/replyActivityLabel';
import { traceDuration, liveReplyElapsed } from '../state/replyTraceState';
import { useLiveToolReveal } from './useLiveToolReveal';
import '../styles/bot-reply-presence.css';

/** One status/details entry projects the current reply facts. */
export function ReplyPresence({ reply, i18n, onReload, onOpenDetails }: {
  readonly reply: BotReplyRow; readonly i18n: I18nRuntime;
  readonly onReload: () => void; readonly onOpenDetails?: () => void;
}) {
  const showActiveTool = useLiveToolReveal(reply.activity);
  const state = replyPresenceState(reply, i18n, { showActiveTool, includeProgress: true });
  const now = useTraceClock(state.busy);
  const duration = state.busy ? liveReplyElapsed(reply.activity, now) : undefined;
  const elapsed = duration === undefined ? undefined : traceDuration(duration);
  const { failures } = activityToolProgress(reply.activity);
  const label = state.label && state.busy && failures
    ? `${state.label} · ${i18n.t('projectAgent.trace.issuesCount', { count: failures })}` : state.label;
  return <ReplyContext i18n={i18n} statusLabel={label} busy={state.busy}
    replying={state.replying} elapsed={elapsed}
    onOpenDetails={onOpenDetails} onRefresh={state.refresh ? onReload : undefined} />;
}
