import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { createI18n } from '@peer-agent/i18n';

const appUrl = new URL('../../App.tsx', import.meta.url);
const shellUrl = new URL('../BotListShell.tsx', import.meta.url);
const settingsUrl = new URL('../../app/components/SettingsPage.tsx', import.meta.url);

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

test('侧栏直达设置，设置页不再挂载旧归档与全局历史面板', () => {
  const shell = readFileSync(shellUrl, 'utf8');
  const settings = readFileSync(settingsUrl, 'utf8');
  assert.match(shell, /className="bot-settings-button"[\s\S]*onClick=\{\(event\) => onOpenSettings\(event.currentTarget\)\}/);
  assert.doesNotMatch(settings, /section === 'archived'|ArchivesAndHistoryPanel|ArchivedConversationsPanel/);
  assert.doesNotMatch(shell, /<HistorySheet[\s\S]*unscoped/);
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

test('主聊天顶栏依次渲染能力、工作现场、工作区与机器人设置按钮', () => {
  const shell = readFileSync(shellUrl, 'utf8');
  const headerStart = shell.indexOf('<header className={`bot-main-head');
  const header = shell.slice(headerStart, shell.indexOf('</header>', headerStart));
  assert.match(
    header,
    /<BotCapabilitiesButton\s+mode="bot"[\s\S]*ref=\{setWorkPanelTarget\}[\s\S]*<BotResourceButton[\s\S]*bot-drawer-settings-toggle[\s\S]*<PeerIcon name="settings" size=\{16\} \/>/,
  );
  assert.doesNotMatch(header, /data-profile-drawer|toggleTaskDrawer/);
  assert.match(shell, /case 'toggleDrawer':[\s\S]*querySelector<HTMLButtonElement>\('\.bot-work-panel-toggle'\)[\s\S]*toggle.click\(\)/);
  assert.match(shell, /focusDecision: target\.focusDecision/);
  assert.equal(header.match(/ref=\{setWorkPanelTarget\}/g)?.length, 1, 'task and main headers retain the same portal slot');
});

test('机器人设置入口统一通过 openBotSettingsDrawer 清理 split 并显性化顶栏交互态', () => {
  const shell = readFileSync(shellUrl, 'utf8');
  const botListCss = readFileSync(new URL('../styles/bot-list.css', import.meta.url), 'utf8');
  const resourceCss = readFileSync(new URL('../../workbench/resource-workspace.css', import.meta.url), 'utf8');
  const workPanelCss = readFileSync(new URL('../styles/bot-work-panel.css', import.meta.url), 'utf8');
  const overlayCss = readFileSync(new URL('../../styles/overlay.css', import.meta.url), 'utf8');

  // settingsOpen accounts for !split so mounted state and toggle semantics stay aligned.
  assert.match(shell, /const settingsOpen = currentDrawerMemory\.open && !inspect && !split\b/);

  // Unified helper clears inspect/split/splitRun, reveals primary surface, and updates trigger ref.
  assert.match(
    shell,
    /function openBotSettingsDrawer\([\s\S]*?if \(trigger\) drawerTriggerRef\.current = trigger;[\s\S]*?setInspect\(null\);[\s\S]*?setSplit\(null\);[\s\S]*?setSplitRun\(false\);[\s\S]*?revealPrimary\?\.\(\);[\s\S]*?setDrawerMemory\(\(current\) => openDrawer\(current, tab\)\);/,
  );

  // Shared by left identity trigger, right settings icon button, and capabilities popover jump.
  assert.match(
    shell,
    /className="bot-main-identity"[\s\S]*aria-expanded=\{settingsOpen && detailsVisible\}[\s\S]*onClick=\{\(event\) => openBotSettingsDrawer\('general', event\.currentTarget, \{ toggle: true \}\)\}[\s\S]*<PeerIcon name="chevronRight" size=\{12\} className="bot-main-identity-chevron" \/>/,
  );
  assert.match(
    shell,
    /className=\{`bot-profile is-icon bot-drawer-settings-toggle\$\{settingsOpen && detailsVisible \? ' is-active' : ''\}`\}[\s\S]*aria-label=\{i18n\.t\('projectAgent\.list\.profile'\)\}[\s\S]*title=\{i18n\.t\('projectAgent\.list\.profile'\)\}[\s\S]*aria-expanded=\{settingsOpen && detailsVisible\}[\s\S]*onClick=\{\(event\) => openBotSettingsDrawer\('general', event\.currentTarget, \{ toggle: true \}\)\}[\s\S]*<PeerIcon name="settings" size=\{16\} \/>/,
  );
  assert.match(
    shell,
    /onOpenDrawerCapabilities=\{\(trigger\) => openBotSettingsDrawer\('brain', trigger, \{ toggle: false \}\)\}/,
  );

  // Left identity clickable pill & chevron + right settings button active Frost styles.
  assert.match(
    botListCss,
    /\.bot-main-identity\s*\{[^}]*padding:\s*3px 8px 3px 4px;[^}]*border-radius:\s*var\(--ui-radius-control-compact\);[^}]*cursor:\s*pointer;[^}]*transition:\s*background-color var\(--za-motion-fast\) var\(--za-ease-standard\);/,
  );
  assert.match(botListCss, /\.bot-main-identity:hover\s*\{[^}]*background:\s*var\(--control-fill-hover\);/);
  assert.match(botListCss, /\.bot-main-identity\[aria-expanded='true'\]\s*\{[^}]*background:\s*var\(--control-fill-active\);/);
  assert.match(botListCss, /\.bot-main-identity:focus-visible\s*\{[^}]*outline:\s*var\(--ui-focus-width\) solid var\(--ui-focus-color\);/);
  assert.match(botListCss, /\.bot-main-identity-chevron\s*\{[^}]*color:\s*var\(--graphite-fade\);/);
  assert.match(
    botListCss,
    /\.bot-main-identity:hover \.bot-main-identity-chevron,\s*\.bot-main-identity\[aria-expanded='true'\] \.bot-main-identity-chevron\s*\{[^}]*color:\s*var\(--graphite-soft\);/,
  );
  assert.match(
    botListCss,
    /\.bot-drawer-settings-toggle\.is-active,\s*\.bot-drawer-settings-toggle\[aria-expanded='true'\]\s*\{[^}]*background:\s*var\(--control-fill-active\);[^}]*color:\s*var\(--graphite-base\);/,
  );

  // Cover-mode drawer sits strictly above .bot-work-panel and strictly below .pa-overlay-backdrop.
  const coverZ = Number(resourceCss.match(/\.bot-resource-primary \.bot-drawer-dock-frame\[data-drawer-cover='true'\]\s*\{[^}]*z-index:\s*(\d+);/)?.[1]);
  const workPanelZ = Number(workPanelCss.match(/\.bot-work-panel\s*\{[^}]*z-index:\s*(\d+);/)?.[1]);
  const overlayZ = Number(overlayCss.match(/\.pa-overlay-backdrop\s*\{[^}]*z-index:\s*(\d+);/)?.[1]);
  assert.ok(Number.isFinite(coverZ), 'cover drawer z-index must be declared');
  assert.ok(Number.isFinite(workPanelZ), 'work panel z-index must be declared');
  assert.ok(Number.isFinite(overlayZ), 'overlay backdrop z-index must be declared');
  assert.ok(coverZ > workPanelZ, `cover drawer z-index (${coverZ}) must be greater than .bot-work-panel (${workPanelZ})`);
  assert.ok(coverZ < overlayZ, `cover drawer z-index (${coverZ}) must remain below .pa-overlay-backdrop (${overlayZ})`);
});

