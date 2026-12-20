import { BusMuteSetting } from '../bot-bus/BusMuteSetting';
import { useBotAvatarRuntime } from '../botChannelCatalog';
import { GlobalBotPreferenceRows } from '../GlobalBotPreferenceRows';
import { MotionDetails } from '../../app/components/MotionDetails';
import { useEditableResource } from '../../ui/forms/useEditableResource';
import { FormFeedback } from '../../ui/forms/FormFeedback';
import { useSettingsAction } from '../../ui/forms/useSettingsAction';
import { readBotDetails } from '../state/botDetails';
import { BotAvatar } from '../BotAvatar';
import { Overlay } from '../../app/components/Overlay';
import { BotProjectFolder, type BotProjectFolderBinding } from './BotProjectFolder';
import type { I18nRuntime } from '@peer-agent/i18n';
import {
  isGlobalBotProfile,
  type BotProfile,
  type BotProfileCommunicationStyle,
  type RuntimeBinding,
} from '@peer-agent/protocol';
import { memo, useEffect, useId, useRef, useState } from 'react';
import { clientApi } from '../../clientApi';
import { Dropdown } from '../../app/components/Dropdown';
import { Switch } from '../../ui/boolean-controls/Switch';
import { SettingsGroup } from '../../ui/settings/SettingsGroup';
import { BotHostControl } from './BotHostControl';
import { BotApprovalFields } from './BotPolicyFields';
import { PeerIcon } from '../../ui/icons/PeerIcon';
import { CatAvatarWorkshop } from './CatAvatarWorkshop';

const PROACTIVITY_LEVELS = ['inherit', 'quiet', 'low', 'standard', 'high', 'muted'] as const;
type ProactivityLevel = typeof PROACTIVITY_LEVELS[number];
const COMMUNICATION_STYLES: readonly BotProfileCommunicationStyle[] = ['inherit', 'natural', 'concise', 'detailed', 'technical'] as const;

function isProactivityLevel(value: string): value is ProactivityLevel {
  return (PROACTIVITY_LEVELS as readonly string[]).includes(value);
}

function isCommunicationStyle(value: string): value is BotProfileCommunicationStyle {
  return (COMMUNICATION_STYLES as readonly string[]).includes(value);
}

/**
 * 名字、头像和删除只走项目代理 IPC。
 * 策略与模型覆盖同样由宿主校验并保存。
 */
