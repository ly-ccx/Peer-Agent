import { useId, useState, type ReactNode } from 'react';
import type { RuntimeDeclaredCapabilities, RuntimeSettingKey, RuntimeSettingSection } from '@peer-agent/protocol';
import { engineDetails, engineState, engineStatus, quotaSourceLabel } from './runtimeCatalog';
import { runtimeDisplayName, runtimeProtocol, type RuntimeDirectoryEntry } from './runtimeDirectoryState';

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

const REASONING_EFFORT_ORDER = ['minimal', 'low', 'medium', 'high', 'xhigh', 'max'] as const;
const REASONING_EFFORT_ZH: Record<(typeof REASONING_EFFORT_ORDER)[number], string> = {
  minimal: '极简',
  low: '低',
  medium: '中',
  high: '高',
  xhigh: '超高',
  max: '最大',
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
      known.push({ index, label: zh ? REASONING_EFFORT_ZH[id] : id });
    }
  }
  known.sort((left, right) => left.index - right.index);
  return [...known.map(item => item.label), ...extra].join(' · ');
}

export function RuntimeStatus({ entry, zh, checking }: { entry: RuntimeDirectoryEntry; zh: boolean; checking?: boolean }) {
  return <span className="llm-runtime-status" data-state={engineState(entry, checking)}>
    {engineStatus(entry, zh, checking)}
  </span>;
}

function DetailRow({ label, children }: { label: string; children: ReactNode }) {
  return <div className="runtime-detail-row"><dt>{label}</dt><dd>{children}</dd></div>;
}

export function RuntimeEngineDetail({ entry, zh, isDefault, checking, actions, globalDefault, modelCount }: {
  entry: RuntimeDirectoryEntry; zh: boolean; isDefault: boolean; checking: boolean;
  actions: ReactNode; globalDefault: ReactNode; modelCount: number;
}) {
  const [tab, setTab] = useState<RuntimeSettingSection>('overview');
  const tabId = useId();
  const { instance, manifest, probe } = entry;
  const auth = manifest.authModes.find(mode => mode.id === instance.authMode);
  const quota = probe?.capabilities && quotaSourceLabel(probe.capabilities.quotaSource, zh);
  const observedCaps = probe?.capabilities;
  const diagnostic = engineDetails(entry, zh);
  return <section className="runtime-detail" aria-label={runtimeDisplayName(entry, zh)}>
    <header className="runtime-detail-header">
      <div>
        <h2>{runtimeDisplayName(entry, zh)} <span>{runtimeProtocol[manifest.transport]}</span></h2>
        <p><RuntimeStatus entry={entry} zh={zh} checking={checking} /> <code>{instance.instanceId}</code></p>
      </div>
      <div className="runtime-actions">{actions}</div>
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
    <div id={`${tabId}-panel`} role="tabpanel" tabIndex={0} aria-labelledby={`${tabId}-${tab}`}>
      <dl>
        {tab === 'overview' && <>
          <DetailRow label={zh ? '全局默认引擎' : 'Global default engine'}>{isDefault ? (zh ? '当前全局默认' : 'Current default') : globalDefault}</DetailRow>
          <DetailRow label={zh ? '认证方式' : 'Authentication'}>{auth?.label ?? instance.authMode}{quota && ` · ${quota}`}</DetailRow>
          <DetailRow label={zh ? '可用模型' : 'Available models'}>
            {manifest.category === 'builtin' ? (zh ? `已连接 ${modelCount} 个模型` : `${modelCount} connected models`)
              : observedCaps?.models.length ? observedCaps.models.join(' · ') : (zh ? '由本机引擎选择默认模型' : 'Uses the local engine’s default model')}
          </DetailRow>
          {!!observedCaps?.efforts.length && <DetailRow label={zh ? '推理强度' : 'Reasoning effort'}>{formatReasoningEfforts(observedCaps.efforts, zh)}</DetailRow>}
        </>}
        {tab === 'permissions' && <>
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
        </>}
        {tab === 'diagnostics' && <>
          <DetailRow label={zh ? '解析后可执行路径' : 'Resolved executable'}><code>{probe?.installationPath ?? '—'}</code></DetailRow>
          <DetailRow label={zh ? '最近检测耗时' : 'Last probe duration'}>{probe?.elapsedMs == null ? '—' : `${probe.elapsedMs} ms`}</DetailRow>
          {manifest.discovery.minVersion && <DetailRow label={zh ? '最低版本' : 'Minimum version'}>{manifest.discovery.minVersion}</DetailRow>}
          {manifest.discovery.installHint && <DetailRow label={zh ? '安装指引' : 'Installation'}>{manifest.discovery.installHint}</DetailRow>}
          {manifest.discovery.loginHint && <DetailRow label={zh ? '登录指引' : 'Sign-in'}>{manifest.discovery.loginHint}</DetailRow>}
        </>}
        {manifest.settingsSchema.filter(field => field.section === tab).map(field => {
          const value = instance[field.key] ?? field.default;
          return <DetailRow label={runtimeFieldLabels[field.key][zh ? 0 : 1]} key={field.key}>
            <code>{(Array.isArray(value) ? value.join(' ') : value) || (zh ? '使用本机默认' : 'Local default')}</code>
          </DetailRow>;
        })}
      </dl>
      {diagnostic && <p className="runtime-detail-note">{diagnostic}</p>}
    </div>
  </section>;
}
