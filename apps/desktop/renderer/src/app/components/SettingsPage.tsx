import './settings-controls.css';
import '../../styles/settings-page.css';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { LocaleCode } from '@peer-agent/protocol';
import { useRef, useState } from 'react';
import { UnsavedChangesProvider, useGuardedNavigation } from '../../ui/forms/UnsavedChanges';
import { Overlay } from './Overlay';
import { deferPanel } from './deferPanel';
import { PeerIcon } from '../../ui/icons';
const AppearancePanel = deferPanel(() => import('../../appearance/AppearancePanel').then(module => ({ default: module.AppearancePanel })));
const ArchivedConversationsPanel = deferPanel(() => import('./ArchivedConversationsPanel').then(module => ({ default: module.ArchivedConversationsPanel })));
const GeneralPanel = deferPanel(() => import('./GeneralPanel').then(module => ({ default: module.GeneralPanel })));
const GitPanel = deferPanel(() => import('./GitPanel').then(module => ({ default: module.GitPanel })));
const LlmSettingsPanel = deferPanel(() => import('./LlmSettingsPanel').then(module => ({ default: module.LlmSettingsPanel })));
const SystemInstructionsPanel = deferPanel(() => import('./SystemInstructionsPanel').then(module => ({ default: module.SystemInstructionsPanel })));
const ShortcutsPanel = deferPanel(() => import('./ShortcutsPanel').then(module => ({ default: module.ShortcutsPanel })));
const UpdatesPanel = deferPanel(() => import('./UpdatesPanel').then(module => ({ default: module.UpdatesPanel })));
const RemoteAccessPanel = deferPanel(() => import('./RemoteAccessPanel').then(module => ({ default: module.RemoteAccessPanel })));
const UsageStatsPanel = deferPanel(() => import('../../settings/UsageStatsPanel').then(module => ({ default: module.UsageStatsPanel })));
const ModelRoutingPanel = deferPanel(() => import('./settings/ModelRoutingPanel').then(module => ({ default: module.ModelRoutingPanel })));
const DeveloperPanel = deferPanel(() => import('./settings/DeveloperPanel').then(module => ({ default: module.DeveloperPanel })));

const WorkspaceVault = deferPanel(() => import('../../project-agent/workspace/WorkspaceVault').then(module => ({ default: module.WorkspaceVault })));

export type SettingsSection = 'general' | 'providers' | 'routing' | 'model' | 'instructions' | 'git' | 'developer' | 'shortcuts' | 'appearance' | 'updates' | 'archived' | 'usage' | 'remote' | 'rules';
// 注：model 仅为 deep-link 兼容别名，导航只展示「服务商」。
// 注：skills/插件已提升为主侧栏一级页面，不再作为设置分区。
type SettingsGroup = { readonly label: string; readonly items: ReadonlyArray<{ key: SettingsSection; label: string }>; readonly lowPriority?: boolean };

// Appshots is intentionally hidden from Settings for now (not part of public beta surface).
const SETTINGS_SECTIONS: ReadonlySet<SettingsSection> = new Set([
  'general',
  'providers',
  'routing',
  'model', // legacy alias → providers
  'instructions',
  'git',
  'developer',
  'shortcuts',
  'appearance',
  'updates',
  'archived',
  'usage',
  'remote',
  'rules',
]);

function resolveSettingsSection(value: string | null | undefined): SettingsSection {
  // Legacy deep-links like ?section=appshots fall back to general.
  // 旧 model 分区统一映射到服务商（以服务商为聚合源头，不设独立模型页）。
  // 旧 skills 分区已外置为一级页，deep-link 回落到 general。
  if (value === 'model' || value === 'models') return 'providers';
  if (value === 'skills') return 'general';
  if (value && SETTINGS_SECTIONS.has(value as SettingsSection)) {
    return value as SettingsSection;
  }
  return 'general';
}

/**
 * SettingsPage 是设置入口的单一表达层:
 *   - 左侧:设置分区列表(通用 / 服务商 / 个性化设置 / 外观)
 *   - 右侧:当前选中分区的具体配置内容
 *
 * 它本身不承载任何能力执行,只负责在已有的配置面板
 * (GeneralPanel / LlmSettingsPanel / SystemInstructionsPanel / AppearancePanel)之间
 * 做分区切换与布局。各面板的数据读写仍走各自既有的 clientApi 契约。
 *
 * 系统指令属于 System Context 输入,与模型 Provider 连接配置职责不同,
 * 因此独立成分区,不再内嵌于服务商面板。
 */
