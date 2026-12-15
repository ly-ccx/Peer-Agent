import { ReplyEntities } from './QuietEventRow';
import { ReplyResourceContext } from './ReplyResourceContext';
import { parseQuietReply, type InputDraftTaskRef } from '@peer-agent/protocol';
import type { I18nRuntime } from '@peer-agent/i18n';
import { memo, useRef } from 'react';
import { MarkdownMessage } from '../../chat/components/markdown/MarkdownMessage';
import { stripHistoricalLocalRecordForDisplay } from '../../chat/state/historicalLocalRecord';
import { BotSelectionQuote } from './BotSelectionQuote';
import type { BotChatMessage } from '../state/botConversationState';
import { MessageActionBar, replyDetailsSummary } from './MessageActionBar';
import { ReplyThreadBar } from './ReplyThreadBar';
import type { BotReplyThreadSummary } from '../state/replyThreadState';
import { CardView } from './CardView';
import { ReplyAnchors } from './ReplyAnchors';
import type { ReplyAnchor } from '../state/replyReferenceState';
import { BotNarration } from './BotNarration';
import type { BotNarrationSegment } from '../state/botNarrationState';
import { ReplyTaskReferences } from './ReplyTaskReferences';
import { DirectProcess } from './DirectProcess';
import { WorkspaceProtection } from './WorkspaceProtection';
import { InlineInteractiveReplies } from './InlineInteractiveReplies';
import { PageArtifactCards } from './PageArtifactCards';
import type { BotWorkIndex, BotWorkRow } from '../state/botWorkState';

export const ReplyBubble = memo(function ReplyBubble({
  actionsReady, workspaceId,
  message,
  referenceIds,
  anchors,
  highlighted,
  i18n,
  onJump,
  onQuote,
  onOpenDetails,
  onOpenPage,
  detailsExpanded = false,
  replyThread,
  replyThreadExpanded = false,
  onOpenReplyThread,
  latest = false,
  workIndex,
  taskRows,
  onOpenWork,
  onCiteToBot,
  narration = [],
  beforeProcessToggle,
}: {
  readonly actionsReady?: boolean;
  readonly beforeProcessToggle?: () => void;
  readonly workspaceId: string;
  readonly message: BotChatMessage;
  readonly referenceIds: readonly string[];
  readonly anchors: ReadonlyMap<string, ReplyAnchor>;
  readonly highlighted: boolean;
  readonly i18n: I18nRuntime;
  readonly onJump: (messageId: string) => void;
  readonly onQuote?: (excerpt: string) => void;
  readonly onOpenDetails?: () => void;
  readonly onOpenPage?: (pageId: string) => void;
  readonly detailsExpanded?: boolean;
  readonly replyThread?: BotReplyThreadSummary;
  readonly replyThreadExpanded?: boolean;
  readonly onOpenReplyThread?: () => void;
  readonly latest?: boolean;
  readonly workIndex: BotWorkIndex;
  readonly taskRows: readonly BotWorkRow[];
  readonly onOpenWork: (sessionId: string) => void;
  readonly onCiteToBot?: (ref: InputDraftTaskRef, prefillText?: string) => void;
  readonly narration?: readonly BotNarrationSegment[];
}) {
  const bodyRef = useRef<HTMLDivElement>(null);
  const parsed = parseQuietReply(stripHistoricalLocalRecordForDisplay(message.content));
  const blockedClaim = message.directSteps?.find(step => step.blockedByLegacyClaim)?.blockedByLegacyClaim;
  if (parsed.isPureQuiet && !blockedClaim) return null;
  const cleanContent = parsed.leadingText;
  const displayContent = !parsed.isPureQuiet && !cleanContent && message.content.trim().length > 0
    ? i18n.t('projectAgent.chat.protocolLeakFallback')
    : cleanContent;
  const cleanNarration = narration.flatMap((segment) => {
    const text = stripHistoricalLocalRecordForDisplay(segment.text);
    return text ? [{ ...segment, text }] : [];
  });
  return (
    <article
      className={`bot-reply${highlighted ? ' is-anchored' : ''}`}
      id={`bot-msg-${message.id}`}
      data-kind="agent_reply"
    >
      <ReplyResourceContext references={message.resourceReferences} messageId={message.id}><BotNarration segments={cleanNarration} /></ReplyResourceContext>
      <div className="bot-reply-body">
        <ReplyAnchors ids={referenceIds} anchors={anchors} i18n={i18n} onJump={onJump} />
        <div ref={bodyRef} className="bot-reply-text">
          <ReplyResourceContext references={message.resourceReferences} messageId={message.id}><ReplyEntities><MarkdownMessage content={displayContent} /></ReplyEntities></ReplyResourceContext>
        </div>
      </div>
      {message.kind === 'agent_reply' ? <PageArtifactCards artifacts={message.meta?.pageArtifacts ?? []} i18n={i18n} onOpen={onOpenPage} /> : null}
      {message.directSteps?.length ? <DirectProcess identity={JSON.stringify([workspaceId, message.turnId, message.id])}
        steps={message.directSteps} i18n={i18n} beforeToggle={beforeProcessToggle} /> : null}
      {blockedClaim && <WorkspaceProtection key={blockedClaim} workspaceId={workspaceId} claimId={blockedClaim} i18n={i18n} />}
      <InlineInteractiveReplies workspaceId={workspaceId} evidenceRefs={message.meta?.evidenceRefs ?? []} isZh={Boolean(i18n.locale?.startsWith('zh'))} />
      <ReplyTaskReferences rows={taskRows} i18n={i18n} onOpen={onOpenWork} />
      <CardView actionsReady={actionsReady} workspaceId={workspaceId} cards={message.cards} i18n={i18n} workIndex={workIndex} onOpenWork={onOpenWork} onCiteToBot={onCiteToBot} />
      {onQuote && cleanContent.trim() ? <BotSelectionQuote root={bodyRef} label={i18n.t('projectAgent.chat.quote')} onQuote={onQuote} /> : null}
      <MessageActionBar i18n={i18n} content={cleanContent} latest={latest}
        onQuote={onQuote && cleanContent.trim() ? () => onQuote(cleanContent) : undefined}
        details={onOpenDetails ? {
          summary: replyDetailsSummary(message, i18n.locale),
          expanded: detailsExpanded,
          onToggle: onOpenDetails,
        } : undefined} />
      {replyThread && onOpenReplyThread ? (
        <ReplyThreadBar
          summary={replyThread}
          expanded={replyThreadExpanded}
          i18n={i18n}
          onOpen={onOpenReplyThread}
        />
      ) : null}
    </article>
  );
});
