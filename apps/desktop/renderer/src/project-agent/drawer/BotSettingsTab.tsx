import { GlobalBotPreferenceRows } from '../GlobalBotPreferenceRows';
import { MotionDetails } from '../../app/components/MotionDetails';
import { useEditableResource } from '../../ui/forms/useEditableResource';
import { FormFeedback } from '../../ui/forms/FormFeedback';
import { useSettingsAction } from '../../ui/forms/useSettingsAction';
import { readBotDetails } from '../state/botDetails';
import { BotModelFeedback } from '../BotModelFeedback';
import type { I18nRuntime } from '@peer-agent/i18n';
import {
  BOT_AVATAR_COLORS,
  isGlobalBotProfile,
  BOT_AVATAR_HEADS,
  BOT_AVATAR_NECKS,
  type BotAvatar,
  type BotAvatarPartsPatch,
  type BotProfile,
  type BotProfileCommunicationStyle,
} from '@peer-agent/protocol';
import { useEffect, useId, useRef, useState, type MouseEvent } from 'react';
import { clientApi } from '../../clientApi';
import { Dropdown } from '../../app/components/Dropdown';
import { Switch } from '../../ui/boolean-controls/Switch';
import { SettingsGroup } from '../../ui/settings/SettingsGroup';
import { BotHostControl } from './BotHostControl';
import type { BotModelsControlState } from '../state/useBotModels';
import { BotApprovalFields, BotPolicyFields } from './BotPolicyFields';
import { PeerIcon } from '../../ui/icons/PeerIcon';
import { BotAvatar as BotAvatarView } from '../BotAvatar';
import {
  CAT_COAT_PICKER_ORDER,
  resolveCatAvatarConfig,
  resolveCatTheme,
  shuffleCatParts,
} from '../botCatParts';

const PROACTIVITY_LEVELS = ['inherit', 'quiet', 'low', 'standard', 'high', 'muted'] as const;
type ProactivityLevel = typeof PROACTIVITY_LEVELS[number];
const COMMUNICATION_STYLES: readonly BotProfileCommunicationStyle[] = ['inherit', 'natural', 'concise', 'detailed', 'technical'] as const;
const COLOR_NAME_KEYS = {
  '#6474e5': 'projectAgent.drawer.settings.avatarColor.0',
  '#f36d63': 'projectAgent.drawer.settings.avatarColor.1',
  '#f4ad45': 'projectAgent.drawer.settings.avatarColor.2',
  '#61b68c': 'projectAgent.drawer.settings.avatarColor.3',
  '#a884e5': 'projectAgent.drawer.settings.avatarColor.4',
  '#e774ad': 'projectAgent.drawer.settings.avatarColor.5',
  '#55bac7': 'projectAgent.drawer.settings.avatarColor.6',
  '#a8a59f': 'projectAgent.drawer.settings.avatarColor.7',
} as const;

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
export function BotSettingsTab({
  workspaceId,
  profile,
  modelControls,
  i18n,
  onProfile,
  onDeleted,
}: {
  readonly workspaceId: string;
  readonly profile: BotProfile;
  readonly modelControls: BotModelsControlState;
  readonly i18n: I18nRuntime;
  readonly onProfile: (profile: BotProfile) => void;
  readonly onDeleted: () => void;
}) {
  const global = isGlobalBotProfile(profile);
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
    if (profile.managed === true && !confirmDelete) { setConfirmDelete(true); return; }
    await action.run(async () => {
      const result = await clientApi.projectAgentDelete({ workspaceId, confirmManaged: profile.managed === true });
      if (!result.ok) throw Error(result.code || 'FAILED');
      onDeleted();
    });
  }

  return (
    <div className="bot-drawer-tab bot-settings-tab">
      <BotPolicyFields profile={profile} models={modelControls.models} views={modelControls.views} busy={busy || modelControls.busy} i18n={i18n}
        modelFeedback={modelControls}
        feedback={<BotModelFeedback state={modelControls} i18n={i18n} showSaving={false} />}
        onChange={patch => patch.modelPolicy ? modelControls.save(patch.modelPolicy) : undefined} />
      <SettingsGroup className="bot-settings-section bot-settings-identity" title={i18n.t('projectAgent.drawer.settings.appearance')}>
        <div className="bot-settings-field">
          <label htmlFor={nameId}>{i18n.t('projectAgent.drawer.settings.name')}</label>
          <div className="bot-settings-name-row">
            <input id={nameId} className="ui-input" value={name} disabled={!nameForm.loaded || nameForm.saving} aria-describedby={`${nameId}-status`} aria-invalid={nameForm.saveError || undefined} onChange={(event) => nameForm.edit(event.target.value)} />
            <button type="button" className="ui-button is-primary" disabled={busy || !nameForm.loaded || !name.trim() || !nameForm.dirty} onClick={() => { void saveName(); }}>
              {i18n.t('projectAgent.drawer.settings.save')}
            </button>
          </div>
        </div>
        <FormFeedback id={`${nameId}-status`} i18n={i18n} {...nameForm} onReload={nameForm.reload} onRetry={nameForm.save} />
        {nameForm.dirty ? <p className="bot-drawer-note">{i18n.t('forms.retainedDraft')}</p> : null}
        <CatAvatarWorkshop key={workspaceId} workspaceId={workspaceId} profile={profile} i18n={i18n}
          busy={otherBusy} action={avatarAction} onProfile={onProfile} />
      </SettingsGroup>
      {global ? <SettingsGroup className="bot-settings-section" title={i18n.t('globalBot.settings.sidebar')}>
        <GlobalBotPreferenceRows i18n={i18n} drawer />
      </SettingsGroup> : null}
      <SettingsGroup className="bot-settings-section bot-settings-workflow" title={i18n.t('projectAgent.drawer.settings.workflow')}>
        <div className="bot-settings-row">
          <span>{i18n.t('projectAgent.drawer.settings.communicationStyle')}</span>
          <Dropdown
            value={communicationStyle}
            disabled={busy}
            ariaLabel={i18n.t('projectAgent.drawer.settings.communicationStyle')}
            options={COMMUNICATION_STYLES.map((item) => ({ value: item, label: i18n.t(`projectAgent.drawer.settings.communicationStyle.${item}`) }))}
            onChange={(next) => { void saveCommunicationStyle(next); }}
          />
        </div>
        <p className="bot-drawer-note">{i18n.t('projectAgent.drawer.settings.communicationStyleHint')}</p>
        <div className="bot-settings-row">
          <span>{i18n.t('projectAgent.drawer.settings.proactivity')}</span>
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
          <label htmlFor="bot-auto-handoff">{i18n.t('projectAgent.drawer.settings.autoHandoff')}</label>
          <Switch id="bot-auto-handoff" checked={profile.autoHandoffOnPolicyAccept === true} disabled={busy}
            onCheckedChange={value => { void savePolicy({ autoHandoffOnPolicyAccept: value }); }} />
        </div>
        <p className="bot-drawer-note">{i18n.t('projectAgent.drawer.settings.autoHandoffHint')}</p>
        <div className="bot-settings-row">
          <span>{i18n.t('projectAgent.drawer.settings.unknownOutcomePolicy')}</span>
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
        <p className="bot-drawer-note">{i18n.t('projectAgent.drawer.settings.unknownOutcomePolicyHint')}</p>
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
          </div>
        </div>
      </MotionDetails>
      <FormFeedback i18n={i18n} saving={action.busy} saveError={action.error} committed={action.committed} onRetry={action.retry} />
      {!global ? <div className="bot-settings-danger">
        <button type="button" className="ui-button" disabled={busy} onClick={() => { void remove(); }}>
          {confirmDelete
            ? i18n.t('projectAgent.drawer.settings.deleteConfirm')
            : profile.managed
              ? i18n.t('projectAgent.drawer.settings.deleteManaged')
              : i18n.t('projectAgent.drawer.settings.delete')}
        </button>
      </div> : null}
    </div>
  );
}

