import type { I18nRuntime } from '@peer-agent/i18n';
import { ReplyContext } from './ReplyContext';
import type { BotReplyRow } from '../state/botReplyContinuity';
import { replyPresenceState } from '../state/replyPresenceState';
import { useTraceClock } from './BotProcess';
import { traceClock, traceNumber } from '../state/replyTraceFacts';
import { traceDuration } from '../state/replyTraceState';
import { activeToolSegment } from '../state/liveReplyStatusState';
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
  const current = showActiveTool ? activeToolSegment(reply.activity) : undefined;
  const toolStarted = current?.status === 'running' ? traceNumber(current.startedAtMs) ?? traceClock(current.startedAt) : undefined;
  const started = toolStarted ?? traceClock(reply.activity?.startedAt);
  const elapsed = state.busy && started !== undefined && now >= started ? traceDuration(now - started) : undefined;
  return <ReplyContext i18n={i18n} statusLabel={state.label} busy={state.busy}
    replying={state.replying} elapsed={elapsed}
    onOpenDetails={onOpenDetails} onRefresh={state.refresh ? onReload : undefined} />;
}
