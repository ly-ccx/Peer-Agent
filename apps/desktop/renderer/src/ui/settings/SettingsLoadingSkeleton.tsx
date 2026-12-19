import type { I18nRuntime } from '@peer-agent/i18n';
import { PeerIcon } from '../icons';

const TIER_SLOTS = [0, 1, 2, 3] as const;
const ROW_SLOTS = [0, 1, 2] as const;

export function SettingsLoadingSkeleton({
  variant = 'routing',
  label,
}: {
  readonly variant?: 'routing' | 'engines';
  readonly label: string;
}) {
  if (variant === 'engines') {
    return (
      <div className="settings-loading-skeleton is-engines" role="status" aria-busy="true" aria-label={label}>
        <div className="settings-skeleton-engines-grid" aria-hidden="true">
          <div className="settings-skeleton-card is-list" data-settings-skeleton-card="list">
            {ROW_SLOTS.map((slot) => (
              <div key={slot} className="settings-skeleton-engine-row">
                <span className="settings-skeleton-bar is-icon" />
                <div className="settings-skeleton-copy">
                  <span className="settings-skeleton-bar is-medium" />
                  <span className="settings-skeleton-bar is-short" />
                </div>
              </div>
            ))}
          </div>
          <div className="settings-skeleton-card is-detail" data-settings-skeleton-card="detail">
            <div className="settings-skeleton-card-head">
              <span className="settings-skeleton-bar is-icon" />
              <div className="settings-skeleton-copy">
                <span className="settings-skeleton-bar is-title" />
                <span className="settings-skeleton-bar is-subtitle" />
              </div>
            </div>
            <span className="settings-skeleton-bar is-field" />
            <span className="settings-skeleton-bar is-wide" />
            <span className="settings-skeleton-bar is-medium" />
          </div>
        </div>
      </div>
    );
  }

  return (
    <div className="settings-loading-skeleton is-routing" role="status" aria-busy="true" aria-label={label}>
      <section className="settings-skeleton-section" aria-hidden="true">
        <div className="settings-skeleton-section-head">
          <span className="settings-skeleton-bar is-section-title" />
          <span className="settings-skeleton-bar is-section-sub" />
        </div>
        <div className="settings-skeleton-tier-grid">
          {TIER_SLOTS.map((slot) => (
            <article key={slot} className="settings-skeleton-card is-tier" data-settings-skeleton-card="tier">
              <div className="settings-skeleton-card-head">
                <span className="settings-skeleton-bar is-icon" />
                <div className="settings-skeleton-copy">
                  <span className="settings-skeleton-bar is-title" />
                  <span className="settings-skeleton-bar is-subtitle" />
                </div>
              </div>
              <span className="settings-skeleton-bar is-field" />
              <span className="settings-skeleton-bar is-short" />
            </article>
          ))}
        </div>
      </section>
      <section className="settings-skeleton-section" aria-hidden="true">
        <div className="settings-skeleton-section-head">
          <span className="settings-skeleton-bar is-section-title" />
          <span className="settings-skeleton-bar is-section-sub" />
        </div>
        <div className="settings-skeleton-card is-list" data-settings-skeleton-card="list">
          {ROW_SLOTS.map((slot) => (
            <div key={slot} className="settings-skeleton-role-row">
              <div className="settings-skeleton-copy">
                <span className="settings-skeleton-bar is-title" />
                <span className="settings-skeleton-bar is-subtitle" />
              </div>
              <div className="settings-skeleton-role-controls">
                <span className="settings-skeleton-bar is-pill" />
                <span className="settings-skeleton-bar is-pill-wide" />
              </div>
            </div>
          ))}
        </div>
      </section>
    </div>
  );
}

export function SettingsReadErrorCard({
  i18n,
  onRetry,
}: {
  readonly i18n: I18nRuntime;
  readonly onRetry: () => unknown;
}) {
  const zh = i18n.locale.startsWith('zh');
  return (
    <div className="settings-read-error-card" role="alert">
      <span className="settings-read-error-icon" aria-hidden="true">
        <PeerIcon name="warning" size={18} />
      </span>
      <div className="settings-read-error-copy">
        <h2>{i18n.t('forms.loadFailed')}</h2>
        <p>{zh ? '未能读取当前配置，请稍后重试。' : 'Could not load the current settings. Please try again.'}</p>
      </div>
      <button type="button" className="ui-button" onClick={() => { void onRetry(); }}>
        {i18n.t('forms.retry')}
      </button>
    </div>
  );
}
