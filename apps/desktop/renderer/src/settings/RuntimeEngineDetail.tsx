import { extendedEffortLabels } from '@peer-agent/i18n';
import { useId, useRef, useState, type ReactNode } from 'react';
import type { RuntimeDeclaredCapabilities, RuntimeSettingKey, RuntimeSettingSection } from '@peer-agent/protocol';
import { useInteractionLayer } from '../app/hooks/useInteractionLayer';
import { ExecutorIcon, executorKindFromRuntime } from '../project-agent/ExecutorIcon';
import { PeerIcon } from '../ui/icons';
import { acpBoundaryNote, acpCatalogNotice, engineDetails, engineState, engineStatus, quotaSourceLabel } from './runtimeCatalog';
import { bindingForRuntime, runtimeDisplayName, runtimeProtocol, type RuntimeDirectoryEntry } from './runtimeDirectoryState';

export const runtimeFieldLabels: Record<RuntimeSettingKey, readonly [string, string]> = {
  binaryPath: ['可执行文件', 'Executable'],
  configDir: ['隔离配置目录', 'Isolated configuration directory'],
  launchArgs: ['ACP 启动参数', 'ACP launch arguments'],
  idleReleaseMinutes: ['空闲回收阈值（分钟）', 'Idle release threshold (minutes)'],
};
const capabilityLabels: Record<keyof RuntimeDeclaredCapabilities, readonly [string, string]> = {
  directChat: ['直聊', 'Direct chat'],
  workerEpisode: ['Worker 回合', 'Worker turns'],
  persistentThread: ['持久线程', 'Persistent threads'],
  midTurnCancel: ['回合内取消', 'Mid-turn cancellation'],
  approvalBridge: ['审批桥', 'Approval bridge'],
  modelCatalog: ['模型目录', 'Model catalog'],
  usageAccounting: ['用量计量', 'Usage accounting'],
  mcpInjection: ['MCP 接入', 'MCP integration'],
  nativeBrowser: ['原生浏览器', 'Native browser'],
};
const detailTabs = [
  ['overview', '总览与模型', 'Overview & models'],
  ['permissions', '权限与目录', 'Permissions & directories'],
  ['diagnostics', '协议与诊断', 'Protocol & diagnostics'],
] as const;

const REASONING_EFFORT_ORDER = ['off', 'none', 'minimal', 'low', 'medium', 'default', 'high', 'xhigh', 'max', 'ultra', 'persistent'] as const;
const REASONING_EFFORT_ZH: Record<(typeof REASONING_EFFORT_ORDER)[number], string> = {
  off: '关闭',
  none: '无',
  minimal: '极低',
  low: '低',
  medium: '中',
  default: '默认',
  high: '高',
  xhigh: '超高',
  max: extendedEffortLabels.max[0], ultra: extendedEffortLabels.ultra[0], persistent: extendedEffortLabels.persistent[0],
};
const REASONING_EFFORT_EN: Record<(typeof REASONING_EFFORT_ORDER)[number], string> = {
  off: 'Off',
  none: 'None',
  minimal: 'Minimal',
  low: 'Low',
  medium: 'Medium',
  default: 'Default',
  high: 'High',
  xhigh: 'Extra high',
  max: extendedEffortLabels.max[1], ultra: extendedEffortLabels.ultra[1], persistent: extendedEffortLabels.persistent[1],
};

/** Fixed low-to-high order. Chinese uses short labels; English keeps the canonical ids. */
export function formatReasoningEfforts(efforts: readonly string[], zh: boolean): string {
  const rank = new Map<string, number>(REASONING_EFFORT_ORDER.map((effort, index) => [effort, index]));
  const seen = new Set<string>();
  const known: { index: number; label: string }[] = [];
  const extra: string[] = [];
  for (const effort of efforts) {
    const key = effort.trim().toLowerCase();
    if (!key || seen.has(key)) continue;
    seen.add(key);
    const index = rank.get(key);
    if (index === undefined) extra.push(effort.trim());
    else {
      const id = REASONING_EFFORT_ORDER[index]!;
      known.push({ index, label: zh ? REASONING_EFFORT_ZH[id] : REASONING_EFFORT_EN[id] });
    }
  }
  known.sort((left, right) => left.index - right.index);
  return [...known.map(item => item.label), ...extra].join(' · ');
}

export function runtimeCliMissing(entry: RuntimeDirectoryEntry) {
  if (entry.manifest.category === 'builtin') return false;
  if (entry.source === 'discovered') return false;
  if (entry.probe?.diagnostic === 'runtime_model_catalog_timeout') return false;
  return !entry.probe?.installationPath;
}

export function runtimeOffersManagedInstall(entry: RuntimeDirectoryEntry) {
  return runtimeCliMissing(entry)
    && entry.manifest.category !== 'custom_acp'
    && entry.manifest.managedInstall?.supported === true
    && !entry.instance.binaryPath?.trim();
}

