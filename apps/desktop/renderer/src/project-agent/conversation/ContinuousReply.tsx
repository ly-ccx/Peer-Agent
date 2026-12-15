import { ReplyEntities } from './QuietEventRow';
import { GlobalConciergeTurn } from './GlobalConciergeTurn';
import { ReplyResourceContext } from './ReplyResourceContext';
import { referencesForReplyParagraph } from '../state/botResourceReference';
import { useRef } from 'react';
import { useStreamingMarkdownSlot } from '../../chat/state/useStreamingMarkdownSlot';
import { parseQuietReply, type InputDraftTaskRef } from '@peer-agent/protocol';
import type { I18nRuntime } from '@peer-agent/i18n';
import { MarkdownMessage } from '../../chat/components/markdown/MarkdownMessage';
import { stripHistoricalLocalRecordForDisplay } from '../../chat/state/historicalLocalRecord';
import type { BotReplyRow } from '../state/botReplyContinuity';
import { isActivityRunning } from '../state/botActivityState';
import { BotSelectionQuote } from './BotSelectionQuote';
import { CardView } from './CardView';
import { ReplyAnchors } from './ReplyAnchors';
import type { ReplyAnchor } from '../state/replyReferenceState';
import { LearnedMemoryChip } from './ReplyContext';
import { ReplyPresence } from './ReplyPresence';
import { MessageActionBar, replyDetailsSummary } from './MessageActionBar';
import { ReplyThreadBar } from './ReplyThreadBar';
import { ReplyTaskReferences } from './ReplyTaskReferences';
import type { BotReplyThreadSummary } from '../state/replyThreadState';
import { traceFooter, traceDuration } from '../state/replyTraceState';
import { PeerIcon } from '../../ui/icons';
import { InlineInteractiveReplies } from './InlineInteractiveReplies';
import { PageArtifactCards, pageArtifactsFrom } from './PageArtifactCards';
import type { BotWorkIndex, BotWorkRow } from '../state/botWorkState';
import type { BotChatMessage } from '../state/botConversationState';

/** The inline trace row is already the details control. An empty failure card must not add a second info icon. */
function actionDetails(
  content: string,
  trace: ReturnType<typeof traceFooter>,
  openDetails: (() => void) | undefined,
  message: BotChatMessage,
  locale: string,
  expanded: boolean,
) {
  const hasText = Boolean(content.trim());
  if (!openDetails || (!hasText && trace)) return undefined;
  return {
    summary: trace ? '' : replyDetailsSummary(message, locale),
    compact: Boolean(trace),
    expanded,
    onToggle: openDetails,
  };
}

