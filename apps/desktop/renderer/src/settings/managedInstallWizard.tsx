import type { ManagedInstallSummary, RuntimeInstallPhase, RuntimeInstallProgress, RuntimeInstanceProbeResult } from '@peer-agent/protocol';
import { MotionDetails } from '../app/components/MotionDetails';
import { CopyButton } from '../ui/CopyButton';
import { PeerIcon } from '../ui/icons';

const GENERIC_LOGIN = /native sign-in flow/i;

export function managedInstallCopy(install: ManagedInstallSummary, zh: boolean) {
  const version = install.version ? `v${install.version}` : '';
  const packageName = install.label ?? (zh ? '官方包' : 'the official package');
  const title = zh
    ? '尚未检测到本机 CLI，可直接一键安装到 Peer 受管目录'
    : 'No local CLI yet. Install it into Peer’s managed directory.';
  const isolation = zh ? '不污染系统环境' : 'without changing the system';
  const tail = zh ? '装完自动握手探测。' : 'Peer probes the handshake when it finishes.';
  const body = install.kind === 'npm'
    ? (zh
      ? `将通过本机 npm 隔离预装 ${packageName}（${version} · ${isolation}），${tail}`
      : `Peer will isolate ${packageName} with the local npm (${version}, ${isolation}), then probe.`)
    : install.kind === 'uvx'
      ? (zh
        ? `将通过本机 uv 隔离预装 ${packageName}（${version} · ${isolation}），${tail}`
        : `Peer will isolate ${packageName} with the local uv (${version}, ${isolation}), then probe.`)
      : (zh
        ? `将从官方源下载并隔离部署（${version} · ${isolation}），${tail}`
        : `Peer will download the official package (${version}, ${isolation}) into an isolated directory, then probe.`);
  return {
    title,
    body: body.replace('（ · ', '（').replace('(, ', '('),
    action: zh ? '一键安装并接入' : 'Install and connect',
    manual: zh ? '查看手动安装与官网指引' : 'Manual install and website',
    probe: zh ? '重新探测' : 'Probe again',
  };
}

export function specificLoginHint(hint?: string) {
  const text = hint?.trim();
  return text && !GENERIC_LOGIN.test(text) ? text : undefined;
}

export function needsRuntimeLogin(probe?: RuntimeInstanceProbeResult) {
  if (!probe) return false;
  return [probe.diagnostic, probe.admissionCode, ...(probe.admissionBlockers ?? []).map(item => item.code)]
    .some(code => code === 'runtime_acp_auth_required' || code === 'unauthenticated'
      || /(?:^|_)(?:auth|login)_required$/i.test(code ?? ''));
}

export function formatInstallAmount(
  progress?: Pick<RuntimeInstallProgress, 'downloadedBytes' | 'totalBytes' | 'percent'>,
  zh = true,
) {
  if (!progress || progress.downloadedBytes == null) return undefined;
  const downloaded = megabytes(progress.downloadedBytes);
  if (progress.totalBytes == null) return zh ? `已下载 ${downloaded} MB` : `${downloaded} MB downloaded`;
  const percent = progress.percent ?? (progress.totalBytes > 0
    ? Math.min(100, Math.round(progress.downloadedBytes * 100 / progress.totalBytes))
    : 0);
  return `${downloaded} / ${megabytes(progress.totalBytes)} MB · ${percent}%`;
}

function megabytes(bytes: number) {
  return (bytes / (1024 * 1024)).toFixed(1);
}

export type InstallStepState = 'pending' | 'active' | 'done' | 'failed';