test('额度入口紧邻设置，关闭时不挂载弹窗，设置链接直达使用统计', () => {
  const shell = readFileSync(shellUrl, 'utf8');
  const app = readFileSync(appUrl, 'utf8');
  const css = readFileSync(new URL('../styles/bot-list.css', import.meta.url), 'utf8');
  const footer = shell.slice(shell.indexOf('<footer className="bot-column-footer">'), shell.indexOf('</footer>', shell.indexOf('<footer className="bot-column-footer">')));
  assert.match(footer, /ref=\{settingsButton\}[\s\S]*ref=\{usageButton\}[\s\S]*className=\{`bot-usage-button[\s\S]*aria-expanded=\{usageModalOpen\}[\s\S]*bot-footer-spacer[\s\S]*ws-footer-version/);
  assert.match(shell, /usageModalOpen && <UsageQuotaModal[\s\S]*trigger=\{usageButton\}/);
  assert.match(app, /onOpenUsageSettings=\{trigger => openSettings\('usage', undefined, trigger\)\}/);
  assert.match(app, /onOpenRemoteSettings=\{trigger => openSettings\('remote', undefined, trigger\)\}/);
  assert.match(footer, /MobileRemoteEntry[\s\S]*usageOpen=\{usageModalOpen\}[\s\S]*onOpenRemoteSettings=\{onOpenRemoteSettings\}/);
  assert.match(readFileSync(new URL('../MobileRemotePopover.tsx', import.meta.url), 'utf8'), /if \(!open\) return undefined;[\s\S]*window\.setInterval\([\s\S]*1_000[\s\S]*window\.clearInterval\(poll\)/);
  assert.match(readFileSync(new URL('./botListState.ts', import.meta.url), 'utf8'), /BOT_LIST_WIDTH_MIN = 240/);
  assert.match(css, /\.bot-usage-button \{[\s\S]*?flex: none;[\s\S]*?width: 26px;[\s\S]*?border: 0;/);
});