export interface RuntimeDetailMenuItem {
  readonly key: string;
  readonly label: string;
  readonly danger?: boolean;
  readonly disabled?: boolean;
  readonly separatorBefore?: boolean;
  readonly onSelect: () => void;
}

export function RuntimeDetailMenu({ zh, items, defaultOpen = false }: {
  zh: boolean; items: readonly RuntimeDetailMenuItem[]; defaultOpen?: boolean;
}) {
  const [open, setOpen] = useState(defaultOpen);
  const trigger = useRef<HTMLButtonElement>(null);
  const menu = useRef<HTMLDivElement>(null);
  useInteractionLayer(open, {
    roots: [menu], trigger, outside: true, closeOnTriggerRemoval: true, onClose: () => setOpen(false),
    onEnter: () => menu.current?.querySelector<HTMLElement>('button:not(:disabled)')?.focus({ preventScroll: true }),
  });
  if (!items.length) return null;
  return <div className="runtime-detail-menu">
    <button ref={trigger} type="button" className="runtime-detail-more" aria-haspopup="menu" aria-expanded={open}
      aria-label={zh ? '更多操作' : 'More actions'} title={zh ? '更多操作' : 'More actions'}
      onClick={() => setOpen(value => !value)}><PeerIcon name="ellipsis" size={14} /></button>
    {open && <div ref={menu} className="runtime-detail-menu-pop" role="menu">
      {items.map(item => <div key={item.key} className="runtime-detail-menu-slot">
        {item.separatorBefore && <div className="runtime-detail-menu-rule" role="separator" />}
        <button type="button" role="menuitem" className={item.danger ? 'is-danger' : undefined} disabled={item.disabled}
          onClick={() => { setOpen(false); item.onSelect(); }}>{item.label}</button>
      </div>)}
    </div>}
  </div>;
}

export function RuntimeStatus({ entry, zh, checking }: { entry: RuntimeDirectoryEntry; zh: boolean; checking?: boolean }) {
  return <span className="llm-runtime-status" data-state={engineState(entry, checking)}>
    {engineStatus(entry, zh, checking)}
  </span>;
}

function DetailRow({ label, children }: { label: string; children: ReactNode }) {
  return <div className="runtime-detail-row"><dt>{label}</dt><dd>{children}</dd></div>;
}

function fieldFilled(value: unknown) {
  if (Array.isArray(value)) return value.length > 0;
  return value !== undefined && value !== null && value !== '';
}

