import type { I18nRuntime } from '@peer-agent/i18n';
import { PeerIcon } from '../../ui/icons';
import { formatConversationStamp } from '../state/botConversationState';
import { formatReplyPreviewText, type BotReplyThreadSummary } from '../state/replyThreadState';
import '../styles/bot-reply-thread.css';

export function formatReplyThreadCount(count: number, i18n: I18nRuntime): string {
  return i18n.t(
    count === 1 ? 'projectAgent.chat.replyThread.countOne' : 'projectAgent.chat.replyThread.countMany',
    { count },
  );
}

/**
 * Always-visible Scheme A status bar under settled bot replies that have
 * at least one user quote reply. Strictly silent when count === 0.
 */
export function ReplyThreadBar({
  summary,
  expanded = false,
  i18n,
  onOpen,
}: {
  readonly summary: BotReplyThreadSummary | undefined;
  readonly expanded?: boolean;
  readonly i18n: I18nRuntime;
  readonly onOpen: () => void;
}) {
  if (!summary || summary.count <= 0) return null;

  const countText = formatReplyThreadCount(summary.count, i18n);
  const preview = formatReplyPreviewText(summary.latestReply, {
    image: i18n.t('projectAgent.chat.replyThread.imageFallback'),
    attachment: i18n.t('projectAgent.chat.replyThread.attachmentFallback'),
  });
  const latestClock = formatConversationStamp(summary.latestReply.createdAt)?.clock ?? '';
  const ariaLabel = i18n.t('projectAgent.chat.replyThread.barLabel', { count: summary.count });

  return (
    <button
      type="button"
      className="bot-reply-thread-bar"
      aria-expanded={expanded}
      aria-label={ariaLabel}
      onClick={(event) => {
        event.currentTarget.focus({ preventScroll: true });
        onOpen();
      }}
    >
      <span className="bot-reply-thread-chip">
        <PeerIcon name="check" size={11.5} />
        <span>{i18n.t('projectAgent.chat.replyThread.replied')}</span>
      </span>
      <span className="bot-reply-thread-count">{countText}</span>
      {preview ? (
        <>
          <span className="bot-reply-thread-dot" aria-hidden="true">·</span>
          <span className="bot-reply-thread-preview">
            {i18n.t('projectAgent.chat.replyThread.previewQuote', { text: preview })}
          </span>
        </>
      ) : null}
      {latestClock ? (
        <time className="bot-reply-thread-time" dateTime={summary.latestReply.createdAt}>
          {latestClock}
        </time>
      ) : null}
      <span className="bot-reply-thread-action">
        <span>{i18n.t('projectAgent.chat.replyThread.view')}</span>
        <PeerIcon name="chevronRight" size={12} />
      </span>
    </button>
  );
}
