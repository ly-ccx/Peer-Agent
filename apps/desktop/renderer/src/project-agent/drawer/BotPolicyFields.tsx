import { BotRuntimeBinding } from './BotRuntimeBinding';
import { MotionDetails } from '../../app/components/MotionDetails';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { ReactNode } from 'react';
import type { BotModelViews, BotProfile, ModelRole, ModelRoutingMenuOption, ProjectModelPolicy } from '@peer-agent/protocol';
import { SettingsGroup } from '../../ui/settings/SettingsGroup';
import { BotModelControls } from '../BotModelControls';
import type { BotModelsControlState } from '../state/useBotModels';
import { Dropdown } from '../../app/components/Dropdown';
import { Switch } from '../../ui/boolean-controls/Switch';
import { ModelPicker } from '../../ui/model-picker/ModelPicker';
import { selectionGroupsFromRoutingModels } from '../../ui/model-picker/modelSelection';
import { PeerIcon } from '../../ui/icons/PeerIcon';

// Compaction currently uses the active conversation provider, without this role routing seam.
const ROLES: readonly ModelRole[] = ['project_agent', 'session_worker', 'verifier', 'explorer', 'visual_verifier', 'memory_curator', 'objective_probe'];
type Patch = Pick<BotProfile, 'planApproval' | 'acceptancePolicy' | 'modelPolicy'>;
type PolicyProps = {
  profile: BotProfile; busy: boolean; i18n: I18nRuntime;
  onChange: (patch: Patch) => void | Promise<unknown>;
};

export function BotApprovalFields({ profile, busy, i18n, onChange }: PolicyProps) {
  return <>
    <div className="bot-settings-row">
      <div>{i18n.t('projectAgent.policy.planApproval')}<p>{i18n.t('projectAgent.drawer.settings.planApprovalHint')}</p></div>
      <Dropdown value={profile.planApproval || 'never'} disabled={busy}
        ariaLabel={i18n.t('projectAgent.policy.planApproval')}
        options={(['never', 'writes', 'always'] as const).map(value => ({ value, label: i18n.t(`projectAgent.policy.planApproval.${value}`) }))}
        onChange={value => onChange({ planApproval: value as BotProfile['planApproval'] })} />
    </div>
    <div className="bot-settings-row">
      <div>{i18n.t('projectAgent.drawer.acceptance')}<p>{i18n.t('projectAgent.drawer.settings.acceptanceHint')}</p></div>
      <Dropdown value={profile.acceptancePolicy || 'auto'} disabled={busy}
        ariaLabel={i18n.t('projectAgent.drawer.acceptance')}
        options={(['auto', 'confirm'] as const).map(value => ({ value, label: i18n.t(`projectAgent.policy.acceptance.${value}`) }))}
        onChange={value => onChange({ acceptancePolicy: value as BotProfile['acceptancePolicy'] })} />
    </div>
  </>;
}

