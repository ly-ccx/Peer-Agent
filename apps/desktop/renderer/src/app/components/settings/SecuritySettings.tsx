import type { I18nRuntime } from '@peer-agent/i18n';
import type { ReactNode } from 'react';
import { ComputerUseSettings } from './ComputerUseSettings';
import { SandboxDiagnostics } from './SandboxDiagnostics';

export function SecuritySettings({ i18n, children }: { i18n: I18nRuntime; children?: ReactNode }) {
  return <div className="security-page-group">
    <article className="security-page" aria-label={i18n.t('settings.permissions')}>
      <header><h1>{i18n.t('settings.permissions')}</h1><p>{i18n.t('security.intro')}</p></header>
      <ComputerUseSettings i18n={i18n} />
      <SandboxDiagnostics i18n={i18n} />
    </article>
    {children && <div className="security-standing-approvals">{children}</div>}
  </div>;
}
