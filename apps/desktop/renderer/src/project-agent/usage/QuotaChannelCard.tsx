import { useEffect, useState } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import {
  presentQuotaChannel,
  type QuotaChannelCardModel,
} from './groupQuotaEntriesByChannel';
import './quota-channel-card.css';

export function QuotaChannelGrid({ cards, expandedId, onSelect, t, locale }: {
  readonly cards: readonly QuotaChannelCardModel[];
  readonly expandedId?: string;
  readonly onSelect: (id: string) => void;
  readonly t: I18nRuntime['t'];
  readonly locale: string;
}) {
  const [now, setNow] = useState(() => Date.now());
  const ticking = cards.some(card => card.subItems.some(item => item.kind === 'window' && item.resetAt));
  useEffect(() => {
    if (!ticking) return undefined;
    const timer = window.setInterval(() => setNow(Date.now()), 60_000);
    return () => window.clearInterval(timer);
  }, [ticking]);
  const visible = expandedId ? cards.filter(card => card.id === expandedId) : cards;
  if (!visible.length) return null;
  return <div className="usage-quota-grid quota-channel-grid" data-single={expandedId ? 'true' : undefined}>
    {visible.map(card => {
      const view = presentQuotaChannel(card, t, locale, now, card.id === expandedId);
      return <button key={card.id} type="button" className="quota-channel-card" data-tone={card.tone}
        data-channel-card={card.id} aria-pressed={card.id === expandedId} onClick={() => onSelect(card.id)}>
        <span className="quota-channel-top">
          <span className="quota-channel-identity">
            <span className="quota-channel-name-row">
              <i className="quota-channel-dot" data-tone={card.tone} aria-hidden="true" />
              <strong className="quota-channel-name">{card.name}</strong>
            </span>
            <span className="quota-channel-summary">{view.summary}</span>
          </span>
          <span className="quota-channel-metric">
            <strong data-tone={card.tone}>{view.metricText}</strong>
            <small>{view.metricLabel}</small>
          </span>
        </span>
        {view.rows.length > 0 && <span className="quota-channel-subs">
          {view.rows.map(row => <span key={row.id} className="quota-channel-sub">
            <span className="quota-channel-sub-name" data-bottleneck={row.bottleneck || undefined}>{row.label}</span>
            <span className="quota-channel-bar" aria-hidden="true">
              {row.percent !== undefined && row.percent > 0 && <span data-tone={row.tone} style={{ width: `${Math.max(0, Math.min(100, row.percent))}%` }} />}
            </span>
            <span className="quota-channel-sub-value" data-tone={row.tone === 'danger' ? 'danger' : undefined}>{row.valueText}</span>
            <span className="quota-channel-sub-reset">{row.resetText}</span>
          </span>)}
          {view.hiddenCount > 0 && <span className="quota-channel-more">{t('projectAgent.usageQuota.moreWindows', { count: view.hiddenCount })}</span>}
        </span>}
      </button>;
    })}
  </div>;
}