export function RuntimeEngineDetail({ entry, zh, isDefault, checking, actions, globalDefault, modelCount, onOpenProviders, onChoosePath, onProbe }: {
  entry: RuntimeDirectoryEntry; zh: boolean; isDefault: boolean; checking: boolean;
  actions: ReactNode; globalDefault: ReactNode; modelCount: number;
  onOpenProviders?: () => void; onChoosePath?: () => void; onProbe?: () => void;
}) {
  const [tab, setTab] = useState<RuntimeSettingSection>('overview');
  const tabId = useId();
  const { instance, manifest, probe } = entry;
  const auth = manifest.authModes.find(mode => mode.id === instance.authMode);
  const quota = probe?.capabilities && quotaSourceLabel(probe.capabilities.quotaSource, zh);
  const observedCaps = probe?.capabilities;
  const diagnostic = engineDetails(entry, zh);
  const boundary = acpBoundaryNote(entry, zh);
  const missing = runtimeCliMissing(entry);
  const state = engineState(entry, checking);
  const needsLogin = state === 'needsLogin';
  const catalogFailed = !checking && !missing && acpCatalogNotice(entry) === 'failed';
  const models = observedCaps?.models ?? [];
  const efforts = observedCaps?.efforts ?? [];
  const binding = bindingForRuntime(entry);
  const authentication = manifest.category === 'builtin'
    ? `Peer Core · ${quota ?? (zh ? '订阅与账本' : 'Subscription and ledger')}`
    : `${auth?.label ?? instance.authMode}${quota ? ` · ${quota}` : ''}`;
  const modelSummary = manifest.category === 'builtin'
    ? (zh ? `已连接 ${modelCount} 个模型` : `${modelCount} connected models`)
    : models.length
      ? (zh ? `已探测 ${models.length} 个模型` : `${models.length} models probed`)
      : (zh ? '由本机引擎选择默认模型' : 'Uses the local engine’s default model');
  const sectionFields = manifest.settingsSchema.filter(field => field.section === tab).filter(field => {
    if (tab === 'overview' && field.key === 'binaryPath' && probe?.installationPath) return false;
    if (tab !== 'overview' || !missing) return true;
    return fieldFilled(instance[field.key] ?? field.default);
  });
  const showFacts = efforts.length > 0 || !!probe?.installationPath || sectionFields.length > 0;
  return <section className="runtime-detail" aria-label={runtimeDisplayName(entry, zh)}>
    <header className="runtime-detail-header">
      <div className="runtime-detail-identity">
        <span className="runtime-detail-tile"><ExecutorIcon size={18} manifestId={manifest.id}
          kind={executorKindFromRuntime(binding.kind, manifest.icon)} /></span>
        <div>
          <h2>{runtimeDisplayName(entry, zh)} <span>{runtimeProtocol[manifest.transport]}</span></h2>
          <p><RuntimeStatus entry={entry} zh={zh} checking={checking} /> <code>{instance.instanceId}</code></p>
        </div>
      </div>
      <div className="runtime-detail-actions">{actions}</div>
    </header>
    <div className="runtime-detail-tabs" role="tablist" aria-label={zh ? '实例详情' : 'Instance details'} onKeyDown={event => {
      const index = detailTabs.findIndex(([section]) => section === tab);
      const next = event.key === 'Home' ? 0 : event.key === 'End' ? detailTabs.length - 1
        : event.key === 'ArrowRight' ? (index + 1) % detailTabs.length
        : event.key === 'ArrowLeft' ? (index + detailTabs.length - 1) % detailTabs.length : -1;
      if (next < 0 || event.nativeEvent.isComposing) return;
      event.preventDefault();
      setTab(detailTabs[next][0]);
      event.currentTarget.querySelectorAll('button')[next]?.focus();
    }}>
      {detailTabs.map(([section, chinese, english]) => <button type="button" key={section} role="tab"
        id={`${tabId}-${section}`} aria-selected={tab === section} aria-controls={`${tabId}-panel`}
        tabIndex={tab === section ? 0 : -1} onClick={() => setTab(section)}>{zh ? chinese : english}</button>)}
    </div>
    <div className="runtime-detail-body" id={`${tabId}-panel`} role="tabpanel" tabIndex={0} aria-labelledby={`${tabId}-${tab}`}>
      {tab === 'overview' && <>
        <div className="runtime-stat-grid">
          <div className="runtime-stat-cell">
            <span className="runtime-stat-k">{zh ? '全局默认引擎' : 'Global default engine'}</span>
            <div className="runtime-stat-v">{isDefault ? (zh ? '当前全局默认' : 'Current default') : globalDefault}</div>
          </div>
          <div className="runtime-stat-cell">
            <span className="runtime-stat-k">{zh ? '认证方式' : 'Authentication'}</span>
            <div className="runtime-stat-v">{authentication}</div>
          </div>
          <div className="runtime-stat-cell">
            <span className="runtime-stat-k">{zh ? '可用模型' : 'Available models'}</span>
            <div className="runtime-stat-v">{modelSummary}</div>
          </div>
        </div>
        {!checking && models.length > 0 && !probe?.admitted && <p className="runtime-boundary-note" role="alert">
          {zh ? '检测失败，以下为上次检测结果。' : 'Probe failed. Showing the previous catalog.'}
        </p>}
        {boundary && tab === 'overview' && <p className="runtime-boundary-note">{boundary}</p>}
        {manifest.category === 'builtin' && <div className="runtime-detail-banner">
          <p>{zh
            ? 'Peer Core 直接复用「模型提供商」中配置的全部 API Key 与订阅模型，零外部 CLI 依赖。'
            : 'Peer Core reuses every API key and subscription model from Model Providers, with no external CLI.'}</p>
          {onOpenProviders && <button type="button" className="runtime-detail-link" onClick={onOpenProviders}>
            {zh ? '查看模型提供商' : 'View Model Providers'} <PeerIcon name="arrowRight" size={14} />
          </button>}
        </div>}
        {(needsLogin || catalogFailed) && <div className="runtime-detail-banner">
          <p>{needsLogin
            ? (zh ? '该引擎当前未登录，暂无法拉取可用模型。可重新探测，或改用本机已登录的可执行文件。' : 'Sign in to this engine to load available models, or choose a local executable that is already signed in.')
            : (zh ? '未能拉取模型列表（探测超时或出错）。可重新探测，或改用本机可执行文件。' : 'Could not load models from this engine. Probe again, or choose a local executable.')}</p>
          <div className="runtime-detail-banner-actions">
            {onProbe && <button type="button" className="runtime-detail-probe" onClick={onProbe}>{zh ? '重新探测' : 'Probe again'}</button>}
            {onChoosePath && <button type="button" className="runtime-detail-probe" onClick={onChoosePath}>{zh ? '改用本机路径' : 'Use a local path'}</button>}
          </div>
        </div>}
        {missing && <div className="runtime-detail-banner">
          <p>{runtimeOffersManagedInstall(entry)
            ? (zh
              ? '未在本机可执行路径检测到 CLI，可点击右上角「一键安装」部署到 Peer 受管目录，或手动指定本机路径。'
              : 'No CLI was found on the local executable path. Use Install above to deploy into the Peer managed directory, or choose a local path.')
            : (zh
              ? '未在本机可执行路径检测到 CLI，安装后点击「重新检测」，或手动指定本机路径。'
              : 'No CLI was found on the local executable path. Install it and click Re-check, or choose a local path.')}</p>
          <div className="runtime-detail-banner-actions">
            {onChoosePath && <button type="button" className="runtime-detail-probe" onClick={onChoosePath}>{zh ? '指定路径' : 'Choose a path'}</button>}
          </div>
        </div>}
        {(models.length > 0 || showFacts) && <div className="runtime-detail-block">
          {models.length > 0 && <div className="runtime-model-chips">
            {models.map(model => <span key={model} className="runtime-model-chip">{model}</span>)}
          </div>}
          {showFacts && <dl>
            {!!efforts.length && <DetailRow label={zh ? '共同推理强度' : 'Shared reasoning efforts'}>{formatReasoningEfforts(efforts, zh)}</DetailRow>}
            {probe?.installationPath && <DetailRow label={zh ? '可执行文件' : 'Executable'}><code>{probe.installationPath}</code></DetailRow>}
            {sectionFields.map(field => {
              const value = instance[field.key] ?? field.default;
              return <DetailRow label={runtimeFieldLabels[field.key][zh ? 0 : 1]} key={field.key}>
                <code>{(Array.isArray(value) ? value.join(' ') : value) || (zh ? '使用本机默认' : 'Local default')}</code>
              </DetailRow>;
            })}
          </dl>}
        </div>}
      </>}
      {tab === 'permissions' && <>
        {boundary && <p className="runtime-boundary-note">{boundary}</p>}
        <div className="runtime-detail-block"><dl>
        <DetailRow label={zh ? '权限档位映射' : 'Permission tier mapping'}>
          <ul>{(['readonly', 'ask', 'auto_workspace', 'full_access'] as const).map(tier =>
            <li key={tier}><strong>{({
              readonly: zh ? '只读' : 'Read-only', ask: zh ? '每次询问' : 'Ask',
              auto_workspace: zh ? '工作区自动' : 'Auto workspace', full_access: zh ? '高权' : 'Full access',
            })[tier]}</strong> · {manifest.permissionMapping[tier]}</li>)}</ul>
        </DetailRow>
        <DetailRow label={zh ? 'Manifest 声明能力' : 'Manifest capabilities'}>
          {(Object.keys(capabilityLabels) as (keyof RuntimeDeclaredCapabilities)[])
            .filter(key => manifest.capabilities[key]).map(key => capabilityLabels[key][zh ? 0 : 1]).join(' · ')}
        </DetailRow>
        {observedCaps && <DetailRow label={zh ? '实测审批桥' : 'Observed approval bridge'}>{observedCaps.supportsApprovalBridge}</DetailRow>}
        {sectionFields.map(field => {
          const value = instance[field.key] ?? field.default;
          return <DetailRow label={runtimeFieldLabels[field.key][zh ? 0 : 1]} key={field.key}>
            <code>{(Array.isArray(value) ? value.join(' ') : value) || (zh ? '使用本机默认' : 'Local default')}</code>
          </DetailRow>;
        })}
      </dl></div></>}
      {tab === 'diagnostics' && <div className="runtime-detail-block"><dl>
        <DetailRow label={zh ? '解析后可执行路径' : 'Resolved executable'}><code>{probe?.installationPath ?? '—'}</code></DetailRow>
        <DetailRow label={zh ? '最近检测耗时' : 'Last probe duration'}>{probe?.elapsedMs == null ? '—' : `${probe.elapsedMs} ms`}</DetailRow>
        {manifest.discovery.minVersion && <DetailRow label={zh ? '最低版本' : 'Minimum version'}>{manifest.discovery.minVersion}</DetailRow>}
        {manifest.discovery.installHint && <DetailRow label={zh ? '安装指引' : 'Installation'}>{manifest.discovery.installHint}</DetailRow>}
        {manifest.discovery.loginHint && <DetailRow label={zh ? '登录指引' : 'Sign-in'}>{manifest.discovery.loginHint}</DetailRow>}
        {sectionFields.map(field => {
          const value = instance[field.key] ?? field.default;
          return <DetailRow label={runtimeFieldLabels[field.key][zh ? 0 : 1]} key={field.key}>
            <code>{(Array.isArray(value) ? value.join(' ') : value) || (zh ? '使用本机默认' : 'Local default')}</code>
          </DetailRow>;
        })}
      </dl></div>}
      {diagnostic && !(tab === 'overview' && missing) && <p className="runtime-detail-note">{diagnostic}</p>}
    </div>
  </section>;
}
