import { useEffect, useRef, useState } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import { PeerIcon } from '../../ui/icons';
import type { BotChatMessage } from '../state/botConversationState';
import '../styles/message-action-bar.css';

export function replyDetailsSummary(message: BotChatMessage, locale: string): string {
  const timing = message.meta?.diagnosticTiming;
  const deliveredAfterMs = Date.parse(message.createdAt) - Date.parse(timing?.startedAt ?? '');
  const durationMs = timing?.durationMs ?? deliveredAfterMs;
  const duration = Number.isFinite(durationMs) && durationMs >= 0
    ? `${new Intl.NumberFormat(locale, { maximumFractionDigits: 1 }).format(durationMs / 1000)}s`
    : '';
  return [message.meta?.modelLabel || message.meta?.modelId, duration].filter(Boolean).join(' · ');
}

export function MessageActionBar({ i18n, content, latest = false, onQuote, details }: {
  readonly i18n: I18nRuntime;
  readonly content: string;
  readonly latest?: boolean;
  readonly onQuote?: () => void;
  readonly details?: { readonly summary: string; readonly compact?: boolean; readonly expanded: boolean; readonly onToggle: () => void };
}) {
  const [feedback, setFeedback] = useState<'copied' | 'failed'>();
  const copyRequest = useRef(0);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);

  useEffect(() => {
    setFeedback(undefined);
    return () => {
      copyRequest.current += 1;
      clearTimeout(timer.current);
    };
  }, [content]);

  async function copy() {
    const request = ++copyRequest.current;
    let result: 'copied' | 'failed';
    try {
      await navigator.clipboard.writeText(content);
      result = 'copied';
    } catch {
      result = 'failed';
    }
    if (request !== copyRequest.current) return;
    clearTimeout(timer.current);
    setFeedback(result);
    timer.current = setTimeout(() => setFeedback(undefined), 1600);
  }

  const canCopy = Boolean(content.trim());
  if (!canCopy && !onQuote && !details) return null;
  const copied = feedback === 'copied';
  const copyLabel = i18n.t('projectAgent.chat.copyContent');
  const copiedLabel = i18n.t('projectAgent.chat.copied');
  const failedLabel = i18n.t('projectAgent.chat.copyFailed');
  const quoteLabel = i18n.t('projectAgent.chat.quoteReply');
  const detailsLabel = i18n.t('projectAgent.chat.context.details');

  return <div className="bot-message-actions" data-latest={latest} data-pinned={Boolean(feedback) || Boolean(details?.expanded)}>
    {canCopy ? <button type="button" className="bot-message-action-icon bot-message-action-copy"
      data-copied={copied} data-failed={feedback === 'failed'} data-tip={feedback === 'failed' ? failedLabel : copyLabel}
      aria-label={copied ? copiedLabel : copyLabel} onClick={() => void copy()}>
      <PeerIcon name={copied ? 'check' : 'copy'} size={copied ? 14 : 14.5} />
      {copied ? <span>{copiedLabel}</span> : null}
    </button> : null}
    {onQuote ? <button type="button" className="bot-message-action-icon" data-tip={quoteLabel} aria-label={quoteLabel}
      onClick={event => {
        onQuote();
        window.getSelection()?.removeAllRanges();
        event.currentTarget.closest('.bot-convo')?.querySelector<HTMLTextAreaElement>('.bot-composer textarea')?.focus({ preventScroll: true });
      }}><PeerIcon name="quote" size={14.5} /></button> : null}
    {details ? <>
      {canCopy || onQuote ? <span className="bot-message-action-separator" aria-hidden="true" /> : null}
      <button type="button" className="bot-message-action-details"
        aria-label={detailsLabel} aria-description={details.summary || undefined}
        title={details.summary || detailsLabel} aria-expanded={details.expanded} onClick={event => {
          event.currentTarget.focus({ preventScroll: true });
          details.onToggle();
        }}>
        <PeerIcon name="info" size={14} />
        {details.compact ? null : <span>{details.summary || i18n.t('projectAgent.chat.detailsShort')}</span>}
      </button>
    </> : null}
    {canCopy ? <span className="bot-message-action-status" role="status">{copied ? copiedLabel : feedback === 'failed' ? failedLabel : ''}</span> : null}
  </div>;
}
