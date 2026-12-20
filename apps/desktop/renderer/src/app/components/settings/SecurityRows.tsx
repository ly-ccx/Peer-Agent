import { useId, type ReactNode } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import './security-connectivity.css';

export function SecuritySection({ title, note, children }: {
  title: string; note?: ReactNode; children: ReactNode;
}) {
  const id = useId();
  return <section className="security-section" aria-labelledby={id}>
    <header className="security-section-heading"><h2 id={id}>{title}</h2>{note}</header>
    {children}
  </section>;
}

export function SecurityRow({ title, description, action, children }: {
  title: string; description?: ReactNode; action?: ReactNode; children?: ReactNode;
}) {
  return <div className="security-row">
    <div className="security-row-main">
      <h3>{title}</h3>
      {description && <p>{description}</p>}
    </div>
    {action && <div className="security-row-action">{action}</div>}
    {children && <div className="security-row-detail">{children}</div>}
  </div>;
}

export function SecurityStatus({ children, tone = 'muted' }: {
  children: ReactNode; tone?: 'ok' | 'muted' | 'warn';
}) {
  return <span className="security-status"><span className="security-dot" data-tone={tone} aria-hidden="true" />{children}</span>;
}

export function SecurityReadFailure({ i18n, onRetry }: { i18n: I18nRuntime; onRetry: () => void }) {
  return <p className="security-feedback" role="alert">
    {i18n.t('security.readFailed')}{' '}
    <button type="button" className="security-button" onClick={onRetry}>{i18n.t('security.retry')}</button>
  </p>;
}
