import { useDesktopI18n } from '../../app/I18nContext';
import type { SkillInstallTarget } from '@peer-agent/protocol';
import { useMemo } from 'react';
import { Dropdown, type DropdownOption } from '../../app/components/Dropdown';
import { describeWorkspaceInstallError, workspaceSelectionLabel } from './marketplace-workspace-target';

const ALL_TARGETS = '';

export function MarketplaceWorkspacePicker({ targets, selectedIds, onChange, disabled }: {
  readonly targets: readonly SkillInstallTarget[];
  readonly selectedIds: readonly string[];
  readonly onChange: (ids: readonly string[]) => void;
  readonly disabled: boolean;
}) {
  const i18n = useDesktopI18n();
  const available = targets.filter((target) => target.available);
  const names = available.filter((target) => selectedIds.includes(target.workspaceId)).map((target) => target.name);
  const allSelected = available.length > 0 && names.length === available.length;
  const showSelectAll = available.length >= 2;
  const options = useMemo((): readonly DropdownOption[] => [
    ...(showSelectAll ? [{ value: ALL_TARGETS, label: allSelected ? i18n.t('skillMarket.clearAll') : i18n.t('skillMarket.selectAll') }] : []),
    ...targets.map((target) => ({
      value: target.workspaceId,
      label: target.name,
      hint: target.available ? (target.isActive ? i18n.t('skillMarket.current') : undefined)
        : describeWorkspaceInstallError(target.unavailableReason, undefined, i18n) ?? i18n.t('skillMarket.unavailable'),
      disabled: !target.available,
    })),
  ], [targets, showSelectAll, allSelected, i18n]);
  const summary = workspaceSelectionLabel(names, i18n);
  return (
    <div className="skill-marketplace-workspace-picker">
      <Dropdown
        className="skill-marketplace-workspace-dropdown"
        ariaLabel={i18n.t('skillMarket.selectRobots')}
        value={ALL_TARGETS}
        options={options}
        selectedValues={showSelectAll && allSelected ? [ALL_TARGETS, ...selectedIds] : selectedIds}
        triggerLabel={summary}
        title={names.join(i18n.locale === 'zh-CN' ? '、' : ', ') || summary}
        disabled={disabled || !targets.length}
        onChange={(id) => onChange(id === ALL_TARGETS
          ? (allSelected ? [] : available.map((target) => target.workspaceId))
          : (selectedIds.includes(id) ? selectedIds.filter((selected) => selected !== id) : [...selectedIds, id]))}
      />
    </div>
  );
}