export function installStepStates(input: {
  phase?: RuntimeInstallPhase;
  /** Last phase that was still running when the install reported failure. */
  phaseBeforeFailure?: RuntimeInstallPhase;
  failed: boolean;
  cached: boolean;
  probing: boolean;
  probe?: RuntimeInstanceProbeResult;
}): InstallStepState[] {
  const reported = input.phase ?? 'preparing';
  const phase = reported === 'failed' ? (input.phaseBeforeFailure ?? 'preparing') : reported;
  const downloadDone = input.cached || phase === 'extracting' || phase === 'installing_package' || phase === 'done';
  const deployDone = phase === 'done';
  const states: InstallStepState[] = ['pending', 'pending', 'pending', 'pending'];
  if (input.failed && !downloadDone) return ['failed', 'pending', 'pending', 'pending'];
  if (input.failed && !deployDone) return ['done', 'failed', 'pending', 'pending'];
  states[0] = downloadDone ? 'done' : 'active';
  states[1] = deployDone ? 'done' : downloadDone ? 'active' : 'pending';
  if (!deployDone) return states;
  if (!input.probe) {
    states[2] = input.probing ? 'active' : 'pending';
    return states;
  }
  // Sign-in still outstanding is not a failed handshake. A known protocol
  // means the engine answered; the last step stays pending until models exist.
  if (!input.probing && needsRuntimeLogin(input.probe)) {
    states[2] = input.probe.protocol ? 'done' : 'pending';
    states[3] = 'pending';
    return states;
  }
  // A finished probe that never produced a handshake is a failure. Leaving the
  // last step active paints a spinner that cannot end.
  if (!input.probing && handshakeFailed(input.probe)) {
    states[2] = 'failed';
    states[3] = 'pending';
    return states;
  }
  states[2] = 'done';
  states[3] = input.probe.capabilities ? 'done' : input.probing ? 'active' : 'pending';
  return states;
}

function handshakeFailed(probe: RuntimeInstanceProbeResult) {
  return !probe.capabilities && (!probe.protocol || Boolean(probe.diagnostic));
}

export function ManagedInstallOffer({ install, zh, busy, checking, manualOpen, onProbe, onOpenWebsite }: {
  install: ManagedInstallSummary;
  zh: boolean;
  busy: boolean;
  checking: boolean;
  manualOpen: boolean;
  onProbe: () => void;
  onOpenWebsite?: (url: string) => void;
}) {
  const copy = managedInstallCopy(install, zh);
  const login = specificLoginHint(install.loginHint);
  return <section className="runtime-wizard-install">
    <div>
      <div>
        <strong>{copy.title}</strong>
        <p>{copy.body}</p>
      </div>
      <button type="button" className="ui-button is-ghost" disabled={busy || checking} onClick={onProbe}>
        {checking ? (zh ? '正在探测…' : 'Probing…') : copy.probe}
      </button>
    </div>
    <MotionDetails className="runtime-wizard-manual" open={manualOpen || undefined}>
      <summary><PeerIcon name="chevronRight" size={13} />{copy.manual}</summary>
      <div className="runtime-wizard-manual-body">
        {install.manualCommand && <div className="runtime-wizard-command">
          <code>{install.manualCommand}</code>
          <CopyButton text={install.manualCommand} zh={zh} showLabel className="ui-button is-ghost" />
        </div>}
        {install.website && <button type="button" className="ui-button is-ghost" onClick={() => onOpenWebsite?.(install.website!)}>
          {zh ? '打开官网' : 'Open website'}
        </button>}
        {login && <p>{login}</p>}
        {!install.manualCommand && !install.website && <p>{zh ? '此引擎由 Peer 从官方源隔离安装。' : 'Peer installs this engine from its official source.'}</p>}
      </div>
    </MotionDetails>
  </section>;
}

export function ManagedInstallAction({ zh, disabled, onClick }: {
  zh: boolean;
  disabled: boolean;
  onClick: () => void;
}) {
  return <button type="button" className="ui-button is-primary" disabled={disabled} onClick={onClick}>
    <PeerIcon name="download" size={15} />{zh ? '一键安装并接入' : 'Install and connect'}
  </button>;
}

export function installStatusLine(input: {
  zh: boolean;
  failed: boolean;
  installed: boolean;
  connecting: boolean;
  version?: string;
}) {
  if (input.failed) return input.zh ? '受管安装未完成' : 'Managed install did not finish';
  if (input.installed) {
    const version = input.version?.trim().replace(/^v/, '');
    const tail = version ? ` · v${version}` : '';
    return input.zh ? `已安装至 Peer 受管目录${tail}` : `Installed in Peer’s managed directory${tail}`;
  }
  if (input.connecting) return input.zh ? '受管隔离安装 · 正在连接协议' : 'Managed isolated install · connecting the protocol';
  return input.zh ? '受管隔离安装 · 不影响系统环境' : 'Managed isolated install · leaves the system unchanged';
}

export function installFootNote(zh: boolean, connecting: boolean, phase?: RuntimeInstallPhase) {
  if (connecting) return zh ? '正在探测协议版本与模型列表…' : 'Probing the protocol version and model list…';
  if (phase === 'verifying') return zh ? '校验通过后将自动开始握手' : 'The handshake starts after verification.';
  return zh ? '正在从官方源获取运行包…' : 'Fetching the official package…';
}

