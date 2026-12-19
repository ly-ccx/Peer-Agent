import type { I18nRuntime } from '@peer-agent/i18n';
import { parseQuietReply, type ProjectAgentSubmitInputResult } from '@peer-agent/protocol';
import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { useCompositionGuard } from '../../app/hooks/useCompositionGuard';
import { MarkdownMessage } from '../../chat/components/markdown/MarkdownMessage';
import { stripHistoricalLocalRecordForDisplay } from '../../chat/state/historicalLocalRecord';
import { PeerIcon } from '../../ui/icons';
import { quoteRefsFor, type BotChatMessage } from '../state/botConversationState';
import { formatDrawerStamp } from '../state/drawerState';
import type { BotReplyThreadSummary } from '../state/replyThreadState';
import '../styles/bot-reply-thread.css';

export type ReplyThreadFilter = 'paired' | 'user-only';

function cleanAssistantContent(raw: string): string {
  return parseQuietReply(stripHistoricalLocalRecordForDisplay(raw)).leadingText;
}

function summarizeAttachments(message: BotChatMessage): { readonly images: number; readonly files: number } {
  const attachmentImages = message.attachments?.filter((item) => item.kind === 'image').length ?? 0;
  const images = Math.max(message.images?.length ?? 0, attachmentImages);
  const files = message.attachments?.filter((item) => item.kind !== 'image').length ?? 0;
  return { images, files };
}

/**
 * Right-side drawer content for a bot message's quoted reply thread (Scheme A).
 * Hosted inside BotProfileDrawer's shared drawer / resource detail slot.
 */
