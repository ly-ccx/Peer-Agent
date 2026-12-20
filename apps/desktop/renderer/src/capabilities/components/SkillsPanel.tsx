import { useDesktopI18n } from '../../app/I18nContext';
import { useId, useState } from 'react';
import { ChoiceStrip } from '../../ui/forms/ChoiceStrip';
import { QoderMarketplacePanel } from './QoderMarketplacePanel';
import { SkillsInstalledPanel } from './SkillsInstalledPanel';
import { SkillMarketplacePanel } from './SkillMarketplacePanel';
import { SkillUploadDialog } from './SkillUploadDialog';

export function SkillsPanel({
  uploadOpen,
  onUploadOpenChange,
  onSkillsCountChange,
}: {
  readonly uploadOpen: boolean;
  readonly onUploadOpenChange: (open: boolean) => void;
  readonly onSkillsCountChange?: (count: number) => void;
}) {
  const i18n = useDesktopI18n();
  const id = useId();
  const [view, setView] = useState<'marketplace' | 'qoder' | 'installed'>('marketplace');
  const [installedRevision, setInstalledRevision] = useState(0);
  return (
    <div className="skill-panel">
      <ChoiceStrip className="skill-view-tabs" value={view} onChange={setView} label={i18n.t('skillMarket.view')} idPrefix={id} panelId={`${id}-panel`}
        options={[{ value: 'marketplace', label: i18n.t('skillMarket.skillhub') }, { value: 'qoder', label: i18n.t('skillMarket.qoder') }, { value: 'installed', label: i18n.t('skillMarket.installedTab') }]} />
      <section role="tabpanel" id={`${id}-panel`} aria-labelledby={`${id}-tab-${view}`} tabIndex={0}>
      {view === 'marketplace' ? (
        <SkillMarketplacePanel onInstalled={() => { setInstalledRevision((value) => value + 1); setView('installed'); }} />
      ) : view === 'qoder' ? (
        <QoderMarketplacePanel onInstalled={() => { setInstalledRevision((value) => value + 1); setView('installed'); }} />
      ) : (
        <SkillsInstalledPanel key={installedRevision} onSkillsCountChange={onSkillsCountChange} />
      )}
      </section>
      {uploadOpen && (
        <SkillUploadDialog
          onClose={() => onUploadOpenChange(false)}
          onDone={() => onUploadOpenChange(false)}
        />
      )}
    </div>
  );
}
