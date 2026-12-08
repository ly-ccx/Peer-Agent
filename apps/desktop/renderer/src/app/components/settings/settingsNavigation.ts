import type { I18nRuntime } from '@peer-agent/i18n';

const SETTINGS_GROUPS = [
  { label: 'settings.group.personal', items: [
    { id: 'general', label: 'settings.general', keywords: '外观 主题 浅色 深色 界面语言 回复语言 通知 勿扰时段 每日摘要 输入预测 分支前缀 git branch prefix theme language reply quiet hours digest prediction' },
    { id: 'appearance', label: 'appearance.title', keywords: '外观 玻璃 透明 字号 代码字体 差异标记 appearance font size glass diff' },
    { id: 'instructions', label: 'settings.personalization', keywords: '系统指令 自定义指令 个人偏好 沟通风格 全局规则 记忆 personalization instructions global rules memory' },
    { id: 'shortcuts', label: 'shortcuts.title', keywords: '新建对话 新建机器人 发送消息 恢复默认 键盘 shortcut conversation bot send keyboard' },
  ] },
  { label: 'AI', items: [
    { id: 'runtimes', label: 'settings.runtimes', keywords: '运行时 agent runtime codex claude opencode acp peer' },
    { id: 'providers', label: 'settings.providers', keywords: '模型渠道 连接 服务商 API Key 登录 自定义兼容接口 上下文 推理 定价 预算 成本 多模态 备用视觉 provider model connection vision reasoning' },
    { id: 'routing', label: 'modelRouting.nav', keywords: '模型分工 引擎 默认模型 路由 角色 档位 回退 推理强度 模型参数 default routing fallback role tier' },
    { id: 'usage', label: 'settings.usage', keywords: '模型用量 调用次数 总用量 缓存读写 估算费用 每日趋势 热力图 usage cost cache tokens' },
  ] },
  { label: 'settings.group.security', items: [
    { id: 'rules', label: 'settings.permissions', keywords: '权限 安全 审批规则 长期授权 电脑操控 急停 沙箱 permissions approvals computer use emergency stop sandbox' },
    { id: 'remote', label: 'settings.remote', keywords: '网关 远程访问 手机 局域网 中继 配对 设备 授权 连接状态 gateway device pairing remote access LAN relay' },
  ] },
  { label: 'settings.group.app', items: [
    { id: 'updates', label: 'settings.updates', keywords: '当前版本 渠道 检查更新 反馈 发布说明 预览版 诊断 导出 updates release notes version channel diagnostics export' },
    { id: 'archived', label: 'settings.archive', keywords: '历史对话 已归档会话 恢复 删除 archived conversations restore history' },
  ] },
] as const;

type SettingsTab = typeof SETTINGS_GROUPS[number]['items'][number]['id'];
export type SettingsSection = SettingsTab | 'git' | 'model' | 'models';

export function resolveSettingsSection(value?: string | null): SettingsTab {
  if (value === 'model' || value === 'models') return 'providers';
  for (const group of SETTINGS_GROUPS) {
    const item = group.items.find(item => item.id === value);
    if (item) return item.id;
  }
  return 'general';
}

export function settingsNavigation(i18n: I18nRuntime, query: string) {
  const needle = query.trim().toLowerCase();
  return SETTINGS_GROUPS.map(group => {
    const label = group.label === 'AI' ? group.label : i18n.t(group.label);
    const items = group.items.map(({ id, label: key, keywords }) => ({ id, label: i18n.t(key), keywords }))
      .filter(item => [label, item.label, item.keywords].join(' ').toLowerCase().includes(needle));
    return { label, items };
  }).filter(group => group.items.length > 0);
}