function SettingsPageContent({
  availableLocales,
  i18n,
  initialSection = 'general',
  ruleId,
  onBack,
  onOpenBot,
  onOpenHistory,
  onOpenCapabilities,
  onLocaleChanged,
  onReplyLanguageChanged,
  onSystemInstructionsChanged,
  onGitBranchPrefixChanged,
  workspacePath,
  onArchivedConversationsChanged,
}: {
  readonly availableLocales: readonly LocaleCode[];
  readonly i18n: I18nRuntime;
  /** 打开设置页时落到的分区；首启连接服务应传 `providers`。 */
  readonly initialSection?: SettingsSection | null;
  readonly ruleId?: string;
  readonly onOpenBot: (workspaceId: string) => void;
  readonly onBack: () => void;
  readonly onOpenHistory?: () => void;
  readonly onOpenCapabilities?: () => void;
  readonly onLocaleChanged: () => Promise<void> | void;
  readonly onReplyLanguageChanged?: (replyLanguage: string) => void;
  readonly onSystemInstructionsChanged?: (value: string) => void;
  readonly onGitBranchPrefixChanged?: (value: string) => void;
  readonly workspacePath: string | null;
  readonly onArchivedConversationsChanged?: () => Promise<void> | void;
}) {
  const navigate = useGuardedNavigation();
  const [section, setSection] = useState<SettingsSection>(() => resolveSettingsSection(initialSection));
  const [query, setQuery] = useState('');
  const searchInput = useRef<HTMLInputElement>(null);
  const isZh = i18n.locale === 'zh-CN';
  const groups: readonly SettingsGroup[] = [
    {
      label: isZh ? '个人' : 'Personal',
      items: [
        { key: 'general', label: i18n.t('settings.general') },
        { key: 'appearance', label: i18n.t('appearance.title') },
        { key: 'instructions', label: isZh ? '个性化' : 'Personalization' },
        { key: 'shortcuts', label: i18n.t('shortcuts.title') },
      ],
    },
    {
      label: 'AI',
      items: [
        { key: 'providers', label: isZh ? '服务商' : 'Providers' },
        { key: 'routing', label: i18n.t('modelRouting.nav') },
        { key: 'usage', label: i18n.t('settings.usage') },
      ],
    },
    { label: isZh ? '开发' : 'Development', items: [
      { key: 'git', label: i18n.t('settings.git') },
      { key: 'developer', label: i18n.t('developer.projectAgent.nav') },
    ] },
    {
      label: isZh ? '连接' : 'Connectivity',
      items: [{ key: 'remote', label: isZh ? '远程访问' : 'Remote access' }],
    },
    {
      label: isZh ? '安全' : 'Security',
      items: [{ key: 'rules', label: i18n.t('workspace.vault') }],
    },
    { label: isZh ? '应用' : 'Application', items: [{ key: 'updates', label: isZh ? '更新与关于' : 'Updates & about' }] },
    {
      label: isZh ? '归档' : 'Archived',
      items: [{ key: 'archived', label: isZh ? '已归档会话' : 'Archived chats' }],
      lowPriority: true,
    },
  ];
  const keywords: Record<SettingsSection, string> = {
    general:'外观 主题 浅色 深色 跟随系统 theme appearance light dark system 界面语言 回复语言 机器人 主动性 勿扰时段 每日摘要 交互结果 输入预测 建议 language reply quiet hours digest prediction',
    appearance:'外观 玻璃 透明 字号 代码字体 差异标记 appearance font size glass diff',
    instructions:'系统指令 自定义指令 个人偏好 personalization instructions',
    shortcuts:'应用内快捷键 新建对话 新建机器人 发送消息 恢复默认 键盘 shortcut conversation bot send keyboard',
    providers:'模型渠道 连接 服务商 API Key 登录 自定义兼容接口 上下文 推理 定价 成本 多模态 备用视觉 provider model connection vision reasoning',
    model:'模型 model', routing:'默认模型 路由 角色 档位 回退 推理强度 模型参数 default routing fallback role tier',
    usage:'模型用量 调用次数 总用量 缓存读写 估算费用 每日趋势 热力图 usage cost cache tokens',
    git:'分支前缀 提交 合并 工作树 git branch prefix worktree',
    developer:'高级 产品界面 经典界面 机器人界面 宿主 运行诊断 classic bot shell host diagnostic',
    remote:'网关 远程访问 配对 设备 授权 连接状态 gateway device pairing remote access',
    rules:'权限 全局规则 审批 已撤销 共享模板 浏览器 记忆 global rules permissions approvals browser templates',
    updates:'更新与关于 当前版本 渠道 检查更新 反馈 发布说明 预览版 updates release notes version channel',
    archived:'已归档会话 恢复 对话 归档 archived conversations restore',
  };
  const normalizedQuery = query.trim().toLowerCase();
  const visibleGroups = groups
    .map((group) => ({ ...group, items: group.items.filter((item) => !normalizedQuery || [group.label, item.label, keywords[item.key]].join(' ').toLowerCase().includes(normalizedQuery)) }))
    .filter((group) => group.items.length > 0);

  return (
    <div className="settings-page">
      <aside className="settings-nav" aria-label={i18n.t('app.settings')}>
        <header className="settings-nav-header">
          <button type="button" onClick={() => navigate(onBack)} aria-label={i18n.t('app.settings')} data-overlay-autofocus>
            <PeerIcon name="back" size={18} />
            <strong>{i18n.t('app.settings')}</strong>
          </button>
        </header>
        <div className="settings-nav-search">
          <PeerIcon name="search" size={15} />
          <input
            type="search"
            ref={searchInput}
            autoComplete="off"
            value={query}
            onChange={(event) => setQuery(event.target.value)}
            placeholder={i18n.t('settings.search')}
            aria-label={i18n.t('settings.search')}
          />
          {query && <button type="button" className="settings-nav-search-clear"
            aria-label={i18n.locale.startsWith('zh') ? '清空搜索' : 'Clear search'}
            onClick={() => { setQuery(''); searchInput.current?.focus(); }}>
            <PeerIcon name="close" size={12} />
          </button>}
        </div>
        <nav className="settings-nav-list">
          {visibleGroups.length === 0 ? (
            <p className="settings-nav-empty">{i18n.t('settings.searchEmpty')}</p>
          ) : (
            visibleGroups.map((group) => (
              <section className={`settings-nav-group ${group.lowPriority ? 'settings-nav-group-low-priority' : ''}`} key={group.label} aria-label={group.label}>
                <h2>{group.label}</h2>
                {group.items.map((item) => (
                  <button
                    key={item.key}
                    type="button"
                    className={`settings-nav-item ${section === item.key ? 'active' : ''}`}
                    aria-current={section === item.key ? 'page' : undefined}
                    autoFocus={initialSection === 'rules' && item.key === 'rules'}
                    onClick={() => { if (section !== item.key) navigate(() => setSection(item.key)); }}
                  >
                    {item.key === 'rules' && <PeerIcon name="shieldAlert" size={15} className="settings-nav-icon" />}
                    {item.label}
                  </button>
                ))}
              </section>
            ))
          )}
          {!normalizedQuery && (onOpenHistory || onOpenCapabilities) ? (
            <section className="settings-nav-group">
              {onOpenHistory ? <button type="button" className="settings-nav-item" onClick={() => navigate(onOpenHistory)}>
                {i18n.t('projectAgent.list.history')}
              </button> : null}
              {onOpenCapabilities ? <button type="button" className="settings-nav-item" onClick={() => navigate(onOpenCapabilities)}>
                {i18n.t('projectAgent.list.capabilities')}
              </button> : null}
            </section>
          ) : null}
        </nav>
      </aside>

      {/* Draft ownership is explicit; remounting a section is not a save or discard. */}
      <section className="settings-content" aria-live="polite" key={section}>
        {section === 'general' ? (
          <GeneralPanel
            availableLocales={availableLocales}
            i18n={i18n}
            onLocaleChanged={onLocaleChanged}
            onReplyLanguageChanged={onReplyLanguageChanged}
          />
        ) : section === 'providers' || section === 'model' ? (
          <div className="settings-provider-page">
            <LlmSettingsPanel i18n={i18n} />
          </div>
        ) : section === 'instructions' ? (
          <SystemInstructionsPanel
            i18n={i18n}
            onSystemInstructionsChanged={onSystemInstructionsChanged}
          />
        ) : section === 'developer' ? (
          <DeveloperPanel i18n={i18n} />
        ) : section === 'git' ? (
          <GitPanel
            i18n={i18n}
            workspacePath={workspacePath}
            onGitBranchPrefixChanged={onGitBranchPrefixChanged}
          />
        ) : section === 'shortcuts' ? (
          <ShortcutsPanel i18n={i18n} />
        ) : section === 'updates' ? (
          <UpdatesPanel i18n={i18n} />
        ) : section === 'archived' ? (
          <ArchivedConversationsPanel
            i18n={i18n}
            workspacePath={workspacePath}
            onConversationsChanged={onArchivedConversationsChanged}
          />
        ) : section === 'routing' ? (
          <ModelRoutingPanel i18n={i18n} />
        ) : section === 'usage' ? (
          <UsageStatsPanel i18n={i18n} />
        ) : section === 'rules' ? (
          <WorkspaceVault onOpenBot={id => navigate(() => onOpenBot(id))} i18n={i18n} ruleId={ruleId} />
        ) : section === 'remote' ? (
          <RemoteAccessPanel i18n={i18n} />
        ) : (
          <AppearancePanel i18n={i18n} />
        )}
      </section>
    </div>
  );
}

type SettingsPageProps = Parameters<typeof SettingsPageContent>[0];

function SettingsDialog(props: SettingsPageProps) {
  const navigate = useGuardedNavigation();
  return (
    <Overlay
      ariaLabel={props.i18n.t('app.settings')}
      panelClassName="app-settings-page"
      backdropClassName="settings-backdrop"
      closeOnBackdrop={false}
      onClose={props.onBack}
      onEscape={requestClose => {
        navigate(requestClose);
        return true;
      }}
    >
      {({ requestClose }) => <SettingsPageContent {...props} onBack={requestClose} />}
    </Overlay>
  );
}

export function SettingsPage(props: SettingsPageProps) {
  return <UnsavedChangesProvider i18n={props.i18n}><SettingsDialog {...props} /></UnsavedChangesProvider>;
}