export const BotSettingsTab = memo(function BotSettingsTab({
  workspaceId,
  profile,
  activeRuntimeBinding = null,
  i18n,
  onProfile,
  onDeleted,
  folder,
  responsibility,
  onOpenSettings,
}: {
  readonly workspaceId: string;
  readonly profile: BotProfile;
  readonly activeRuntimeBinding?: RuntimeBinding | null;
  readonly i18n: I18nRuntime;
  readonly onProfile: (profile: BotProfile) => void;
  readonly onDeleted: () => void;
  readonly folder: BotProjectFolderBinding;
  readonly responsibility?: string;
  readonly onOpenSettings?: () => void;
}) {
  const global = isGlobalBotProfile(profile);
  const runtime = useBotAvatarRuntime(profile, activeRuntimeBinding);
  const nameId = useId();
  const action = useSettingsAction();
  const avatarAction = useSettingsAction();
  const nameForm = useEditableResource(`bot.${workspaceId}.name`, profile.displayName, {
    read: async () => { const got = await readBotDetails(workspaceId); if (!got.ok || !got.profile) throw Error('read'); return got.profile.displayName; },
    write: async draft => { const displayName = draft.trim(); if (!displayName) throw Error('name'); const got = await clientApi.projectAgentUpdateProfile({ workspaceId, displayName }); if (!got.ok || !got.profile) throw Error('save'); onProfile(got.profile); return got.profile.displayName; },
  });
  const concurrencyForm = useEditableResource('settings.bot-concurrency', '4', {
    read: async () => { const settings = await clientApi.getSettings(); return String((settings.projectAgent as { concurrency?: number } | undefined)?.concurrency || 4); },
    write: async draft => { const saved = await clientApi.updateSettings({ projectAgent: { concurrency: Number(draft) } }); return String((saved.projectAgent as { concurrency?: number } | undefined)?.concurrency || 4); },
  });
  const previousName = useRef(profile.displayName);
  useEffect(() => {
    if (previousName.current !== profile.displayName && !nameForm.saving) void nameForm.reload();
    previousName.current = profile.displayName;
  }, [profile.displayName, nameForm.reload]);
  const name = nameForm.draft, level = profile.proactivity || 'inherit', communicationStyle: BotProfileCommunicationStyle = profile.communicationStyle || 'inherit';
  const otherBusy = action.busy || nameForm.saving || concurrencyForm.saving;
  const busy = otherBusy || avatarAction.busy;
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [workshopOpen, setWorkshopOpen] = useState(false);
  const workshopTrigger = useRef<HTMLButtonElement>(null);
  const customize = i18n.t('projectAgent.drawer.settings.customizeAvatar');
  const openWorkshop = (button: HTMLButtonElement) => {
    workshopTrigger.current = button;
    setWorkshopOpen(true);
  };

  const saveConcurrency = async (value: string) => { concurrencyForm.edit(value); await concurrencyForm.save(); };
  const saveName = nameForm.save;
  const saveProactivity = async (next: string) => {
    if (!isProactivityLevel(next)) return;
    await savePolicy({ proactivity: next });
  };
  const saveCommunicationStyle = async (next: string) => {
    if (!isCommunicationStyle(next)) return;
    await savePolicy({ communicationStyle: next });
  };
  async function savePolicy(patch: Pick<BotProfile, 'planApproval' | 'acceptancePolicy' | 'modelPolicy' | 'autoHandoffOnPolicyAccept' | 'proactivity' | 'communicationStyle'>) {
    if (busy) return;
    await action.run(async () => {
      const result = await clientApi.projectAgentUpdateProfile({ workspaceId, ...patch });
      if (!result.ok || !result.profile) throw Error(result.code || 'FAILED');
      onProfile(result.profile);
    });
  }
  /** ADR 127: closure delegation uses its own audited seam, never the generic profile patch. */
  const saveUnknownOutcomePolicy = async (next: string) => {
    if (busy || (next !== 'ask' && next !== 'bot_verified')) return;
    await action.run(async () => {
      const result = await clientApi.projectAgentSetUnknownOutcomePolicy({ workspaceId, tier: next });
      if (!result.ok) throw Error(result.code || 'FAILED');
      onProfile({ ...profile, unknownOutcomePolicy: result.policy ?? null });
    });
  };
  async function remove() {
    if (busy) return;
    if (!confirmDelete) { setConfirmDelete(true); return; }
    await action.run(async () => {
      const result = await clientApi.projectAgentDelete({ workspaceId, confirmManaged: profile.managed === true });
      if (!result.ok) throw Error(result.code || 'FAILED');
      onDeleted();
    });
  }

  return (
    <div className="bot-drawer-tab bot-settings-tab">
      <section className="bot-settings-hero" aria-label={i18n.t('projectAgent.drawer.settings.appearance')}>
        <button type="button" className="bot-settings-hero-avatar" aria-label={i18n.t('projectAgent.drawer.settings.workshopTitle')} title={customize} aria-haspopup="dialog"
          onClick={event => openWorkshop(event.currentTarget)}>
          <BotAvatar {...runtime} avatar={profile.avatar} workspaceId={workspaceId} label={profile.displayName} />
          <span className="bot-settings-avatar-edit"><PeerIcon name="pencil" size={12} /></span>
        </button>
        <div className="bot-settings-hero-meta">
          <div className="bot-settings-name-row">
            <input id={nameId} className="ui-input" value={name} disabled={!nameForm.loaded || nameForm.saving}
              aria-label={i18n.t('projectAgent.drawer.settings.name')} aria-describedby={`${nameId}-status`}
              aria-invalid={nameForm.saveError || undefined} onChange={event => nameForm.edit(event.target.value)} />
            {nameForm.dirty && <button type="button" className="ui-button" disabled={busy || !nameForm.loaded || !name.trim()}
              onClick={() => { void saveName(); }}>{i18n.t('projectAgent.drawer.settings.save')}</button>}
          </div>
          <div className="bot-settings-hero-actions">
            <span title={responsibility || i18n.t('projectAgent.drawer.botDescription')}>{i18n.t(global ? 'projectAgent.drawer.settings.peerIdentity' : 'projectAgent.drawer.settings.projectIdentity')}</span>
            <button type="button" className="ui-button" aria-haspopup="dialog" onClick={event => openWorkshop(event.currentTarget)}>
              {customize}<PeerIcon name="chevronRight" size={14} />
            </button>
          </div>
        </div>
        {responsibility ? <p className="bot-settings-responsibility" title={responsibility}>{responsibility}</p> : null}
        <FormFeedback id={`${nameId}-status`} i18n={i18n} {...nameForm} dirty={false} onReload={nameForm.reload} onRetry={nameForm.save} />
        {nameForm.dirty ? <p className="bot-drawer-note">{i18n.t('forms.retainedDraft')}</p> : null}
      </section>
      {workshopOpen ? <Overlay ariaLabel={i18n.t('projectAgent.drawer.settings.workshopTitle')}
        panelClassName="bot-workshop-modal" backdropClassName="bot-workshop-backdrop" restoreFocusRef={workshopTrigger}
        onClose={() => setWorkshopOpen(false)}>
        {({ requestClose }) => <>
          <header className="bot-workshop-heading">
            <h2>{i18n.t('projectAgent.drawer.settings.workshopTitle')}</h2>
            <button type="button" className="ui-button" onClick={requestClose}>{i18n.t('projectAgent.drawer.settings.workshopDone')}</button>
          </header>
          <CatAvatarWorkshop workspaceId={workspaceId} profile={profile} i18n={i18n}
            busy={otherBusy} action={avatarAction} onProfile={onProfile} />
        </>}
      </Overlay> : null}
      {!global ? <BotProjectFolder {...folder} i18n={i18n} /> : null}
      {global ? <SettingsGroup className="bot-settings-section" title={i18n.t('globalBot.settings.sidebar')}>
        <GlobalBotPreferenceRows i18n={i18n} drawer />
        <BusMuteSetting i18n={i18n} variant="drawer" />
      </SettingsGroup> : null}
      <SettingsGroup className="bot-settings-section bot-settings-workflow" title={i18n.t('projectAgent.drawer.settings.workflow')}>
        <div className="bot-settings-row">
          <div>{i18n.t('projectAgent.drawer.settings.communicationStyle')}<p title={i18n.t('projectAgent.drawer.settings.communicationStyleHint')}>{i18n.t('projectAgent.drawer.settings.communicationStyleSummary')}</p></div>
          <Dropdown
            value={communicationStyle}
            disabled={busy}
            ariaLabel={i18n.t('projectAgent.drawer.settings.communicationStyle')}
            options={COMMUNICATION_STYLES.map((item) => ({ value: item, label: i18n.t(`projectAgent.drawer.settings.communicationStyle.${item}`) }))}
            onChange={(next) => { void saveCommunicationStyle(next); }}
          />
        </div>
        <div className="bot-settings-row">
          <div>{i18n.t('projectAgent.drawer.settings.proactivity')}<p>{i18n.t('projectAgent.drawer.settings.proactivityHint')}</p></div>
          <Dropdown
            value={level}
            disabled={busy}
            ariaLabel={i18n.t('projectAgent.drawer.settings.proactivity')}
            options={PROACTIVITY_LEVELS.map((item) => ({ value: item, label: i18n.t(`projectAgent.drawer.settings.proactivity.${item}`) }))}
            onChange={(next) => { void saveProactivity(next); }}
          />
        </div>
        <BotApprovalFields profile={profile} busy={busy} i18n={i18n}
          onChange={patch => { void savePolicy(patch); }} />
        <div className="bot-settings-row bot-settings-toggle-row">
          <div><label htmlFor="bot-auto-handoff">{i18n.t('projectAgent.drawer.settings.autoHandoff')}</label><p>{i18n.t('projectAgent.drawer.settings.autoHandoffHint')}</p></div>
          <Switch id="bot-auto-handoff" checked={profile.autoHandoffOnPolicyAccept === true} disabled={busy}
            onCheckedChange={value => { void savePolicy({ autoHandoffOnPolicyAccept: value }); }} />
        </div>
        <div className="bot-settings-row">
          <div>{i18n.t('projectAgent.drawer.settings.unknownOutcomePolicy')}<p title={i18n.t('projectAgent.drawer.settings.unknownOutcomePolicyHint')}>{i18n.t('projectAgent.drawer.settings.unknownOutcomeSummary')}</p></div>
          <Dropdown
            value={profile.unknownOutcomePolicy?.tier || 'ask'}
            disabled={busy}
            ariaLabel={i18n.t('projectAgent.drawer.settings.unknownOutcomePolicy')}
            options={[
              { value: 'ask', label: i18n.t('projectAgent.drawer.settings.unknownOutcomePolicy.ask') },
              { value: 'bot_verified', label: i18n.t('projectAgent.drawer.settings.unknownOutcomePolicy.botVerified') },
            ]}
            onChange={(next) => { void saveUnknownOutcomePolicy(next); }}
          />
        </div>
        {!global && <BusMuteSetting i18n={i18n} workspaceId={workspaceId} variant="drawer" />}
      </SettingsGroup>
      <MotionDetails className="bot-settings-disclosure bot-runtime-settings">
        <summary>{i18n.t('projectAgent.drawer.settings.runtime')}<PeerIcon name="chevronDown" size={14} /></summary>
        <div className="bot-settings-disclosure-body">
          <BotHostControl workspaceId={workspaceId} i18n={i18n} />
          <div className="bot-settings-global">
            <span className="bot-settings-scope">{i18n.t('projectAgent.drawer.settings.globalScope')}</span>
            <div className="bot-settings-row">
              <span>{i18n.t('projectAgent.drawer.settings.concurrency')}</span>
              <Dropdown value={concurrencyForm.draft} disabled={busy || !concurrencyForm.loaded}
                ariaLabel={i18n.t('projectAgent.drawer.settings.concurrency')}
                options={Array.from({ length: 8 }, (_, index) => ({ value: String(index + 1), label: String(index + 1) }))}
                onChange={value => { void saveConcurrency(value); }} />
            </div>
            <FormFeedback i18n={i18n} {...concurrencyForm} onReload={concurrencyForm.reload} onRetry={concurrencyForm.save} />
            <p className="bot-drawer-note">{i18n.t('projectAgent.drawer.settings.concurrencyHint')}</p>
            {onOpenSettings ? <button type="button" className="bot-settings-link" onClick={onOpenSettings}>
              {i18n.t('projectAgent.drawer.settings.openGlobal')}<PeerIcon name="arrowUpRight" size={14} />
            </button> : null}
          </div>
        </div>
      </MotionDetails>
      <FormFeedback i18n={i18n} saving={action.busy} saveError={action.error} committed={action.committed} onRetry={action.retry} />
      {!global ? <div className="bot-settings-danger">
        <span>{i18n.t('projectAgent.drawer.settings.removeHint')}</span>
        {confirmDelete ? <button type="button" className="ui-button" onClick={() => setConfirmDelete(false)}>
          {i18n.t('projectAgent.drawer.settings.cancelDelete')}
        </button> : null}
        <button type="button" className="ui-button" disabled={busy} onClick={() => { void remove(); }}>
          {confirmDelete
            ? i18n.t(profile.managed ? 'projectAgent.drawer.settings.deleteConfirm' : 'projectAgent.drawer.settings.confirmRemove')
            : profile.managed
              ? i18n.t('projectAgent.drawer.settings.deleteManaged')
              : i18n.t('projectAgent.drawer.settings.delete')}
        </button>
      </div> : null}
    </div>
  );
});