export type InstallOutcomeTone = 'ready' | 'handshake' | 'login' | 'failed';

export function installOutcomeCopy(kind: InstallOutcomeTone, zh: boolean) {
  const copy = {
    ready: [
      ['引擎已安装并接入，可用于新对话', '后续对话可直接在底部执行引擎胶囊中选择使用。'],
      ['Installed and ready for new chats.', 'Choose it from the execution engine capsule in a new chat.'],
    ],
    handshake: [
      ['引擎已安装，协议握手已完成', '可以完成接入，或返回修改配置后再探测。'],
      ['Installed. The protocol handshake finished.', 'Finish setup, or edit the configuration and probe again.'],
    ],
    login: [
      ['引擎已安装完成，还差一步完成登录', '完成官方登录后，再探测一次即可接入。'],
      ['Installed. One sign-in step remains.', 'Sign in with the official account, then probe again.'],
    ],
    failed: [
      ['官方运行包校验或部署未能完成', '请检查网络连通性后重试，或直接指定本机已安装的 CLI 路径。'],
      ['The official package could not be verified or deployed.', 'Check the network and retry, or point Peer at a local CLI.'],
    ],
  }[kind];
  const [title, detail] = zh ? copy[0] : copy[1];
  return { title, detail };
}

function versionFact(version?: string | null) {
  const text = version?.trim();
  if (!text) return undefined;
  return text.startsWith('v') ? text : `v${text}`;
}

function failureFact(phase: RuntimeInstallPhase | undefined, detail: string | undefined, zh: boolean) {
  const text = detail?.trim();
  if (text && text.length <= 16) return text;
  if (phase === 'extracting' || phase === 'installing_package') return zh ? '解压受阻' : 'Extract blocked';
  if (phase === 'downloading' || phase === 'verifying') return zh ? '下载受阻' : 'Download blocked';
  return zh ? '未能完成' : 'Did not finish';
}

function downloadMeter(progress: RuntimeInstallProgress | undefined, active: boolean) {
  if (!active) return undefined;
  const known = progress?.totalBytes != null
    && (progress.phase === 'downloading' || progress.phase === 'verifying');
  if (!known) return { indeterminate: true as const };
  const percent = progress.percent ?? (progress.totalBytes && progress.downloadedBytes != null
    ? Math.min(100, Math.round(progress.downloadedBytes * 100 / progress.totalBytes))
    : 0);
  return { indeterminate: false as const, percent };
}

