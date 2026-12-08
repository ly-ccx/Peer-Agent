import { useId, useLayoutEffect, useRef, useState, type FormEvent, type RefObject } from 'react';
import type { RuntimeInstanceProbeResult, RuntimeInstanceSettings } from '@peer-agent/protocol';
import { MotionDetails } from '../app/components/MotionDetails';
import { Overlay } from '../app/components/Overlay';
import { clientApi } from '../clientApi';
import { Switch } from '../ui/boolean-controls';
import { CopyButton } from '../ui/CopyButton';
import { PeerIcon } from '../ui/icons';
import { engineDetails, runtimeReason } from './runtimeCatalog';
import { runtimeFieldLabels } from './RuntimeEngineDetail';
import { EngineMark, EngineState, isLocal, RuntimeWizardCatalog } from './RuntimeWizardCatalog';
import { newRuntimeInstance, runtimeProtocol, type RuntimeDirectoryEntry } from './runtimeDirectoryState';
import { probeRuntimeDirectory, refreshAfterRuntimeWrite } from './useRuntimeDirectory';
import './add-runtime-wizard.css';

type Step = 1 | 2 | 3;

// These presets use the vendor CLI, which can differ from the ACP Registry wrapper.
const PRESET_INSTALL_COMMANDS = new Map([
  ['codex', 'npm install -g @openai/codex'],
  ['claude_code', 'npm install -g @anthropic-ai/claude-code@latest'],
  ['gemini_cli', 'npm install -g @google/gemini-cli'],
  ['qwen_code', 'npm install -g @qwen-code/qwen-code'],
]);

function WizardConfiguration({ entry, draft, setDraft, zh, busy, checking, open, onProbe, onBack, onSubmit }: {
  entry: RuntimeDirectoryEntry; draft: RuntimeInstanceSettings; setDraft: (value: RuntimeInstanceSettings) => void;
  zh: boolean; busy: boolean; checking: boolean; open: boolean;
  onProbe: () => void; onBack: () => void; onSubmit: (event: FormEvent) => void;
}) {
  const { manifest } = entry;
  const custom = manifest.category === 'custom_acp';
  const local = isLocal(entry);
  const auth = manifest.authModes.find(mode => mode.id === draft.authMode);
  const hint = manifest.discovery.installHint;
  const registryCommand = hint && /^(?:npx |uvx )/.test(hint) ? hint : undefined;
  const command = registryCommand ?? PRESET_INSTALL_COMMANDS.get(manifest.id);
  const missingPath = !manifest.discovery.binaryNames.length;
  const automaticPath = entry.probe?.installationPath ?? manifest.discovery.binaryNames[0];
  return <form className="runtime-wizard-configuration" onSubmit={onSubmit}>
    <div className="runtime-wizard-hero">
      <EngineMark entry={entry} />
      <div><strong>{manifest.displayName}</strong><small>{runtimeProtocol[manifest.transport]}</small></div>
      <EngineState entry={entry} zh={zh} />
    </div>
    {!local && !custom && <section className="runtime-wizard-install">
      <div>
        <span>{registryCommand ? (zh ? '按官方分发指引安装或启动 ACP，再填写本机可执行文件路径。' : 'Use the official distribution command, then enter the local executable path.')
          : (zh ? '安装引擎并完成本机登录后，重新探测。' : 'Install and sign in to the engine, then probe again.')}</span>
        {!missingPath && <button type="button" className="ui-button is-ghost" disabled={busy || checking} onClick={onProbe}>
          {checking ? (zh ? '正在探测…' : 'Probing…') : (zh ? '重新探测' : 'Probe again')}</button>}
      </div>
      {command ? <div className="runtime-wizard-command"><code>{command}</code>
        <CopyButton text={command} zh={zh} showLabel className="ui-button is-ghost" /></div>
        : hint && <p>{hint}</p>}
    </section>}
    <label className="runtime-wizard-field"><span>{zh ? '实例名称' : 'Instance name'}</span>
      <input className="ui-input" data-wizard-name required maxLength={160} value={draft.displayName}
        onChange={event => setDraft({ ...draft, displayName: event.target.value })} /></label>
    {manifest.authModes.length > 1 && <label className="runtime-wizard-field">
      <span>{zh ? '认证方式' : 'Authentication'}</span>
      <select className="ui-input" value={draft.authMode} onChange={event => {
        const next = manifest.authModes.find(mode => mode.id === event.target.value);
        if (next) setDraft({ ...draft, authMode: next.id, configDir: undefined });
      }}>{manifest.authModes.map(mode => <option key={mode.id} value={mode.id}>{mode.label}</option>)}</select>
    </label>}
    <MotionDetails className="runtime-wizard-details" open={open || undefined}>
      <summary><PeerIcon name="chevronRight" size={13} />{zh ? '路径与独立账号目录' : 'Executable & account directory'}</summary>
      <div className="runtime-wizard-fields">
        {manifest.settingsSchema.map(field => {
          if (field.key === 'configDir' && !auth?.configDirEnv) return null;
          const label = runtimeFieldLabels[field.key][zh ? 0 : 1];
          const value = draft[field.key] ?? field.default;
          return <label key={field.key} className="runtime-wizard-field"><span>{label}</span>
            {field.key === 'launchArgs' ? <select className="ui-input" value={draft.launchArgs?.[0] ?? ''}
              onChange={event => setDraft({ ...draft, launchArgs: event.target.value ? [event.target.value] : [] })}>
              <option value="">{zh ? '使用默认参数' : 'Use default arguments'}</option>
              {['acp', '--acp', '--experimental-acp'].map(arg => <option key={arg}>{arg}</option>)}
            </select> : field.key === 'idleReleaseMinutes' ? <input className="ui-input" type="number" required min={5} max={1440}
              value={String(value ?? '')} onChange={event => setDraft({ ...draft, idleReleaseMinutes: Number(event.target.value) })} />
              : <input className="ui-input" value={typeof value === 'string' ? value : ''}
                placeholder={field.key === 'binaryPath' ? automaticPath : auth?.configDirEnv}
                onChange={event => setDraft({ ...draft, [field.key]: event.target.value })} />}
          </label>;
        })}
      </div>
    </MotionDetails>
    <footer className="runtime-wizard-footer">
      <span>{auth?.id === 'byos' ? (zh ? '接入时沿用本机 CLI 登录态' : 'Uses the existing CLI sign-in') : auth?.label}</span>
      <div><button type="button" className="ui-button is-ghost" disabled={busy} onClick={onBack}>{zh ? '上一步' : 'Back'}</button>
        <button type="submit" className="ui-button is-primary" disabled={busy || !draft.displayName.trim() || (missingPath && !draft.binaryPath?.trim())}>
          {zh ? '测试并接入' : 'Test and connect'}</button></div>
    </footer>
  </form>;
}