/** Controlled project policy form. All writes and validation belong to update-profile. */
export function BotPolicyFields({ profile, models, views, busy, feedback, modelFeedback, i18n, onProfile, onChange }: PolicyProps & {
  onProfile: (profile: BotProfile) => void;
  models: readonly ModelRoutingMenuOption[];
  views: BotModelViews;
  feedback?: ReactNode;
  modelFeedback?: BotModelsControlState;
}) {
  const policy = profile.modelPolicy || {};
  const scopeIds = policy.scope?.modelProviderIds;
  // Editing membership remains possible for offline models; only removing the final member is locked.
  const scopeGroups = selectionGroupsFromRoutingModels(models, i18n.locale.startsWith('zh')).map(group => {
    const choices = group.models.map(model => ({ ...model, disabled: scopeIds?.length === 1 && scopeIds.includes(model.id) }));
    return { ...group, models: choices, disabled: choices.every(model => model.disabled) };
  });
  function setPolicy(next: ProjectModelPolicy) { return onChange({ modelPolicy: next }); }
  const roleLabel = (role: ModelRole) => i18n.t(role === 'project_agent' ? 'projectAgent.drawer.model' : `modelRouting.role.${role}`);
  const roleSource = (role: ModelRole): string | null => {
    if (!views[role]?.resolution.ok) return null;
    const setting = policy.overrides?.[role];
    if (!setting) return i18n.t('projectAgent.policy.inherit');
    if (setting.mode === 'auto') return i18n.t('projectAgent.policy.autoPool');
    return null;
  };
  const roleField = (role: ModelRole) => {
    const source = roleSource(role);
    return <div className="bot-settings-row bot-model-settings-row" key={role}>
      <div className="bot-model-settings-head">
        <span>{roleLabel(role)}</span>
        {source ? <span className="bot-model-source">{source}</span> : null}
      </div>
      <BotModelControls role={role} policy={policy} models={models} view={views[role]} busy={busy} hideSource feedback={modelFeedback} i18n={i18n}
        onChange={setPolicy} />
    </div>;
  };
  return <>
    <SettingsGroup className="bot-settings-section bot-policy-fields" title={i18n.t('projectAgent.policy.models')}>
      <BotRuntimeBinding key={profile.workspaceId} profile={profile} onProfile={onProfile} zh={i18n.locale.startsWith('zh')} busy={busy}>
        {roleField('project_agent')}
      </BotRuntimeBinding>
      <MotionDetails className="bot-settings-disclosure bot-model-advanced">
        <summary>{i18n.t('projectAgent.drawer.settings.advancedModels')}<PeerIcon name="chevronDown" size={14} /></summary>
        <div className="bot-settings-disclosure-body">
          {ROLES.slice(1).map(roleField)}
          <div className="bot-settings-row">
            <span>{i18n.t('projectAgent.policy.scope')}</span>
            <Dropdown value={scopeIds ? 'restricted' : 'all'} disabled={busy || models.length === 0}
              ariaLabel={i18n.t('projectAgent.policy.scope')}
              options={[{ value: 'all', label: i18n.t('projectAgent.policy.scope.all') }, { value: 'restricted', label: i18n.t('projectAgent.policy.scope.restricted') }]}
              onChange={value => {
                const scope = { ...policy.scope };
                if (value === 'all') delete scope.modelProviderIds;
                else scope.modelProviderIds = models.map(model => model.id);
                setPolicy({ ...policy, scope });
              }} />
          </div>
          {scopeIds ? <div className="bot-settings-row">
            <span>{i18n.t('projectAgent.policy.scope.restricted')}</span>
            <ModelPicker variant="field" selectedModelIds={scopeIds}
              groups={scopeGroups}
              emptyLabel={i18n.locale.startsWith('zh') ? '至少保留一个模型。' : 'Keep at least one model.'}
              selectionDisabled={busy} busy={busy} isZh={i18n.locale.startsWith('zh')}
              label={scopeIds.map(id => models.find(model => model.id === id)?.label
                ?? i18n.t('projectAgent.model.unavailable')).join(' / ')}
              ariaLabel={i18n.t('projectAgent.policy.scope')}
              onSelectModel={id => {
                if (busy || scopeIds.length === 1 && scopeIds.includes(id)) return;
                return setPolicy({ ...policy, scope: { ...policy.scope,
                  modelProviderIds: scopeIds.includes(id) ? scopeIds.filter(value => value !== id) : [...scopeIds, id] } });
              }} />
          </div> : null}
          <div className="bot-settings-row bot-settings-toggle-row">
            <label htmlFor="bot-local-models">{i18n.t('projectAgent.policy.localOnly')}</label>
            <Switch id="bot-local-models" checked={policy.scope?.localOnly === true} disabled={busy}
              onCheckedChange={value => setPolicy({ ...policy, scope: { ...policy.scope, localOnly: value } })} />
          </div>
        </div>
      </MotionDetails>
      {feedback}
    </SettingsGroup>
  </>;
}
