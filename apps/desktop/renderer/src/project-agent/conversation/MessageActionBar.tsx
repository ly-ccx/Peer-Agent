import { CopyButton } from '../../ui/CopyButton';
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
  const canCopy = Boolean(content.trim());
  if (!canCopy && !onQuote && !details) return null;
  const quoteLabel = i18n.t('projectAgent.chat.quoteReply');
  const detailsLabel = i18n.t('projectAgent.chat.context.details');

  return <div className="bot-message-actions" data-latest={latest} data-pinned={Boolean(details?.expanded)}>
    {canCopy && <CopyButton useDataTip text={content} zh={i18n.locale.startsWith('zh')} label={i18n.t('projectAgent.chat.copyContent')}
      className="bot-message-action-icon bot-message-action-copy" />}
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
  </div>;
}