function ProbeChecklist({ probe, busy, zh }: { probe?: RuntimeInstanceProbeResult; busy: boolean; zh: boolean }) {
  const pending = busy ? (zh ? '正在探测…' : 'Probing…') : (zh ? '尚未确认' : 'Unconfirmed');
  const rows = [
    [zh ? '定位本机可执行文件' : 'Locate executable', probe?.installationPath],
    [zh ? '协议握手与本机登录态检查' : 'Protocol handshake & sign-in', [probe?.protocol, probe?.version].filter(Boolean).join(' · ')],
    [zh ? '同步可用模型与能力' : 'Read models & capabilities',
      probe?.capabilities && (zh ? `${probe.capabilities.models.length} 个模型` : `${probe.capabilities.models.length} models`)],
  ];
  return <dl className="runtime-wizard-checklist" aria-busy={busy || undefined}>
    {rows.map(([label, fact]) => <div key={label} data-observed={!!fact}>
      <dt><PeerIcon name={fact ? 'check' : busy ? 'loader' : 'minus'} size={15}
        className={!fact && busy ? 'motion-spin' : undefined} />{label}</dt>
      <dd title={fact || undefined}>{fact || pending}</dd>
    </div>)}
  </dl>;
}

export function AddRuntimeWizard({ catalog, entries, checking, revision, zh, trigger, onClose, onSaved }: {
  catalog: readonly RuntimeDirectoryEntry[]; entries: readonly RuntimeDirectoryEntry[]; checking: ReadonlySet<string>;
  revision: number; zh: boolean; trigger: RefObject<HTMLButtonElement | null>; onClose: () => void; onSaved: (id: string) => void;
}) {
  const defaultLabelId = useId();
  const [step, setStep] = useState<Step>(1);
  const [selected, setSelected] = useState<RuntimeDirectoryEntry>();
  const [draft, setDraft] = useState<RuntimeInstanceSettings>();
  const [baseRevision, setBaseRevision] = useState(revision);
  const [saved, setSaved] = useState<RuntimeInstanceSettings>();
  const [probe, setProbe] = useState<RuntimeInstanceProbeResult>();
  const [busy, setBusy] = useState(false);
  const [makeDefault, setMakeDefault] = useState(false);
  const [error, setError] = useState<string>();
  const pending = useRef(false);
  const stage = useRef<HTMLDivElement>(null);
  const entry = entries.find(row => row.instance.instanceId === selected?.instance.instanceId) ?? selected;

  useLayoutEffect(() => {
    const clip = stage.current;
    const pane = clip?.querySelector<HTMLElement>('.is-current');
    if (!clip || !pane) return;
    const measure = () => { clip.style.height = `${pane.offsetHeight}px`; };
    measure();
    const observer = typeof ResizeObserver === 'undefined' ? undefined : new ResizeObserver(measure);
    observer?.observe(pane);
    pane.querySelector<HTMLElement>(step === 1 ? 'input' : step === 2 ? '[data-wizard-name]' : '[data-wizard-result]')
      ?.focus({ preventScroll: true });
    return () => observer?.disconnect();
  }, [step]);

  function choose(row: RuntimeDirectoryEntry, quick = false) {
    if (!quick && draft?.manifestId === row.manifest.id) { setStep(2); return; }
    const configured = entries.filter(entry => entry.source === 'configured' && entry.manifest.id === row.manifest.id);
    const clone = configured.length > 0;
    const initial = newRuntimeInstance(row.manifest, clone ? `account-${crypto.randomUUID()}` : row.instance.instanceId);
    const next = {
      ...initial,
      displayName: clone ? `${row.manifest.displayName} · ${zh ? '账号' : 'Account'} ${configured.length + 1}` : initial.displayName,
    };
    setSelected(row);
    setDraft(next);
    setBaseRevision(revision);
    setSaved(undefined);
    setMakeDefault(false);
    setProbe(undefined);
    setError(undefined);
    if (quick) void save(next, revision);
    else setStep(2);
  }

  async function run(operation: () => Promise<void>) {
    if (pending.current) return;
    pending.current = true;
    setBusy(true);
    setError(undefined);
    try { await operation(); }
    catch { setError('peer_core_not_ready'); }
    finally { pending.current = false; setBusy(false); }
  }

  async function save(value: RuntimeInstanceSettings, expectedRevision: number) {
    await run(async () => {
      setProbe(undefined);
      setStep(3);
      const result = await clientApi.runtimeInstancesUpsert({ instance: value, expectedRevision });
      if (!result.ok) { setError(result.code); return; }
      const id = result.value.instance.instanceId;
      setSaved(result.value.instance);
      setBaseRevision(result.value.revision);
      onSaved(id);
      await refreshAfterRuntimeWrite();
      const observed = await probeRuntimeDirectory([id]);
      setProbe(observed?.find(item => item.instanceId === id));
    });
  }

  async function reload() {
    await run(async () => {
      const latest = await refreshAfterRuntimeWrite();
      if (latest.error || !latest.snapshot) { setError('RUNTIME_INSTANCE_REVISION_CONFLICT'); return; }
      const stored = latest.snapshot.instances.find(row => row.instanceId === draft?.instanceId);
      if (draft && stored && !saved) {
        // Another window connected the preset. Keep the draft as a separate account.
        setDraft({ ...draft, instanceId: `account-${crypto.randomUUID()}` });
      } else if (saved && !stored) {
        setSaved(undefined);
        setProbe(undefined);
      }
      setBaseRevision(latest.snapshot.revision);
      if (!makeDefault) setStep(2);
    });
  }

  function finish(requestClose: () => void) {
    if (!saved) return;
    if (!makeDefault) { requestClose(); return; }
    void run(async () => {
      const receipt = await clientApi.runtimeInstancesSetDefault({ instanceId: saved.instanceId, expectedRevision: baseRevision });
      if (!receipt.ok) { setError(receipt.code); return; }
      await refreshAfterRuntimeWrite();
      pending.current = false;
      requestClose();
    });
  }

  function pane(id: Step) {
    return {
      className: `runtime-wizard-pane${step === id ? ' is-current' : ''}`,
      'data-position': id < step ? 'past' : id > step ? 'future' : 'current',
      inert: step !== id,
      'aria-hidden': step !== id || undefined,
    };
  }

  const title = zh ? '接入执行引擎' : 'Connect an execution engine';
  const labels = zh ? ['选择引擎', '命名与配置', '连通探测'] : ['Choose engine', 'Name & configure', 'Probe connection'];
  const configuredInAttempt = saved && step === 3;
  const ready = configuredInAttempt && probe?.admitted;
  const conflict = error === 'RUNTIME_INSTANCE_REVISION_CONFLICT';
  return <Overlay ariaLabel={title} panelClassName="runtime-wizard" backdropClassName="runtime-wizard-backdrop"
    onClose={onClose} restoreFocusRef={trigger} onRequestClose={() => !pending.current}>
    {({ requestClose }) => <>
      <header className="runtime-wizard-header">
        {step > 1 && <button type="button" className="ui-button is-ghost is-icon" aria-label={zh ? '上一步' : 'Back'}
          disabled={busy || conflict} onClick={() => { setError(undefined); setStep(step === 3 ? 2 : saved ? 3 : 1); }}><PeerIcon name="arrowLeft" size={15} /></button>}
        <div><h2>{step === 1 || !entry ? title : step === 2
          ? (zh ? `配置 ${entry.manifest.displayName}` : `Configure ${entry.manifest.displayName}`)
          : entry.manifest.displayName}</h2>
          <ol className="runtime-wizard-steps">{labels.map((label, index) => <li key={label}
            aria-current={step === index + 1 ? 'step' : undefined} data-done={step > index + 1}>
            {index + 1} {label}</li>)}</ol></div>
        <button type="button" className="ui-button is-ghost is-icon" aria-label={zh ? '关闭' : 'Close'}
          disabled={busy} onClick={requestClose}><PeerIcon name="close" size={16} /></button>
      </header>
      <div className="runtime-wizard-stage" data-step={step} ref={stage}>
        <div {...pane(1)}><RuntimeWizardCatalog catalog={catalog} entries={entries} zh={zh} disabled={busy}
          select={row => choose(row)} quickEnable={row => choose(row, true)} /></div>
        {entry && draft && <div {...pane(2)}>
          <WizardConfiguration key={draft.instanceId} entry={entry} draft={draft} setDraft={setDraft} zh={zh} busy={busy}
            checking={checking.has(entry.instance.instanceId)} open={entry.manifest.category === 'custom_acp' || !entry.manifest.discovery.binaryNames.length}
            onProbe={() => void run(async () => {
              await probeRuntimeDirectory([entry.instance.instanceId]);
              await refreshAfterRuntimeWrite();
            })}
            onBack={() => setStep(saved ? 3 : 1)} onSubmit={event => {
              event.preventDefault();
              void save({ ...draft, displayName: draft.displayName.trim(),
                binaryPath: draft.binaryPath?.trim() || undefined, configDir: draft.configDir?.trim() || undefined }, baseRevision);
            }} />
        </div>}
        <div {...pane(3)}>
          <p className="runtime-wizard-result" tabIndex={-1} data-wizard-result role="status">
            {busy && !saved ? (zh ? '正在保存实例…' : 'Saving instance…')
              : ready ? (zh ? '引擎已接入，可用于新对话。' : 'Connected and available for new chats.')
              : saved ? (zh ? '配置已保存。' : 'Configuration saved.')
              : (zh ? '配置尚未确认保存。' : 'The configuration save is unconfirmed.')}
          </p>
          <ProbeChecklist probe={probe} busy={busy} zh={zh} />
          {saved && !busy && !probe?.admitted && <p role="status">{probe && entry
            ? engineDetails({ ...entry, probe }, zh)
            : runtimeReason('runtime_probe_unavailable', zh)}</p>}
          {error && <div className="runtime-wizard-error" role="alert">{runtimeReason(error, zh)}
            {conflict && <button type="button" className="ui-button is-ghost" onClick={() => void reload()}>
              {zh ? '重载最新配置' : 'Reload latest configuration'}</button>}</div>}
          {ready && <div className="runtime-wizard-default">
            <span id={defaultLabelId}>{zh ? '设为新对话默认引擎' : 'Set as default engine for new chats'}</span>
            <Switch aria-labelledby={defaultLabelId} checked={makeDefault} disabled={busy}
              onCheckedChange={checked => { setMakeDefault(checked); setError(undefined); }} />
          </div>}
          <footer className="runtime-wizard-footer">
            <button type="button" className="ui-button is-ghost" disabled={busy || conflict || !draft}
              onClick={() => { setError(undefined); setStep(2); }}>{zh ? '修改配置' : 'Edit configuration'}</button>
            <button type="button" className="ui-button is-primary" disabled={!saved || busy || (makeDefault && (!ready || conflict))}
              onClick={() => finish(requestClose)}>{zh ? '完成' : 'Done'}</button>
          </footer>
        </div>
      </div>
    </>}
  </Overlay>;
}