function CatAvatarWorkshop({ workspaceId, profile, i18n, busy, action, onProfile }: {
  workspaceId: string;
  profile: BotProfile;
  i18n: I18nRuntime;
  busy: boolean;
  action: ReturnType<typeof useSettingsAction>;
  onProfile: (profile: BotProfile) => void;
}) {
  const trigger = useRef<HTMLButtonElement | null>(null);
  const blocked = busy || action.busy;
  const photo = profile.avatar.kind === 'image';
  const { shape, theme, variant, head, neck } = resolveCatAvatarConfig(profile.avatar, workspaceId);
  const preview: Extract<BotAvatar, { kind: 'generated' }> = {
    kind: 'generated', shape, color: theme.color, variant, head, neck,
  };
  const colorName = (color: (typeof BOT_AVATAR_COLORS)[number]) => i18n.t(COLOR_NAME_KEYS[color]);
  const summary = i18n.t('projectAgent.drawer.settings.avatarSummary', {
    color: colorName(theme.color),
    head: i18n.t(head === 'none' ? 'projectAgent.drawer.settings.avatarNoHead' : `projectAgent.drawer.settings.avatarHead.${head}`),
    neck: i18n.t(neck === 'none' ? 'projectAgent.drawer.settings.avatarNoNeck' : `projectAgent.drawer.settings.avatarNeck.${neck}`),
  });
  const themeLabel = i18n.t('projectAgent.drawer.settings.avatarColor');
  const coatLabel = i18n.t('projectAgent.drawer.settings.avatarTab.coat');
  const headLabel = i18n.t('projectAgent.drawer.settings.avatarTab.head');
  const neckLabel = i18n.t('projectAgent.drawer.settings.avatarTab.neck');

  function select(event: MouseEvent<HTMLButtonElement>, patch: BotAvatarPartsPatch) {
    if (blocked) return;
    trigger.current = event.currentTarget;
    void action.run(async () => {
      const result = await clientApi.projectAgentUpdateProfile({ workspaceId, avatarParts: patch });
      if (!result.ok || !result.profile) throw Error(result.code || 'FAILED');
      onProfile(result.profile);
    });
  }

  return (
    <div className="bot-cat-studio" aria-busy={action.busy}>
      <div className="bot-avatar-settings bot-cat-studio-hero">
        <BotAvatarView avatar={profile.avatar} label={profile.displayName} workspaceId={workspaceId} />
        <div className="bot-cat-studio-meta">
          {!photo && <>
            <strong className="bot-cat-studio-title">{i18n.t(`projectAgent.drawer.settings.avatarCoat.${shape}`)}</strong>
            <span className="bot-cat-studio-summary">{summary}</span>
          </>}
          <div className="bot-avatar-settings-actions">
            <button type="button" className="ui-button bot-cat-studio-action" aria-disabled={blocked}
              onClick={event => { if (!blocked) select(event, shuffleCatParts(shape)); }}>
              <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5"
                strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" focusable="false">
                <path d="M2 5h2.4c1.3 0 2.2.8 3.2 2.4l.8 1.2C9.4 10.2 10.3 11 11.6 11H14m-2.2-2.2L14 11l-2.2 2.2M2 11h2.4c1.3 0 2.2-.8 3.2-2.4M11.8 2.8 14 5l-2.2 2.2M9.6 5.6C10.3 5.2 10.9 5 11.6 5H14" />
              </svg>
              {i18n.t('projectAgent.drawer.settings.avatarNew')}
            </button>
            <button type="button" className="ui-button bot-cat-studio-action" aria-disabled={blocked || photo}
              onClick={event => { if (!photo) select(event, { head: 'none', neck: 'none' }); }}>
              {i18n.t('projectAgent.drawer.settings.avatarClearAccessories')}
            </button>
          </div>
        </div>
      </div>

      <div className="bot-cat-builder" role="group" aria-label={themeLabel}>
        <div className="bot-cat-section-label">
          <span>{themeLabel}</span>
          {!photo && <span>{colorName(theme.color)}</span>}
        </div>
        <div className="bot-avatar-color-grid">
          {BOT_AVATAR_COLORS.map(color => {
            const selected = !photo && theme.color === color;
            return (
              <button key={color} type="button" className="bot-avatar-color"
                style={{ ['--bot-swatch-color' as string]: resolveCatTheme(color).accent }}
                aria-label={colorName(color)} aria-pressed={selected} aria-disabled={blocked}
                onClick={event => select(event, { color, shape })}
              />
            );
          })}
        </div>
        {photo && <p className="bot-drawer-note">{i18n.t('projectAgent.drawer.settings.avatarColorImageHint')}</p>}
      </div>

      <div className="bot-cat-builder" role="group" aria-label={coatLabel}>
        <span className="bot-cat-section-label">{coatLabel}</span>
        <div className="bot-cat-part-grid">
          {CAT_COAT_PICKER_ORDER.map(value => {
            const label = i18n.t(`projectAgent.drawer.settings.avatarCoat.${value}`);
            return (
              <button key={value} type="button" className="bot-cat-part-tile"
                aria-label={label} aria-pressed={!photo && shape === value} aria-disabled={blocked}
                onClick={event => select(event, { shape: value })}>
                <BotAvatarView avatar={{ ...preview, shape: value }} label={label} workspaceId={workspaceId} />
                <span>{label}</span>
              </button>
            );
          })}
        </div>
      </div>

      <div className="bot-cat-builder" role="group" aria-label={headLabel}>
        <span className="bot-cat-section-label">{headLabel}</span>
        <div className="bot-cat-chip-row">
          {BOT_AVATAR_HEADS.map(value => (
            <button key={value} type="button" className="bot-cat-chip"
              aria-pressed={!photo && head === value} aria-disabled={blocked || photo}
              onClick={event => { if (!photo) select(event, { head: value }); }}>
              {i18n.t(`projectAgent.drawer.settings.avatarHead.${value}`)}
            </button>
          ))}
        </div>
      </div>

      <div className="bot-cat-builder" role="group" aria-label={neckLabel}>
        <span className="bot-cat-section-label">{neckLabel}</span>
        <div className="bot-cat-chip-row">
          {BOT_AVATAR_NECKS.map(value => (
            <button key={value} type="button" className="bot-cat-chip"
              aria-pressed={!photo && neck === value} aria-disabled={blocked || photo}
              onClick={event => { if (!photo) select(event, { neck: value }); }}>
              {i18n.t(`projectAgent.drawer.settings.avatarNeck.${value}`)}
            </button>
          ))}
        </div>
      </div>

      {(action.busy || action.error || action.committed) && (
        <FormFeedback i18n={i18n} saving={action.busy} saveError={action.error} committed={action.committed}
          onRetry={() => {
            if (blocked) return;
            trigger.current?.focus({ preventScroll: true });
            return action.retry();
          }} />
      )}
    </div>
  );
}
