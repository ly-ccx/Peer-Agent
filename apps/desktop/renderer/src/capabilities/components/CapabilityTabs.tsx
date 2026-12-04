import { useDesktopI18n } from '../../app/I18nContext';
import { ChoiceStrip } from '../../ui/forms/ChoiceStrip';
import type { CapabilityWorkbenchCounts, CapabilityWorkbenchTab } from '../types';
export function CapabilityTabs({ activeTab, counts, onChange, idPrefix }: {
  readonly idPrefix: string; readonly activeTab: CapabilityWorkbenchTab;
  readonly counts: { readonly [K in keyof CapabilityWorkbenchCounts]: number | null };
  readonly onChange: (tab: CapabilityWorkbenchTab) => void;
}) {
  const i18n = useDesktopI18n();
  return <ChoiceStrip className="capability-tabs" value={activeTab} onChange={onChange} label={i18n.t('capabilities.type')}
    idPrefix={idPrefix} panelId={`${idPrefix}-panel`} options={[
      { value: 'skills', label: <>Skills {counts.skills === null ? i18n.t('capabilities.countUnknown') : counts.skills}</> },
      { value: 'mcp', label: <>MCP {counts.mcp === null ? i18n.t('capabilities.countUnknown') : counts.mcp}</> },
    ]} />;
}