export function ReplyThreadDrawer({
  summary,
  originMessage,
  botName,
  hasOlder = false,
  onLoadOlder,
  onJump,
  onSendQuotedReply,
  readOnly = false,
  i18n,
}: {
  readonly summary: BotReplyThreadSummary | undefined;
  readonly originMessage?: BotChatMessage;
  readonly botName: string;
  readonly hasOlder?: boolean;
  readonly onLoadOlder?: () => Promise<void> | void;
  readonly onJump: (messageId: string) => void;
  readonly onSendQuotedReply?: (text: string, quoteRefs: readonly string[]) => Promise<ProjectAgentSubmitInputResult>;
  readonly readOnly?: boolean;
  readonly i18n: I18nRuntime;
}) {
  const origin = summary?.targetMessage ?? originMessage;
  const originId = origin?.id ?? '';
  const entries = summary?.entries ?? [];

  const [filter, setFilter] = useState<ReplyThreadFilter>('paired');
  const [originExpanded, setOriginExpanded] = useState(false);
  const [originClampedOverflow, setOriginClampedOverflow] = useState(false);
  const [loadingOlder, setLoadingOlder] = useState(false);
  const [draftsByOrigin, setDraftsByOrigin] = useState<Readonly<Record<string, string>>>({});
  const [sending, setSending] = useState(false);
  const [sendError, setSendError] = useState<string | null>(null);

  const compositionGuard = useCompositionGuard();
  const scrollRef = useRef<HTMLDivElement>(null);
  const originBodyRef = useRef<HTMLDivElement>(null);
  const pendingScrollBottomRef = useRef(false);

  const draft = originId ? (draftsByOrigin[originId] ?? '') : '';
  const setDraftForOrigin = (targetId: string, value: string) => {
    if (!targetId) return;
    setDraftsByOrigin((current) => (current[targetId] === value ? current : { ...current, [targetId]: value }));
  };

  useEffect(() => {
    setOriginExpanded(false);
    setSendError(null);
    pendingScrollBottomRef.current = false;
  }, [originId]);

  const originCleanContent = origin ? cleanAssistantContent(origin.content) : '';
  const originDisplayContent = originCleanContent
    || (origin && origin.content.trim() ? i18n.t('projectAgent.chat.protocolLeakFallback') : '');

  useLayoutEffect(() => {
    const node = originBodyRef.current;
    if (!node) return undefined;
    const measure = () => {
      if (originExpanded) return;
      setOriginClampedOverflow(node.scrollHeight > node.clientHeight + 1);
    };
    measure();
    if (typeof ResizeObserver === 'undefined') return undefined;
    const observer = new ResizeObserver(measure);
    observer.observe(node);
    return () => observer.disconnect();
  }, [originId, originDisplayContent, originExpanded]);

  useEffect(() => {
    if (!pendingScrollBottomRef.current) return;
    const node = scrollRef.current;
    if (!node) return;
    pendingScrollBottomRef.current = false;
    node.scrollTop = node.scrollHeight;
  }, [entries.length]);

  if (!origin) {
    return (
      <div className="bot-reply-thread-drawer" data-reply-thread-empty="true">
        <p className="bot-reply-thread-empty">{i18n.t('projectAgent.chat.replyThread.unavailable')}</p>
      </div>
    );
  }

  const originTime = formatDrawerStamp(origin.createdAt);
  const botInitial = (botName.trim().slice(0, 1) || 'B').toUpperCase();
  const userInitial = (i18n.t('projectAgent.chat.you').trim().slice(0, 1) || 'U').toUpperCase();
  const canSend = Boolean(!readOnly && !sending && onSendQuotedReply && draft.trim());

  const handleLoadOlder = async () => {
    if (!onLoadOlder || loadingOlder) return;
    setLoadingOlder(true);
    try {
      await onLoadOlder();
    } catch {
      // Older-history errors surface through the conversation stream chrome.
    } finally {
      setLoadingOlder(false);
    }
  };

  const handleSend = async () => {
    if (!onSendQuotedReply || readOnly || sending) return;
    const trimmed = draft.trim();
    if (!trimmed) return;
    const excerptSource = originCleanContent.replace(/\s+/g, ' ').trim()
      || origin.content.replace(/\s+/g, ' ').trim()
      || i18n.t('projectAgent.chat.originalMessage');
    const quoteRefs = quoteRefsFor(origin.id, excerptSource);
    const targetId = origin.id;
    setSending(true);
    setSendError(null);
    pendingScrollBottomRef.current = true;
    try {
      const result = await onSendQuotedReply(trimmed, quoteRefs);
      if (result.ok || result.code === 'INPUT_OUTCOME_UNKNOWN') {
        setDraftForOrigin(targetId, '');
        if (typeof requestAnimationFrame === 'function') {
          requestAnimationFrame(() => {
            const node = scrollRef.current;
            if (node) node.scrollTop = node.scrollHeight;
          });
        }
      } else {
        pendingScrollBottomRef.current = false;
        setSendError(i18n.t('projectAgent.chat.replyThread.sendFailed'));
      }
    } catch {
      pendingScrollBottomRef.current = false;
      setSendError(i18n.t('projectAgent.chat.replyThread.sendFailed'));
    } finally {
      setSending(false);
    }
  };

  return (
    <div className="bot-reply-thread-drawer" data-reply-thread-target={origin.id}>
      <div className="bot-reply-thread-filter-bar">
        <div
          className="bot-reply-thread-filters"
          role="group"
          aria-label={i18n.t('projectAgent.chat.replyThread.filterLabel')}
        >
          <button
            type="button"
            className="bot-reply-thread-filter"
            data-filter="paired"
            aria-pressed={filter === 'paired'}
            onClick={() => setFilter('paired')}
          >
            {i18n.t('projectAgent.chat.replyThread.filterPaired')}
          </button>
          <button
            type="button"
            className="bot-reply-thread-filter"
            data-filter="user-only"
            aria-pressed={filter === 'user-only'}
            onClick={() => setFilter('user-only')}
          >
            {i18n.t('projectAgent.chat.replyThread.filterUserOnly')}
          </button>
        </div>
        {originTime ? (
          <span className="bot-reply-thread-origin-stamp">
            {i18n.t('projectAgent.chat.replyThread.originMeta', { time: originTime })}
          </span>
        ) : (
          <span className="bot-reply-thread-origin-stamp">
            {i18n.t('projectAgent.chat.replyThread.originLabel')}
          </span>
        )}
      </div>

      <div className="bot-reply-thread-scroll" ref={scrollRef}>
        <section className="bot-reply-thread-origin-card" aria-label={i18n.t('projectAgent.chat.replyThread.originLabel')}>
          <div className="bot-reply-thread-origin-head">
            <span className="bot-reply-thread-origin-label">
              <span className="bot-reply-thread-who-dot is-bot" aria-hidden="true">{botInitial}</span>
              <span>{originTime ? `${botName} · ${originTime}` : botName}</span>
            </span>
            <button
              type="button"
              className="bot-reply-thread-ghost-btn"
              onClick={() => onJump(origin.id)}
            >
              <PeerIcon name="arrowUpRight" size={12} />
              <span>{i18n.t('projectAgent.chat.replyThread.jumpOrigin')}</span>
            </button>
          </div>
          <div
            ref={originBodyRef}
            className={`bot-reply-thread-origin-body${originExpanded ? '' : ' is-clamped'}`}
          >
            <MarkdownMessage content={originDisplayContent} />
          </div>
          {(originClampedOverflow || originExpanded || entries.length > 0) ? (
            <div className="bot-reply-thread-origin-foot">
              {(originClampedOverflow || originExpanded) ? (
                <button
                  type="button"
                  className="bot-reply-thread-ghost-btn"
                  aria-expanded={originExpanded}
                  onClick={() => setOriginExpanded((value) => !value)}
                >
                  <PeerIcon name={originExpanded ? 'chevronUp' : 'chevronDown'} size={12} />
                  <span>
                    {i18n.t(
                      originExpanded
                        ? 'projectAgent.chat.replyThread.collapseOrigin'
                        : 'projectAgent.chat.replyThread.expandOrigin',
                    )}
                  </span>
                </button>
              ) : (
                <span className="bot-reply-thread-origin-foot-spacer" aria-hidden="true" />
              )}
              {entries.length > 0 ? (
                <span className="bot-reply-thread-chip">
                  <PeerIcon name="check" size={11} />
                  <span>{i18n.t('projectAgent.chat.replyThread.replied')}</span>
                </span>
              ) : null}
            </div>
          ) : null}
        </section>

        <div className="bot-reply-thread-divider">{i18n.t('projectAgent.chat.replyThread.divider')}</div>

        {hasOlder ? (
          <div className="bot-reply-thread-older-hint" role="status">
            <span>{i18n.t('projectAgent.chat.replyThread.loadedOnlyHint')}</span>
            {onLoadOlder ? (
              <button
                type="button"
                className="bot-reply-thread-ghost-btn"
                disabled={loadingOlder}
                onClick={() => void handleLoadOlder()}
              >
                {i18n.t(loadingOlder ? 'projectAgent.chat.loadingOlder' : 'projectAgent.chat.replyThread.loadOlder')}
              </button>
            ) : null}
          </div>
        ) : null}

        {entries.length === 0 ? (
          <p className="bot-reply-thread-empty">{i18n.t('projectAgent.chat.replyThread.empty')}</p>
        ) : (
          <div className="bot-reply-thread-list">
            {entries.map((entry, index) => {
              const { userMessage, quoteExcerpt, botFollowups } = entry;
              const userTime = formatDrawerStamp(userMessage.createdAt);
              const attachments = summarizeAttachments(userMessage);
              return (
                <article key={userMessage.id} className="bot-reply-thread-card" data-quote-entry={userMessage.id}>
                  <div className="bot-reply-thread-entry-user">
                    <div className="bot-reply-thread-entry-head">
                      <span className="bot-reply-thread-entry-who">
                        <span className="bot-reply-thread-who-dot is-user" aria-hidden="true">{userInitial}</span>
                        <span>{i18n.t('projectAgent.chat.replyThread.quoteOrdinal', { index: index + 1 })}</span>
                        {userTime ? (
                          <time className="bot-reply-thread-entry-time" dateTime={userMessage.createdAt}>
                            · {userTime}
                          </time>
                        ) : null}
                      </span>
                      <button
                        type="button"
                        className="bot-reply-thread-ghost-btn"
                        onClick={() => onJump(userMessage.id)}
                      >
                        <PeerIcon name="arrowUpRight" size={12} />
                        <span>{i18n.t('projectAgent.chat.replyThread.jump')}</span>
                      </button>
                    </div>
                    {quoteExcerpt ? (
                      <div className="bot-reply-thread-excerpt" title={quoteExcerpt}>
                        {quoteExcerpt}
                      </div>
                    ) : null}
                    {(attachments.images > 0 || attachments.files > 0) ? (
                      <div className="bot-reply-thread-attachments">
                        {attachments.images > 0 ? (
                          <span className="bot-reply-thread-attachment-tag">
                            <PeerIcon name="image" size={11.5} />
                            <span>{i18n.t('projectAgent.chat.replyThread.imagesCount', { count: attachments.images })}</span>
                          </span>
                        ) : null}
                        {attachments.files > 0 ? (
                          <span className="bot-reply-thread-attachment-tag">
                            <PeerIcon name="fileText" size={11.5} />
                            <span>{i18n.t('projectAgent.chat.replyThread.attachmentsCount', { count: attachments.files })}</span>
                          </span>
                        ) : null}
                      </div>
                    ) : null}
                    {userMessage.content.trim() ? (
                      <p className="bot-reply-thread-entry-text">{userMessage.content}</p>
                    ) : null}
                  </div>

                  {filter === 'paired' && botFollowups.length > 0 ? botFollowups.map((followup) => {
                    const followupTime = formatDrawerStamp(followup.createdAt);
                    const followupText = cleanAssistantContent(followup.content).replace(/\s+/g, ' ').trim()
                      || (followup.content.trim() ? i18n.t('projectAgent.chat.protocolLeakFallback') : '');
                    return (
                      <div key={followup.id} className="bot-reply-thread-entry-bot" data-followup-id={followup.id}>
                        <div className="bot-reply-thread-entry-head">
                          <span className="bot-reply-thread-entry-who">
                            <span className="bot-reply-thread-who-dot is-bot" aria-hidden="true">{botInitial}</span>
                            <span>{i18n.t('projectAgent.chat.replyThread.botFollowup', { name: botName })}</span>
                            {followupTime ? (
                              <time className="bot-reply-thread-entry-time" dateTime={followup.createdAt}>
                                · {followupTime}
                              </time>
                            ) : null}
                          </span>
                          <button
                            type="button"
                            className="bot-reply-thread-ghost-btn"
                            onClick={() => onJump(followup.id)}
                          >
                            <PeerIcon name="arrowUpRight" size={12} />
                            <span>{i18n.t('projectAgent.chat.replyThread.jump')}</span>
                          </button>
                        </div>
                        {followupText ? <p className="bot-reply-thread-entry-text">{followupText}</p> : null}
                      </div>
                    );
                  }) : null}
                </article>
              );
            })}
          </div>
        )}
      </div>

      {onSendQuotedReply && !readOnly ? (
        <div className="bot-reply-thread-composer">
          <div className="bot-reply-thread-composer-box">
            <input
              type="text"
              value={draft}
              disabled={sending}
              placeholder={i18n.t('projectAgent.chat.replyThread.placeholder')}
              aria-label={i18n.t('projectAgent.chat.replyThread.placeholder')}
              onChange={(event) => {
                setDraftForOrigin(origin.id, event.target.value);
                if (sendError) setSendError(null);
              }}
              onCompositionStart={(event) => compositionGuard.start(event.currentTarget)}
              onCompositionEnd={(event) => compositionGuard.end(event.currentTarget)}
              onKeyDown={(event) => {
                if (compositionGuard.keyDown(event.nativeEvent)) return;
                if (event.key === 'Enter' && !event.shiftKey && !event.metaKey && !event.ctrlKey && !event.altKey) {
                  event.preventDefault();
                  void handleSend();
                }
              }}
              onKeyUp={(event) => compositionGuard.keyUp(event.nativeEvent)}
            />
            <button
              type="button"
              className="bot-reply-thread-send-btn"
              disabled={!canSend}
              aria-label={i18n.t('projectAgent.chat.replyThread.send')}
              title={i18n.t('projectAgent.chat.replyThread.send')}
              onClick={() => void handleSend()}
            >
              <PeerIcon name="send" size={14} />
            </button>
          </div>
          {sendError ? (
            <p className="bot-reply-thread-composer-error" role="alert">{sendError}</p>
          ) : (
            <span className="bot-reply-thread-composer-note">
              {i18n.t('projectAgent.chat.replyThread.composerNote')}
            </span>
          )}
        </div>
      ) : null}
    </div>
  );
}
