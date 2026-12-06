import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { createI18n } from '@peer-agent/i18n';

const appUrl = new URL('../../App.tsx', import.meta.url);
const sidebarUrl = new URL('../../chat/components/Sidebar.tsx', import.meta.url);
const shellUrl = new URL('../BotListShell.tsx', import.meta.url);
const settingsUrl = new URL('../../app/components/SettingsPage.tsx', import.meta.url);

function lineCount(text: string): number {
  if (text.length === 0) return 0;
  const pieces = text.split('\n');
  return text.endsWith('\n') ? pieces.length - 1 : pieces.length;
}

const LIST_KEYS = [
  'projectAgent.list.brand',
  'projectAgent.list.newBot',
  'projectAgent.list.searchPlaceholder',
  'projectAgent.list.needsYou',
  'projectAgent.list.empty',
  'projectAgent.list.emptyNeedsYou',
  'projectAgent.list.needsYouBadge',
  'projectAgent.list.nameInvalid',
  'projectAgent.list.bindFolder',
  'projectAgent.list.blankBot',
  'projectAgent.list.history',
] as const;

test('开关关闭时 App 仍走原来的主布局，机器人壳只在打开时出现', () => {
  const app = readFileSync(appUrl, 'utf8');
  assert.equal(app.includes('projectAgentMode'), false);
  assert.equal(app.includes('useDeveloperFlag'), false);
  assert.match(app, /botListShell\.active \? \(/);
  assert.match(app, /<BotListShell/);
  assert.match(app, /<Sidebar/);
  assert.match(app, /<ClassicShellLayout>/);
  assert.match(readFileSync(new URL('../../app/components/ClassicShellLayout.tsx', import.meta.url), 'utf8'), /className="app-layout classic-shell-root"/);
  assert.match(app, /<GlobalWorkbenchPage/);
  assert.match(app, /<WorkbenchPanel/);
  const branchAt = app.indexOf('botListShell.active ? (');
  const sidebarAt = app.indexOf('<Sidebar');
  const layoutAt = app.indexOf('<ClassicShellLayout>');
  assert.ok(branchAt >= 0 && sidebarAt > branchAt && layoutAt > branchAt);
  assert.ok(app.indexOf('<BotListShell') < sidebarAt);
});

test('Sidebar.tsx 行数保持当前壳层', () => {
  const sidebar = readFileSync(sidebarUrl, 'utf8');
  assert.ok(lineCount(sidebar) <= 1141, 'shared surfaces must keep the shell below its reduced module budget');
});

test('侧栏直达设置，设置导航保留全局历史对话', () => {
  const shell = readFileSync(shellUrl, 'utf8');
  const settings = readFileSync(settingsUrl, 'utf8');
  assert.match(shell, /className="bot-settings-button"[\s\S]*onClick=\{\(event\) => onOpenSettings\(event.currentTarget\)\}/);
  assert.match(settings, /navigate\(onOpenHistory\)[\s\S]*projectAgent\.list\.history/);
  assert.match(shell, /<HistorySheet[\s\S]*open=\{historyOpen\}[\s\S]*unscoped/);
});

test('机器人列表文案在中英文里都有', () => {
  const zh = createI18n('zh-CN');
  const en = createI18n('en-US');
  for (const key of LIST_KEYS) {
    assert.notEqual(zh.t(key), key, key);
    assert.notEqual(en.t(key), key, key);
  }
  assert.equal(zh.t('projectAgent.list.needsYou', { count: 3 }), '待你处理 3 项');
  assert.equal(zh.t('projectAgent.list.nameInvalid'), '这个名字不能用');
});

test('主聊天顶栏依次渲染能力、工作现场、历史任务和工作区', () => {
  const shell = readFileSync(shellUrl, 'utf8');
  const headerStart = shell.indexOf('<header className={`bot-main-head');
  const header = shell.slice(headerStart, shell.indexOf('</header>', headerStart));
  assert.match(header, /<BotCapabilitiesButton\s+mode="bot"[\s\S]*ref=\{setWorkPanelTarget\}[\s\S]*data-profile-drawer="b2-16"[\s\S]*<BotResourceButton/);
  assert.equal(header.match(/ref=\{setWorkPanelTarget\}/g)?.length, 1, 'task and main headers retain the same portal slot');
});

test('额度入口紧邻设置，关闭时不挂载弹窗，设置链接直达使用统计', () => {
  const shell = readFileSync(shellUrl, 'utf8');
  const app = readFileSync(appUrl, 'utf8');
  const css = readFileSync(new URL('../styles/bot-list.css', import.meta.url), 'utf8');
  const footer = shell.slice(shell.indexOf('<footer className="bot-column-footer">'), shell.indexOf('</footer>', shell.indexOf('<footer className="bot-column-footer">')));
  assert.match(footer, /ref=\{settingsButton\}[\s\S]*ref=\{usageButton\}[\s\S]*className=\{`bot-usage-button[\s\S]*aria-expanded=\{usageModalOpen\}[\s\S]*bot-footer-spacer[\s\S]*ws-footer-version/);
  assert.match(shell, /usageModalOpen && <UsageQuotaModal[\s\S]*trigger=\{usageButton\}/);
  assert.match(app, /onOpenUsageSettings=\{trigger => openSettings\('usage', undefined, trigger\)\}/);
  assert.match(readFileSync(new URL('./botListState.ts', import.meta.url), 'utf8'), /BOT_LIST_WIDTH_MIN = 240/);
  assert.match(css, /\.bot-usage-button \{[\s\S]*?flex: none;[\s\S]*?width: 26px;[\s\S]*?border: 0;/);
});
