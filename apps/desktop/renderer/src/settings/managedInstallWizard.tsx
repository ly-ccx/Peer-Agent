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
  return [probe.diagnostic, probe.admissionCode, ...probe.admissionBlockers.map(item => item.code)]
    .some(code => code === 'runtime_acp_auth_required' || code === 'unauthenticated'
      || /(?:^|_)(?:auth|login)_required$/i.test(code ?? ''));
}

export function formatInstallAmount(progress?: Pick<RuntimeInstallProgress, 'downloadedBytes' | 'totalBytes' | 'percent'>) {
  if (!progress || progress.downloadedBytes == null) return undefined;
  const percent = progress.percent ?? (progress.totalBytes
    ? Math.min(100, Math.round(progress.downloadedBytes * 100 / progress.totalBytes))
    : undefined);
  const amount = `${megabytes(progress.downloadedBytes)} / ${progress.totalBytes == null ? '…' : megabytes(progress.totalBytes)} MB`;
  return percent == null ? amount : `${amount} · ${percent}%`;
}

function megabytes(bytes: number) {
  return (bytes / (1024 * 1024)).toFixed(1);
}

export type InstallStepState = 'pending' | 'active' | 'done' | 'failed';

export function installStepStates(input: {
  phase?: RuntimeInstallPhase;
  failed: boolean;
  cached: boolean;
  probing: boolean;
  probe?: RuntimeInstanceProbeResult;
}): InstallStepState[] {
  const phase = input.phase ?? 'preparing';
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
  states[2] = 'done';
  states[3] = input.probe.capabilities ? 'done' : 'active';
  return states;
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

export function ManagedInstallSteps({ zh, progress, failed, cached, probing, probe }: {
  zh: boolean;
  progress?: RuntimeInstallProgress;
  failed: boolean;
  cached: boolean;
  probing: boolean;
  probe?: RuntimeInstanceProbeResult;
}) {
  const labels = zh
    ? ['下载并校验官方运行包', '隔离部署到 Peer 受管目录', '协议握手与本机登录态检查', '同步可用模型与能力']
    : ['Download and verify the official package', 'Deploy into Peer’s managed directory', 'Handshake and local sign-in', 'Sync models and capabilities'];
  const states = installStepStates({ phase: progress?.phase, failed, cached, probing, probe });
  const amount = formatInstallAmount(progress);
  const facts = [
    cached ? (zh ? '已命中受管缓存' : 'Using the managed cache') : amount,
    progress?.phase === 'installing_package' ? progress.detail : undefined,
    [probe?.protocol, probe?.version].filter(Boolean).join(' · ') || undefined,
    probe?.capabilities ? (zh ? `${probe.capabilities.models.length} 个模型` : `${probe.capabilities.models.length} models`) : undefined,
  ];
  return <ol className="runtime-wizard-progress" aria-busy={states.includes('active') || undefined}>
    {labels.map((label, index) => <li key={label} data-state={states[index]}>
      <span><StepIcon state={states[index]} />{label}</span>
      {facts[index] && <small>{facts[index]}</small>}
      {index === 0 && states[index] === 'active' && amount && <i className="runtime-wizard-meter" role="progressbar"
        aria-valuemin={0} aria-valuemax={100} aria-valuenow={progress?.percent ?? 0} aria-label={amount}>
        <b style={{ width: `${progress?.percent ?? 0}%` }} />
      </i>}
    </li>)}
  </ol>;
}

function StepIcon({ state }: { state: InstallStepState }) {
  const name = state === 'done' ? 'check' : state === 'failed' ? 'close' : state === 'active' ? 'loader' : 'minus';
  return <PeerIcon name={name} size={15} className={state === 'active' ? 'motion-spin' : undefined} />;
}

export function installResultCopy(kind: 'ready' | 'handshake' | 'login' | 'failed' | 'working', zh: boolean) {
  const copy = {
    ready: ['引擎已安装并接入，可用于新对话', 'Installed and available for new chats.'],
    handshake: ['引擎已安装，协议握手已完成', 'Installed. The protocol handshake finished.'],
    login: ['引擎已安装完成，还差一步完成登录', 'Installed. One sign-in step remains.'],
    failed: ['安装没有完成', 'The install did not finish.'],
    working: ['正在安装并接入…', 'Installing and connecting…'],
  }[kind];
  return zh ? copy[0] : copy[1];
}