export function ManagedInstallSteps({ zh, progress, failed, cached, probing, probe, phaseBeforeFailure, transport }: {
  zh: boolean;
  progress?: RuntimeInstallProgress;
  failed: boolean;
  cached: boolean;
  probing: boolean;
  probe?: RuntimeInstanceProbeResult;
  phaseBeforeFailure?: RuntimeInstallPhase;
  transport?: string;
}) {
  const labels = zh
    ? ['下载并校验官方运行包', '隔离部署到 Peer 受管目录', '协议握手与本机登录态检查', '同步可用模型与能力']
    : ['Download and verify the official package', 'Deploy into Peer’s managed directory', 'Handshake and local sign-in', 'Sync models and capabilities'];
  const states = installStepStates({ phase: progress?.phase, phaseBeforeFailure, failed, cached, probing, probe });
  const failedPhase = progress?.phase === 'failed' ? phaseBeforeFailure : progress?.phase;
  const amount = formatInstallAmount(progress, zh);
  const handshake = [probe?.protocol, versionFact(probe?.version)].filter(Boolean).join(' · ');
  const loginNeeded = needsRuntimeLogin(probe);
  const loginFact = zh ? '待登录' : 'Sign in required';
  const handshakeFact = loginNeeded
    ? (probe?.protocol ? `${probe.protocol} · ${loginFact}` : loginFact)
    : handshake || undefined;
  const deployDetail = progress?.detail?.trim();
  const deployVersion = deployDetail && /^v?\d+\.\d+/.test(deployDetail) ? versionFact(deployDetail) : undefined;
  const packageBytes = progress?.totalBytes ?? progress?.downloadedBytes;
  const facts = [
    states[0] === 'done'
      ? (cached ? (zh ? '已命中缓存' : 'Cache hit') : packageBytes != null ? `${megabytes(packageBytes)} MB` : undefined)
      : states[0] === 'failed' ? failureFact(failedPhase, progress?.detail, zh) : amount,
    states[1] === 'done' ? (deployVersion ?? (zh ? '已隔离部署' : 'Isolated'))
      : states[1] === 'active' ? (deployVersion ?? (deployDetail && deployDetail !== '已命中受管缓存' ? deployDetail : undefined))
      : states[1] === 'failed' ? failureFact(failedPhase, progress?.detail, zh) : undefined,
    states[2] === 'done' ? handshakeFact
      : states[2] === 'failed' ? (probe?.diagnostic === 'runtime_probe_timeout' ? (zh ? '检测超时' : 'Timed out') : (zh ? '握手未完成' : 'Handshake failed'))
      : states[2] === 'pending' && loginNeeded ? loginFact
      : states[2] === 'active' ? (probe?.protocol || transport) : undefined,
    states[3] === 'done' && probe?.capabilities
      ? (zh ? `${probe.capabilities.models.length} 个模型` : `${probe.capabilities.models.length} models`) : undefined,
  ];
  return <div className="runtime-wizard-tray">
    <ol className="runtime-wizard-progress" aria-busy={states.includes('active') || undefined} tabIndex={-1} data-wizard-result>
      {labels.map((label, index) => {
        const state = states[index]!;
        const meter = index === 0 ? downloadMeter(progress, state === 'active') : state === 'active' ? { indeterminate: true as const } : undefined;
        return <li key={label} data-state={state}>
          <span className="runtime-wizard-node"><StepIcon state={state} /></span>
          <div className="runtime-wizard-step-body">
            <div className="runtime-wizard-step-row">
              <span className="runtime-wizard-step-label">{label}</span>
              {facts[index] && <span className="runtime-wizard-step-fact">{facts[index]}</span>}
            </div>
            {meter && <i className={`runtime-wizard-meter${meter.indeterminate ? ' is-indeterminate' : ''}`} role="progressbar"
              aria-valuemin={0} aria-valuemax={100}
              aria-valuenow={meter.indeterminate ? undefined : meter.percent}
              aria-label={facts[index] || label}>
              <b style={meter.indeterminate ? undefined : { width: `${meter.percent}%` }} />
            </i>}
          </div>
        </li>;
      })}
    </ol>
  </div>;
}

export function PendingMark() {
  return <svg className="runtime-wizard-pending" width="16" height="16" viewBox="0 0 16 16" fill="none" aria-hidden="true">
    <circle cx="8" cy="8" r="5.5" stroke="currentColor" strokeWidth="1.25" opacity="0.45" />
    <circle cx="8" cy="8" r="1.6" fill="currentColor" opacity="0.55" />
  </svg>;
}

function StepIcon({ state }: { state: InstallStepState }) {
  if (state === 'pending') return <PendingMark />;
  const name = state === 'done' ? 'check' : state === 'failed' ? 'close' : 'loader';
  const size = state === 'done' ? 12 : state === 'failed' ? 11 : 13;
  return <PeerIcon name={name} size={size} className={state === 'active' ? 'motion-spin' : undefined} />;
}

function OutcomeGlyph({ tone }: { tone: InstallOutcomeTone }) {
  if (tone === 'ready' || tone === 'handshake') {
    return <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <circle cx="12" cy="12" r="9" /><path d="m9 12 2 2 4-4" />
    </svg>;
  }
  return <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
    <circle cx="12" cy="12" r="9" /><path d="M12 8v5" /><circle cx="12" cy="16.5" r="0.6" fill="currentColor" stroke="none" />
  </svg>;
}

export function InstallOutcome({ tone, zh, title, detail, copyText, website, onOpenWebsite }: {
  tone: InstallOutcomeTone;
  zh: boolean;
  title?: string;
  detail?: string;
  copyText?: string;
  website?: string;
  onOpenWebsite?: (url: string) => void;
}) {
  const copy = installOutcomeCopy(tone, zh);
  return <section className="runtime-wizard-outcome" data-tone={tone} role={tone === 'failed' ? 'alert' : 'status'}>
    <OutcomeGlyph tone={tone} />
    <div>
      <strong>{title || copy.title}</strong>
      <span>{detail || copy.detail}</span>
      {(copyText || website) && <div className="runtime-wizard-outcome-actions">
        {copyText && <CopyButton text={copyText} zh={zh} showLabel className="ui-button is-ghost" />}
        {website && <button type="button" className="ui-button is-ghost" onClick={() => onOpenWebsite?.(website)}>
          {zh ? '打开官网' : 'Open website'}</button>}
      </div>}
    </div>
  </section>;
}
