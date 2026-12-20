import { useEffect, useRef, useState, type FormEvent } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { ComputerUsePolicy, ComputerUsePolicySnapshot, ComputerUsePreflight } from '@peer-agent/protocol';
import { clientApi } from '../../../clientApi';
import { useUnsavedChanges } from '../../../ui/forms/UnsavedChanges';
import { Switch } from '../../../ui/boolean-controls/Switch';
import { PeerIcon } from '../../../ui/icons';
import { computerUseShortcutLabel } from '../../../components/computer-use/shortcut';
import { SecurityReadFailure, SecurityRow, SecuritySection, SecurityStatus } from './SecurityRows';


type PolicyFacts = { policy: ComputerUsePolicySnapshot; hotkey: boolean };

async function readPolicy(): Promise<PolicyFacts> {
  const [policy, hotkey] = await Promise.all([clientApi.computerUse.policy.get(), clientApi.computerUseHotkeyStatus()]);
  if (!policy.ok) throw new Error('Computer Use policy unavailable');
  return { policy, hotkey };
}

export function ComputerUseSettings({ i18n }: { i18n: I18nRuntime }) {
  const { t } = i18n;
  const [facts, setFacts] = useState<PolicyFacts | 'failed'>();
  const [checked, setChecked] = useState<ComputerUsePreflight>();
  const [saving, setSaving] = useState(false);
  const [checking, setChecking] = useState(false);
  const pending = useRef(false);
  const preflightPending = useRef(false);
  const [feedback, setFeedback] = useState<'security.conflict' | 'security.writeFailed' | 'cu.checkFailed' | 'cu.invalidApp'>();
  const [attempt, setAttempt] = useState(0);
  const [editing, setEditing] = useState(false);
  const [draftDirty, setDraftDirty] = useState(false);
  useUnsavedChanges({ dirty: draftDirty, busy: saving, discard: closeEditor });
  const addButton = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    let mounted = true;
    void readPolicy().then(data => { if (mounted) setFacts(data); }, () => { if (mounted) setFacts('failed'); });
    return () => { mounted = false; };
  }, [attempt]);

  const snapshot = facts && facts !== 'failed' ? facts.policy : undefined;
  const hotkey = facts && facts !== 'failed' ? facts.hotkey : undefined;
  const preflight = checked ?? snapshot?.helper.preflight;
  const enabled = snapshot?.policy.enabled === true;
  const ready = snapshot?.helper.ready === true && hotkey === true;

  async function save(build: (current: ComputerUsePolicy) => ComputerUsePolicy | Promise<ComputerUsePolicy>) {
    if (!snapshot || pending.current) return false;
    pending.current = true;
    setSaving(true);
    setFeedback(undefined);
    try {
      const policy = await build(snapshot.policy);
      const result = await clientApi.computerUse.policy.update({ expectedRevision: snapshot.revision, policy });
      if (result.ok) {
        setFacts({ policy: result, hotkey: hotkey === true });
        return true;
      }
      setFacts(await readPolicy());
      setFeedback(result.code === 'COMPUTER_USE_POLICY_CONFLICT' ? 'security.conflict' : 'security.writeFailed');
    } catch {
      setFeedback('security.writeFailed');
      try { setFacts(await readPolicy()); } catch { setFacts('failed'); }
    } finally {
      pending.current = false;
      setSaving(false);
    }
    return false;
  }

  async function checkPermissions() {
    if (preflightPending.current) return;
    preflightPending.current = true;
    setChecking(true);
    setFeedback(undefined);
    try {
      const result = await clientApi.computerUse.preflight();
      if (result.ok) setChecked(result.preflight);
      else setFeedback('cu.checkFailed');
    } catch {
      setFeedback('cu.checkFailed');
    } finally {
      preflightPending.current = false;
      setChecking(false);
    }
  }

  function closeEditor() {
    setEditing(false);
    setDraftDirty(false);
    addButton.current?.focus({ preventScroll: true });
  }

  async function addApp(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!snapshot) return;
    const form = new FormData(event.currentTarget);
    const bundle = String(form.get('bundle') ?? '').trim();
    const name = String(form.get('name') ?? '').trim();
    const executable = form.get('executable');
    const lowerBundle = bundle.toLowerCase();
    const protectedApp = snapshot.hardBlacklist.bundlePrefixes.some(prefix => lowerBundle === prefix || lowerBundle.startsWith(`${prefix}.`));
    if (!bundle || !(executable instanceof File) || !executable.size || protectedApp
      || snapshot.policy.allowed_apps.some(app => app.bundle_id === bundle)) {
      setFeedback('cu.invalidApp');
      return;
    }
    if (await save(async policy => {
      const hash = await crypto.subtle.digest('SHA-256', await executable.arrayBuffer());
      const app = { bundle_id: bundle, executable_sha256: Array.from(new Uint8Array(hash)), display_name: name || executable.name };
      return { ...policy, allowed_apps: [...policy.allowed_apps, app] };
    })) closeEditor();
  }

  return <SecuritySection title={t('cu.title')}
    note={snapshot && <SecurityStatus tone={enabled && ready ? 'ok' : 'muted'}>{t(enabled ? ready ? 'cu.on' : 'cu.savedUnavailable' : 'cu.off')}</SecurityStatus>}>
    {facts === 'failed' && <SecurityReadFailure i18n={i18n} onRetry={() => { setFacts(undefined); setAttempt(value => value + 1); }} />}
    {!facts && <p className="security-feedback" role="status">{t('security.loading')}</p>}
    {feedback && <p className="security-feedback" role="alert">{t(feedback)}</p>}
    <SecurityRow title={t('cu.enable')}
      description={<>{t('cu.enableHint')}{snapshot && !ready && <> {t(snapshot.helper.ready ? 'cu.hotkeyUnavailable' : 'cu.helperUnavailable')}</>}</>}
      action={<Switch aria-label={t('cu.enable')} checked={enabled}
        disabled={!snapshot || (!enabled && !ready) || saving}
        onCheckedChange={() => { void save(policy => ({ ...policy, enabled: !enabled })); }} />} />
    <SecurityRow title={t('cu.shortcut')} description={t('cu.shortcutHint')}
      action={<><kbd className="security-key">{computerUseShortcutLabel}</kbd>
        {hotkey !== undefined && <SecurityStatus tone={hotkey ? 'ok' : 'warn'}>{t(hotkey ? 'cu.shortcutReady' : 'cu.shortcutMissing')}</SecurityStatus>}</>} />
    <SecurityRow title={t('cu.allowlist')} description={t('cu.allowlistHint')}
      action={snapshot && <button type="button" ref={addButton} className="security-button" disabled={saving}
        aria-expanded={editing} onClick={() => { if (!editing) setEditing(true); }}><PeerIcon name="plus" size={14} />{t('cu.add')}</button>}>
      <ul className="security-list">
        {snapshot?.policy.allowed_apps.map(app => <li key={app.bundle_id}>
          <SecurityStatus tone="ok"><strong>{app.display_name}</strong> <span>{app.bundle_id}</span></SecurityStatus>
          <button type="button" className="security-button" data-variant="danger"
            aria-label={t('cu.removeNamed', { name: app.display_name })} disabled={saving}
            onClick={() => { void save(policy => ({
              ...policy,
              allowed_apps: policy.allowed_apps.filter(entry => entry.bundle_id !== app.bundle_id),
              bot_apps: Object.fromEntries(Object.entries(policy.bot_apps).map(([bot, apps]) => [bot, apps.filter(id => id !== app.bundle_id)])),
            })).then(removed => { if (removed) addButton.current?.focus({ preventScroll: true }); }); }}>{t('cu.remove')}</button>
        </li>)}
        {snapshot && !snapshot.policy.allowed_apps.length && <li><p>{t('cu.noApps')}</p></li>}
        <li className="security-list-note"><SecurityStatus><span>{t('cu.permanent')} · {t('cu.protected')}</span></SecurityStatus></li>
      </ul>
      {editing && <form className="security-editor" onChange={() => setDraftDirty(true)} onSubmit={event => { void addApp(event); }}>
        <label>{t('cu.appId')}<input name="bundle" required spellCheck={false} maxLength={256} /></label>
        <label>{t('cu.appName')}<input name="name" maxLength={128} /></label>
        <label>{t('cu.appExecutable')}<input name="executable" type="file" title={t('cu.appExecutableHint')} required /></label>
        <button type="submit" className="security-button" data-variant="quiet" disabled={saving || !snapshot}>{t('security.save')}</button>
        <button type="button" className="security-button" disabled={saving} onClick={closeEditor}>{t('security.cancel')}</button>
      </form>}
    </SecurityRow>
    <SecurityRow title={t('cu.preflight')} description={t('cu.preflightHint')}
      action={<>
        {preflight && <SecurityStatus tone={preflight.accessibility === 'granted' && preflight.screen_capture === 'granted' ? 'ok' : 'muted'}>
          <span>{t('cu.accessibility')} · {t(`cu.${preflight.accessibility}`)} · {t('cu.screen')} · {t(`cu.${preflight.screen_capture}`)}</span>
        </SecurityStatus>}
        <button type="button" className="security-button" data-variant="quiet" disabled={!snapshot || checking}
          aria-busy={checking} onClick={() => { void checkPermissions(); }}>{t('cu.check')}</button>
      </>} />
  </SecuritySection>;
}