/** One DOM carrier from receipt to delivery, including yields, recovery and terminal cards. */
export function ContinuousReply({ actionsReady, workspaceId, reply, referenceIds, anchors, highlighted, i18n, onJump, onQuote, onReload, onOpenDetails, onOpenPage, detailsExpanded = false, replyThread, replyThreadExpanded = false, onOpenReplyThread, latest = false, workIndex, taskRows, onOpenWork, onCiteToBot, beforeProcessToggle }: {
  readonly actionsReady?: boolean;
  readonly latest?: boolean;
  readonly detailsExpanded?: boolean;
  readonly replyThread?: BotReplyThreadSummary;
  readonly replyThreadExpanded?: boolean;
  readonly onOpenReplyThread?: (messageId: string) => void;
  readonly beforeProcessToggle?: () => void;
  readonly workspaceId: string; readonly reply: BotReplyRow; readonly referenceIds: readonly string[];
  readonly anchors: ReadonlyMap<string, ReplyAnchor>; readonly highlighted: boolean; readonly i18n: I18nRuntime;
  readonly onJump: (id: string) => void; readonly onQuote?: (id: string, excerpt: string) => void;
  readonly onReload: () => void; readonly onOpenDetails?: (id: string) => void;
  readonly onOpenPage?: (pageId: string) => void;
  readonly workIndex: BotWorkIndex; readonly taskRows: readonly BotWorkRow[]; readonly onOpenWork: (sessionId: string) => void;
  readonly onCiteToBot?: (ref: InputDraftTaskRef, prefillText?: string) => void;
}) {
  const body = useRef<HTMLDivElement>(null);
  const message = reply.message;
  const running = isActivityRunning(reply.activity ?? null);
  const isAgentReply = message?.kind === 'agent_reply';
  const cleanMessageContent = isAgentReply
    ? parseQuietReply(stripHistoricalLocalRecordForDisplay(message.content)).leadingText : '';
  const cleanParagraphs = reply.paragraphs.flatMap((paragraph, index) => {
    const clean = stripHistoricalLocalRecordForDisplay(paragraph.text);
    if (clean) return [{ ...paragraph, text: clean }];
    if (
      isAgentReply
      && !running
      && index === reply.paragraphs.length - 1
      && paragraph.text.trim().length > 0
      && !cleanMessageContent
    ) {
      return [{ ...paragraph, text: i18n.t('projectAgent.chat.protocolLeakFallback') }];
    }
    return [];
  });
  const liveParagraph = running ? cleanParagraphs.at(-1) : undefined;
  const liveSlot = useStreamingMarkdownSlot(liveParagraph?.id ?? '', liveParagraph?.text ?? '', Boolean(liveParagraph));
  const detailsId = running ? reply.activity?.turnId : message?.id ?? reply.activity?.turnId ?? reply.aliases.at(-1);
  const openDetails = detailsId && onOpenDetails ? () => onOpenDetails(detailsId) : undefined;
  const trace = running ? undefined : traceFooter(reply);
  const cards = running ? [] : message?.cards.map(card => card.kind === 'agent_stopped'
    && cleanParagraphs.at(-1)?.text.trim() === card.content.trim() ? { ...card, content: '' } : card) ?? [];
  const inlineEvidenceRefs = !running && isAgentReply
    ? [...new Set([
      ...(message?.meta?.evidenceRefs ?? []),
      ...reply.messages.flatMap(entry => entry.meta?.evidenceRefs ?? []),
    ])]
    : [];
  return <article className={`bot-reply bot-continuous-reply${reply.activity ? ' bot-live-reply' : ''}${highlighted ? ' is-anchored' : ''}`}
    id={message ? `bot-msg-${message.id}` : undefined} data-kind={message?.kind ?? 'reply_pending'}
    data-turn-id={reply.activity?.turnId ?? message?.turnId} data-phase={reply.activity?.phase}>
    {reply.aliases.filter(id => id !== message?.id).map(id => <span key={id} id={`bot-msg-${id}`} className="bot-reply-alias" tabIndex={-1} />)}
    <div className="bot-narration bot-continuous-paragraphs" data-live={running}>
    {cleanParagraphs.map((paragraph, index) => <div key={paragraph.id} className="bot-reply-body bot-narration-segment" aria-live="off" data-narration-id={paragraph.id}>
      {index === 0 ? <ReplyAnchors ids={referenceIds} anchors={anchors} i18n={i18n} onJump={onJump} /> : null}
      <div className="bot-reply-text" ref={isAgentReply && index === cleanParagraphs.length - 1 ? body : undefined}>
        <ReplyResourceContext references={referencesForReplyParagraph(paragraph.id, reply.messages, reply.activity)}>
          <ReplyEntities><MarkdownMessage content={paragraph.text} openSlot={paragraph.id === liveParagraph?.id ? liveSlot : null} /></ReplyEntities>
        </ReplyResourceContext>
      </div>
    </div>)}
    </div>
    {!running && isAgentReply ? <PageArtifactCards artifacts={pageArtifactsFrom(reply.messages)} i18n={i18n} onOpen={onOpenPage} /> : null}
    <GlobalConciergeTurn reply={reply} workspaceId={workspaceId} i18n={i18n}
      beforeToggle={beforeProcessToggle} />
    <InlineInteractiveReplies workspaceId={workspaceId} evidenceRefs={inlineEvidenceRefs} isZh={Boolean(i18n.locale?.startsWith('zh'))} />
    <ReplyTaskReferences rows={taskRows} i18n={i18n} onOpen={onOpenWork} />
    <CardView actionsReady={actionsReady} workspaceId={workspaceId} cards={cards} i18n={i18n} workIndex={workIndex} onOpenWork={onOpenWork} onCiteToBot={onCiteToBot} />
    {onQuote && isAgentReply && cleanMessageContent.trim() ? <BotSelectionQuote root={body} label={i18n.t('projectAgent.chat.quote')} onQuote={excerpt => onQuote(message.id, excerpt)} /> : null}
    {message?.turnId && message.meta.learned?.map(reference => <LearnedMemoryChip key={reference.id} workspaceId={workspaceId} turnId={message.turnId!} reference={reference} i18n={i18n} />)}
    {running || !message ? <ReplyPresence reply={reply} i18n={i18n} onReload={onReload} onOpenDetails={openDetails} />
      : <MessageActionBar i18n={i18n} content={cleanMessageContent} latest={latest}
        onQuote={onQuote && isAgentReply && cleanMessageContent.trim() ? () => onQuote(message.id, cleanMessageContent) : undefined}
        details={actionDetails(cleanMessageContent, trace, openDetails, message, i18n.locale, detailsExpanded)} />}
    {trace && openDetails ? <button type="button" className="bot-trace-inline"
      aria-expanded={detailsExpanded} onClick={event => {
        event.currentTarget.focus({ preventScroll: true });
        openDetails();
      }}>
      {trace.steps ? <span>{i18n.t('projectAgent.trace.steps', { count: trace.steps })}</span> : null}
      {trace.totalDurationMs !== undefined ? <span>{trace.steps ? ' · ' : ''}{traceDuration(trace.totalDurationMs)}</span> : null}
      {trace.failures ? <span className="bot-trace-inline-issue">{trace.steps || trace.totalDurationMs !== undefined ? ' · ' : ''}
        {i18n.t('projectAgent.trace.issuesCount', { count: trace.failures })}</span> : null}
      <span className="bot-trace-inline-link">{i18n.t('projectAgent.trace.open')}<PeerIcon name="chevronRight" size={12} /></span>
    </button> : null}
    {!running && isAgentReply && replyThread && onOpenReplyThread ? (
      <ReplyThreadBar
        summary={replyThread}
        expanded={replyThreadExpanded}
        i18n={i18n}
        onOpen={() => onOpenReplyThread(replyThread.targetMessageId)}
      />
    ) : null}
  </article>;
}
