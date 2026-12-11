import { useEffect, useState } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import { PeerIcon } from '../../ui/icons/PeerIcon';
import {
  presentQuotaChannel,
  type QuotaChannelCardModel,
} from './groupQuotaEntriesByChannel';
import { QuotaChannelBrandIcon } from './QuotaChannelBrandIcon';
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
        data-channel-card={card.id} data-channel-id={card.channelId} data-freshness={card.freshness}
        data-source-kind={card.sourceKind} data-hidden-count={view.hiddenCount}
        aria-pressed={card.id === expandedId} onClick={() => onSelect(card.id)}>
        <span className="quota-channel-top">
          <span className="quota-channel-identity">
            <QuotaChannelBrandIcon channelId={card.channelId} providerName={card.name} />
            <span className="quota-channel-copy">
              <span className="quota-channel-name-row">
                <strong className="quota-channel-name">{card.name}</strong>
                {card.planTier ? <span className="quota-plan-tier">{`· ${card.planTier}`}</span> : null}
              </span>
              <span className="quota-channel-summary">
                {view.summary}
                {view.staleNote ? <span className="quota-stale-note" title={view.staleTitle}>{` · ${view.staleNote}`}</span> : null}
              </span>
            </span>
          </span>
          <span className="quota-channel-metric">
            <strong data-tone={card.tone}>{view.metricText}</strong>
            <small>{view.metricLabel}</small>
          </span>
        </span>
        {view.rows.length > 0 && <span className="quota-channel-subs">
          {view.rows.map(row => <span key={row.id} className="quota-channel-sub" data-unavailable={row.unavailable || undefined}>
            <span className="quota-channel-sub-name" data-bottleneck={row.bottleneck || undefined}>{row.label}</span>
            {row.percent === undefined
              ? <span className="quota-channel-bar" data-empty="true" aria-hidden="true" />
              : <span className="quota-channel-bar" aria-hidden="true">
                {row.percent > 0 && <span data-tone={row.tone} style={{ width: `${Math.max(0, Math.min(100, row.percent))}%` }} />}
              </span>}
            <span className="quota-channel-sub-value" data-tone={row.tone === 'danger' ? 'danger' : undefined}>{row.valueText}</span>
            <span className="quota-channel-sub-reset">{row.resetText}</span>
          </span>)}
          {view.hiddenCount > 0 && <span className="quota-channel-more">{t('projectAgent.usageQuota.moreWindows', { count: view.hiddenCount })}</span>}
        </span>}
        {view.credits && <span className="quota-credits">
          <span className="quota-credits-label"><PeerIcon name="bolt" size={13} />{view.credits.label}</span>
          <strong>{view.credits.value}</strong>
          {view.credits.detail ? <small className="quota-credits-detail">{view.credits.detail}</small> : null}
        </span>}
      </button>;
    })}
  </div>;
}

function offlineStatusTone(refreshFailure: string | undefined): 'muted' | 'warn' {
  if (!refreshFailure || /not_logged_in|signed_out|auth_required/i.test(refreshFailure)) {
    return 'muted';
  }
  return 'warn';
}

export function QuotaOfflinePanel({ card, summary, loading, onRetry, t }: {
  readonly card: QuotaChannelCardModel;
  readonly summary: string;
  readonly loading: boolean;
  readonly onRetry: () => void;
  readonly t: I18nRuntime['t'];
}) {
  const statusTone = offlineStatusTone(card.refreshFailure);
  return <div className="quota-offline-panel" role="status" data-channel-id={card.channelId} data-freshness={card.freshness}>
    <div className="quota-offline-identity">
      <QuotaChannelBrandIcon channelId={card.channelId} providerName={card.name} />
      <div className="quota-offline-copy">
        <div className="quota-offline-title">
          <strong className="quota-offline-name">{card.name}</strong>
          <span className="quota-offline-status" data-tone={statusTone}>
            <span className="quota-offline-dot" aria-hidden="true" />
            <span>{summary}</span>
          </span>
        </div>
        <p className="quota-offline-hint">{t('projectAgent.usageQuota.offlineHint')}</p>
      </div>
    </div>
    <button
      type="button"
      className="quota-offline-retry"
      aria-disabled={loading}
      onClick={() => { if (!loading) onRetry(); }}
    >
      <PeerIcon name="refresh" size={12} />
      <span>{t(loading ? 'projectAgent.usageQuota.checkingAgain' : 'projectAgent.usageQuota.checkAgain')}</span>
    </button>
  </div>;
}
