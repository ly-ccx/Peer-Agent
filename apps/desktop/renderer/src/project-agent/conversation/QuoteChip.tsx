import { PeerIcon } from '../../ui/icons';
import { formatQuoteExcerpt } from '../state/replyReferenceState';

export function QuoteChip({
  text,
  source,
  prefixLabel,
  removeLabel,
  onRemove,
  locateLabel,
  onLocate,
}: {
  readonly text: string;
  readonly source?: string;
  readonly prefixLabel?: string;
  readonly removeLabel: string;
  readonly onRemove: () => void;
  readonly locateLabel?: string;
  readonly onLocate?: () => void;
}) {
  const prefix = prefixLabel?.trim() ?? '';
  const author = source?.trim() ?? '';
  const rawText = text.trim();
  const excerpt = formatQuoteExcerpt(text);
  const heading = [prefix, author].filter(Boolean).join(' ');
  const fullTitle = [heading, rawText].filter(Boolean).join(' · ') || rawText;
  return (
    <div className="bot-quote-chip" title={fullTitle}>
      <PeerIcon name="reply" size={14} className="bot-quote-chip-icon" />
      {prefix ? <span className="bot-quote-chip-prefix">{prefix}</span> : null}
      {author ? <span className="bot-reply-bar-label">{author}</span> : null}
      <span className="bot-reply-bar-excerpt">{excerpt}</span>
      <span className="bot-quote-chip-actions">
        {onLocate ? (
          <button type="button" aria-label={locateLabel} title={locateLabel} onClick={onLocate}>
            <PeerIcon name="arrowUpRight" size={13} />
          </button>
        ) : null}
        <button type="button" aria-label={removeLabel} title={removeLabel} onClick={onRemove}>
          <PeerIcon name="close" size={13} />
        </button>
      </span>
    </div>
  );
}
