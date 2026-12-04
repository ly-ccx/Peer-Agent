import { useDesktopI18n } from '../I18nContext';
import '../../capabilities/capability-workbench.css';
import { UnsavedChangesProvider } from '../../ui/forms/UnsavedChanges';
import { useResourceRead } from '../../ui/resources/useResourceState';
import { CapabilityWorkbench } from '../../capabilities/components/CapabilityWorkbench';
import { clientApi } from '../../clientApi';

/** Catalog reads do not gate the independently available installed Skills/MCP controls. */
export function CapabilitiesPanel() {
  const i18n = useDesktopI18n();
  const reader = useResourceRead('capability-catalog', () => clientApi.listCapabilities());
  return <UnsavedChangesProvider i18n={i18n}><div className="capability-surface">
    {reader.loading || reader.error ? <div className="ui-form-feedback" role={reader.error ? 'alert' : 'status'} aria-busy={reader.loading}>
      <p>{reader.loading ? i18n.t('skillMarket.catalogLoading') : i18n.t('skillMarket.catalogStale')}</p>
      {reader.error ? <button type="button" className="ui-button is-compact" onClick={() => void reader.reload()}>{i18n.t('skillMarket.reload')}</button> : null}
    </div> : null}
    <CapabilityWorkbench capabilities={reader.value ?? []} />
  </div></UnsavedChangesProvider>;
}
