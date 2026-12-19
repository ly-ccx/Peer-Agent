// Hidden, unfocused real-Electron dual-theme capture & computed-style verification for Item #371
// (Settings toggle & setting row typography unification).
import assert from 'node:assert/strict';
import { mkdir, mkdtemp, readdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { createRequire } from 'node:module';
import { build, transformWithEsbuild } from 'vite';
import { electronTestWindowPath, launchElectronTest } from './electron-test-launch.mjs';

const desktop = fileURLToPath(new URL('..', import.meta.url));
const require = createRequire(new URL('../package.json', import.meta.url));
const outputDir = process.env.PEER_CAPTURE_OUT || path.join(tmpdir(), 'item-371-settings-typography');

const peerAgentBootstrapScript = `
(() => {
  const params = new URLSearchParams(location.search);
  const theme = params.get('theme') === 'dark' ? 'dark' : 'light';
  const noopUnsub = () => () => {};

  const initialSettings = {
    locale: 'zh-CN',
    replyLanguage: 'auto',
    gitBranchPrefix: 'PeerAgent/',
    systemInstructions: '',
    appearance: {
      mode: theme,
      palette: 'frost',
      density: 'comfortable',
      fontScale: 'medium',
      codeFontSize: 12,
      diffMarkerMode: 'color',
      windowMaterial: 'solid',
    },
    projectAgent: {
      proactivity: 'standard',
      quietHours: { enabled: true, start: '22:00', end: '08:00' },
      digestTime: '09:00',
      interactiveResults: false,
      communicationStyle: 'natural',
    },
    inputPrediction: {
      enabled: false,
      continuationEnabled: false,
    },
    modelRouting: {
      roles: {},
    },
  };

  let globalBotPrefs = { ok: true, visible: true, pinned: true, revision: 1 };
  let busState = { ok: true, leases: [], mutes: [], recentEvents: [] };
  let memoryPolicy = {
    globalEnabled: true,
    projectEnabled: true,
    useMemory: true,
    rawAutoCurate: true,
    autoCurate: true,
    rawLearnPreferences: true,
    learnPreferences: true,
    rootStatus: { readOnly: false },
    reasonCodes: [],
    policyEpoch: 1,
  };
  let routingSnapshot = {
    ok: true,
    revision: 1,
    routing: {
      verifierPreferDifferentFamily: true,
      tiers: {
        flagship: { primaryTarget: { runtimeId: 'peer', modelId: 'openai:gpt-5' }, fallbackTargets: [] },
        standard: { primaryTarget: { runtimeId: 'peer', modelId: 'openai:gpt-5' }, fallbackTargets: [] },
        economy: { primaryTarget: { runtimeId: 'peer', modelId: 'openai:gpt-5-mini' }, fallbackTargets: [] },
        vision: { primaryTarget: { runtimeId: 'peer', modelId: 'openai:gpt-5' }, fallbackTargets: [] },
      },
      roles: {
        project_agent: { mode: 'tier', tier: 'standard' },
        session_worker: { mode: 'tier', tier: 'standard' },
        explorer: { mode: 'tier', tier: 'economy' },
        verifier: { mode: 'tier', tier: 'flagship' },
        visual_verifier: { mode: 'tier', tier: 'vision' },
      },
      roleSpendCaps: {},
    },
    providers: [
      { id: 'openai:gpt-5', label: 'GPT-5', providerId: 'openai', providerLabel: 'OpenAI', supportsVision: true },
      { id: 'openai:gpt-5-mini', label: 'GPT-5 Mini', providerId: 'openai', providerLabel: 'OpenAI', supportsVision: false },
    ],
  };

  window.peerAgent = {
    initialSettings,
    getSettings: async () => initialSettings,
    updateSettings: async (patch) => Object.assign(initialSettings, patch),
    setLocale: async () => ({ ok: true }),
    onSettingsChanged: noopUnsub,
    onRuntimeEvent: noopUnsub,
    onWorkspacesChanged: noopUnsub,
    onProjectAgentChanged: noopUnsub,
    onProjectAgentConversationChanged: noopUnsub,
    onProjectAgentGlobalPreferencesChanged: noopUnsub,
    onProjectAgentBusChanged: noopUnsub,
    onProjectAgentVaultChanged: noopUnsub,
    onProjectAgentMemoryChanged: noopUnsub,
    onShortcutsChanged: noopUnsub,
    onShortcutAction: noopUnsub,
    projectAgentGlobalPreferencesGet: async () => globalBotPrefs,
    projectAgentGlobalPreferencesUpdate: async (patch) => {
      globalBotPrefs = { ...globalBotPrefs, ...patch, revision: globalBotPrefs.revision + 1 };
      return globalBotPrefs;
    },
    botBus: {
      list: async () => busState,
      setMute: async () => ({ ok: true, state: busState }),
      forceRelease: async () => ({ ok: true }),
      trace: async () => ({ ok: true, events: [] }),
      message: async () => ({ ok: true }),
      delivery: async () => ({ ok: true }),
      onChange: noopUnsub,
    },
    projectAgentList: async () => ({
      ok: true,
      items: [{
        workspaceId: 'global-peer-bot',
        profile: {
          workspaceId: 'global-peer-bot',
          displayName: 'Peer',
          kind: 'global',
          role: 'global',
        },
      }],
    }),
    projectMemoryList: async () => ({
      ok: true,
      items: [],
      pendingCount: 0,
      policy: memoryPolicy,
    }),
    projectMemoryCandidatesList: async () => ({ ok: true, items: [] }),
    projectMemorySetSwitches: async (patch) => {
      memoryPolicy = { ...memoryPolicy, ...patch, policyEpoch: memoryPolicy.policyEpoch + 1 };
      return { ok: true, effective: memoryPolicy };
    },
    projectAgentWorkspaceRequest: async (method) => {
      if (method === 'vault.global_rules.get') return { ok: true, content: '', revision: 1 };
      if (method === 'vault.rules.list') return { ok: true, items: [], nextCursor: null };
      return { ok: true };
    },
    modelRoutingGet: async () => routingSnapshot,
    modelRoutingPreview: async () => ({
      ok: true,
      routing: routingSnapshot.routing,
      resolutions: [],
    }),
    modelRoutingUpdate: async () => routingSnapshot,
    runtimeDirectoryList: async () => ({
      ok: true,
      defaultInstanceId: 'peer',
      entries: [{
        instance: { instanceId: 'peer', manifestId: 'peer', displayName: 'Peer Core', authMode: 'provider' },
        manifest: { id: 'peer', category: 'builtin', transport: 'direct', settingsSchema: [] },
        probe: { admitted: true, models: ['openai:gpt-5', 'openai:gpt-5-mini'] },
      }],
    }),
    inputPredictionStatus: async () => ({ reason: 'disabled' }),
    getShortcutStatus: async () => ({
      sendMessage: 'enter',
      bindings: {
        globalSearch: { accelerator: 'CommandOrControl+K', isDefault: true },
        toggleSidebar: { accelerator: 'CommandOrControl+\\\\', isDefault: true },
        newConversation: { accelerator: 'CommandOrControl+N', isDefault: true },
        newBot: { accelerator: 'CommandOrControl+Shift+N', isDefault: true },
        toggleDrawer: { accelerator: 'CommandOrControl+Shift+P', isDefault: true },
        filterBots: { accelerator: 'CommandOrControl+F', isDefault: true },
      },
    }),
    computerUse: {
      policy: {
        get: async () => ({
          ok: true,
          revision: 1,
          policy: { enabled: false, allowed_apps: [], bot_apps: {} },
          helper: { ready: true, preflight: { accessibility: 'granted', screen_capture: 'granted' } },
          hardBlacklist: { bundlePrefixes: [] },
        }),
        update: async () => ({ ok: true, revision: 2 }),
      },
      preflight: async () => ({ ok: true, preflight: { accessibility: 'granted', screen_capture: 'granted' } }),
    },
    computerUseHotkeyStatus: async () => true,
    sandboxStatus: async () => ({
      probe: { availability: 'verified_full' },
      claudeShell: { enabled: true, checks: { egress: { verified: true } } },
    }),
    sandboxHooksList: async () => ({ layers: [] }),
    remoteAccessStatus: async () => ({
      ok: true,
      hostId: 'host-local',
      revision: 1,
      enabled: false,
      lanDiscoveryEnabled: true,
      lanListener: false,
      directListener: false,
      lanAdvertising: false,
      relayUrl: null,
      relayRoutesReady: false,
      directEndpoints: [],
      candidateEndpoints: [],
      pendingConfirmations: [],
    }),
    remoteAccessListDevices: async () => ({
      ok: true,
      hostId: 'host-local',
      revision: 1,
      devices: [],
    }),
  };
})();
`;

const fixture = `
import { Component } from 'react';
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import './renderer/src/styles.css';
import './renderer/src/project-agent/styles/bot-drawer.css';
import './renderer/src/project-agent/styles/bot-settings.css';
import { AppearanceProvider } from './renderer/src/appearance/AppearanceProvider.tsx';
import { SettingsPage } from './renderer/src/app/components/SettingsPage.tsx';

class ErrorTrap extends Component<
  { children: React.ReactNode },
  { error: string | null }
> {
  state = { error: null as string | null };
  static getDerivedStateFromError(error: unknown) {
    return { error: String(error) };
  }
  render() {
    if (this.state.error) {
      document.body.dataset.bootError = this.state.error;
      return <pre>{this.state.error}</pre>;
    }
    return this.props.children;
  }
}

const params = new URLSearchParams(location.search);
const theme = params.get('theme') === 'dark' ? 'dark' : 'light';
document.documentElement.dataset.theme = theme;
document.documentElement.dataset.palette = 'frost';
document.documentElement.dataset.fontScale = 'medium';
document.documentElement.dataset.os = 'darwin';

const i18n = createI18n('zh-CN');

createRoot(document.getElementById('root')!).render(
  <ErrorTrap>
    <AppearanceProvider>
      <SettingsPage
        availableLocales={['zh-CN', 'en-US']}
        i18n={i18n}
        initialSection="general"
        modelCount={2}
        onBack={() => {}}
        onLocaleChanged={() => {}}
      />
    </AppearanceProvider>
  </ErrorTrap>,
);
`;

const TYPOGRAPHY_PROPS = ['fontFamily', 'fontSize', 'fontWeight', 'lineHeight', 'color'];

async function buildFixture(output) {
  const id = '\0peer-item-371-fixture.tsx';
  await build({
    root: desktop,
    configFile: path.join(desktop, 'vite.config.ts'),
    logLevel: 'error',
    plugins: [{
      name: 'peer-item-371-fixture',
      enforce: 'pre',
      resolveId(specifier, importer) {
        if (specifier === id) return id;
        if (importer === id && specifier.startsWith('./')) return path.resolve(desktop, specifier);
      },
      load(specifier) {
        if (specifier === id) return transformWithEsbuild(fixture, id, { loader: 'tsx', jsx: 'automatic' });
      },
    }],
    build: {
      outDir: output,
      emptyOutDir: true,
      cssCodeSplit: false,
      rollupOptions: { input: id, output: { entryFileNames: 'fixture.js' } },
    },
  });
  const links = (await readdir(path.join(output, 'assets'))).filter(name => name.endsWith('.css'))
    .map(name => `<link rel="stylesheet" href="./assets/${name}">`).join('');
  await writeFile(path.join(output, 'bootstrap.js'), peerAgentBootstrapScript);
  await writeFile(path.join(output, 'index.html'), `<!doctype html><html><meta charset="utf-8">${links}
    <body><div id="root"></div><script src="./bootstrap.js"></script><script type="module" src="./fixture.js"></script></body></html>`);
}

function measureTextStyle(targetText, selectorHint = '') {
  const scope = selectorHint ? Array.from(document.querySelectorAll(selectorHint)) : Array.from(document.querySelectorAll('*'));
  // Find the deepest element whose trimmed textContent matches targetText
  const matches = scope.filter(el => {
    const text = el.textContent?.trim();
    if (text !== targetText) return false;
    return !Array.from(el.children).some(child => child.textContent?.trim() === targetText);
  });
  const el = matches[0];
  if (!el) return null;
  const cs = getComputedStyle(el);
  const rect = el.getBoundingClientRect();
  return {
    tagName: el.tagName.toLowerCase(),
    parentTagName: el.parentElement?.tagName.toLowerCase() ?? null,
    fontFamily: cs.fontFamily,
    fontSize: cs.fontSize,
    fontWeight: cs.fontWeight,
    lineHeight: cs.lineHeight,
    color: cs.color,
    rect: {
      x: Math.round(rect.x * 10) / 10,
      y: Math.round(rect.y * 10) / 10,
      width: Math.round(rect.width * 10) / 10,
      height: Math.round(rect.height * 10) / 10,
    },
  };
}

function pickTypography(measured) {
  return Object.fromEntries(TYPOGRAPHY_PROPS.map(prop => [prop, measured[prop]]));
}

const built = await mkdtemp(path.join(tmpdir(), 'item371-'));
const pageErrors = [];
const consoleErrors = [];
try {
  await buildFixture(built);
  const launcher = path.join(built, 'main.cjs');
  await writeFile(launcher, `const {app,BrowserWindow}=require('electron');
    const createWindow=require(${JSON.stringify(electronTestWindowPath)}).setupElectronFixtureWindows(app,BrowserWindow);
    app.setPath('userData',${JSON.stringify(path.join(built, 'profile'))});
    app.whenReady().then(() => createWindow({ width: 1120, height: 860, webPreferences: { sandbox: true, contextIsolation: true } })
      .loadFile(${JSON.stringify(path.join(built, 'index.html'))}));`);

  const app = await launchElectronTest({
    args: [launcher],
    executablePath: require('electron'),
    env: { ...process.env, PEER_ELECTRON_SHOW_WINDOW: '0' },
  }, 'hidden');

  try {
    const page = await app.firstWindow();
    page.setDefaultTimeout(20000);
    page.on('pageerror', error => pageErrors.push(String(error)));
    page.on('console', message => { if (message.type() === 'error') consoleErrors.push(message.text()); });
    await mkdir(outputDir, { recursive: true });

    const windowState = () => app.evaluate(({ BrowserWindow }) => {
      const windows = BrowserWindow.getAllWindows();
      return {
        windowVisible: windows.some(win => win.isVisible()),
        windowFocused: windows.some(win => win.isFocused()),
      };
    });

    const assertHiddenUnfocused = async () => {
      const state = await windowState();
      assert.deepEqual(state, { windowVisible: false, windowFocused: false });
      return state;
    };

    const readTextStyle = (text, hint = '') =>
      page.evaluate(({ t, h, fnSource }) => {
        const fn = new Function('targetText', 'selectorHint', `return (${fnSource})(targetText, selectorHint);`);
        return fn(t, h);
      }, { t: text, h: hint, fnSource: measureTextStyle.toString() });

    const openTheme = async (theme) => {
      const url = pathToFileURL(path.join(built, 'index.html'));
      url.search = new URLSearchParams({ theme }).toString();
      await page.goto(url.href);
      await page.getByText('在侧栏显示全局助手', { exact: true }).waitFor({ timeout: 10000 });
      await page.getByText('置顶全局助手', { exact: true }).waitFor({ timeout: 10000 });
      await page.getByText('主动性', { exact: true }).waitFor({ timeout: 10000 });
      await page.getByText('安静时段', { exact: true }).waitFor({ timeout: 10000 });
      // Ensure global bot preferences finished loading so switch enabled/checked states settle
      await page.waitForFunction(() => {
        const sw = document.querySelector('.global-bot-preferences button[role="switch"]');
        return sw && !sw.hasAttribute('disabled');
      });
    };

    await assertHiddenUnfocused();
    const themes = {};

    for (const [theme, fileName] of [
      ['light', 'item-371-settings-typography-paper.png'],
      ['dark', 'item-371-settings-typography-obsidian.png'],
    ]) {
      await openTheme(theme);
      await assertHiddenUnfocused();

      // Scroll the "通知与节奏" card into clean centered view and capture the complete card
      const cardLocator = page.locator('.frost-settings-group', { hasText: '通知与节奏' });
      await cardLocator.scrollIntoViewIfNeeded();
      await page.evaluate(() => {
        const card = Array.from(document.querySelectorAll('.frost-settings-group'))
          .find(el => el.textContent?.includes('通知与节奏'));
        if (card) card.scrollIntoView({ block: 'center', behavior: 'instant' });
      });

      // Wait one frame for layout settle
      await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));

      // Measure required 4 titles + 2 descriptions
      const titleNames = ['在侧栏显示全局助手', '置顶全局助手', '主动性', '安静时段'];
      const descNames = ['隐藏会保留对话与文件', '设置机器人主动汇报与跟进的频率。'];

      const titles = {};
      for (const name of titleNames) {
        const style = await readTextStyle(name, '.frost-settings-group *');
        assert.ok(style, `${theme}: missing title element for "${name}"`);
        titles[name] = style;
      }

      const descriptions = {};
      for (const name of descNames) {
        const style = await readTextStyle(name, '.frost-settings-group *');
        assert.ok(style, `${theme}: missing description element for "${name}"`);
        descriptions[name] = style;
      }

      // Hard assertions: all 4 titles strictly equal across all 5 computed properties
      const canonicalTitle = pickTypography(titles['主动性']);
      for (const name of titleNames) {
        assert.deepEqual(
          pickTypography(titles[name]),
          canonicalTitle,
          `${theme}: title "${name}" must match canonical title style of "主动性"`,
        );
      }

      // Hard assertions: both descriptions strictly equal across all 5 computed properties
      const canonicalDesc = pickTypography(descriptions['设置机器人主动汇报与跟进的频率。']);
      for (const name of descNames) {
        assert.deepEqual(
          pickTypography(descriptions[name]),
          canonicalDesc,
          `${theme}: description "${name}" must match canonical description style`,
        );
      }

      // Verify Switch geometry & vertical alignment inside the card, and zero hover fill on global bot rows
      const rowMetrics = await page.evaluate(() => {
        const card = Array.from(document.querySelectorAll('.frost-settings-group'))
          .find(el => el.textContent?.includes('通知与节奏'));
        const rows = Array.from(card.querySelectorAll('.general-setting-row'));
        return rows.map(row => {
          const title = row.querySelector('.general-setting-copy h3')?.textContent?.trim() ?? '';
          const sw = row.querySelector('button[role="switch"]');
          const rowRect = row.getBoundingClientRect();
          const swRect = sw?.getBoundingClientRect();
          const rowStyle = getComputedStyle(row);
          return {
            title,
            gap: rowStyle.columnGap || rowStyle.gap,
            paddingTop: rowStyle.paddingTop,
            paddingBottom: rowStyle.paddingBottom,
            switchWidth: swRect ? Math.round(swRect.width) : null,
            switchHeight: swRect ? Math.round(swRect.height) : null,
            verticalCenterOffsetPx: swRect
              ? Math.round(Math.abs((swRect.top + swRect.height / 2) - (rowRect.top + rowRect.height / 2)) * 10) / 10
              : null,
          };
        });
      });

      const showRow = rowMetrics.find(r => r.title === '在侧栏显示全局助手');
      const pinRow = rowMetrics.find(r => r.title === '置顶全局助手');
      const proactivityRow = rowMetrics.find(r => r.title === '主动性');
      assert.equal(showRow?.gap, proactivityRow?.gap, `${theme}: global bot row gap must match proactivity row`);
      assert.equal(pinRow?.gap, proactivityRow?.gap, `${theme}: pin row gap must match proactivity row`);
      assert.equal(showRow?.switchWidth, 40, `${theme}: show switch width must be 40px`);
      assert.equal(showRow?.switchHeight, 23, `${theme}: show switch height must be 23px`);
      assert.ok((showRow?.verticalCenterOffsetPx ?? 99) <= 1.5, `${theme}: show switch must be vertically centered`);
      assert.ok((pinRow?.verticalCenterOffsetPx ?? 99) <= 1.5, `${theme}: pin switch must be vertically centered`);

      // Capture the complete "通知与节奏" card with clean paper context around it
      await cardLocator.screenshot({
        path: path.join(outputDir, fileName),
        animations: 'disabled',
      });
      await assertHiddenUnfocused();

      // Sweep checks across other fixed settings pages in the same theme
      const sweptPages = {};

      // 1. General -> Git branch prefix (SettingsRow / .ui-settings-copy)
      const gitTitle = await readTextStyle('分支前缀', '.frost-settings-group *');
      assert.ok(gitTitle, `${theme}: missing Git 分支前缀 title`);
      assert.deepEqual(pickTypography(gitTitle), canonicalTitle, `${theme}: Git 分支前缀 title must match canonical`);
      sweptPages.generalGitSettingsRow = { title: pickTypography(gitTitle) };

      // 2. Appearance -> 界面字体大小
      await page.locator('[data-settings-section="appearance"]').click();
      await page.getByText('界面字体大小', { exact: true }).waitFor();
      const appearanceTitle = await readTextStyle('界面字体大小', '.appearance-settings-row *');
      assert.ok(appearanceTitle, `${theme}: missing Appearance 界面字体大小 title`);
      assert.deepEqual(pickTypography(appearanceTitle), canonicalTitle, `${theme}: Appearance 界面字体大小 title must match canonical`);
      sweptPages.appearance = { title: pickTypography(appearanceTitle) };

      // 3. Personalization -> 个人记忆 toggle row
      await page.locator('[data-settings-section="instructions"]').click();
      await page.locator('.settings-user-memory .bot-memory-setting-row').first().waitFor();
      const memoryMetrics = await page.evaluate(() => {
        const row = document.querySelector('.settings-user-memory .bot-memory-setting-row');
        const titleEl = row?.querySelector('div > span');
        const descEl = row?.querySelector('.bot-drawer-note');
        const pick = el => {
          const cs = getComputedStyle(el);
          return { fontFamily: cs.fontFamily, fontSize: cs.fontSize, fontWeight: cs.fontWeight, lineHeight: cs.lineHeight, color: cs.color };
        };
        return {
          titleText: titleEl?.textContent?.trim(),
          title: titleEl ? pick(titleEl) : null,
          desc: descEl ? pick(descEl) : null,
        };
      });
      assert.deepEqual(memoryMetrics.title, canonicalTitle, `${theme}: Personalization memory toggle title must match canonical`);
      assert.deepEqual(memoryMetrics.desc, canonicalDesc, `${theme}: Personalization memory toggle desc must match canonical`);
      sweptPages.personalizationMemory = memoryMetrics;

      // 4. Shortcuts -> row title & description
      await page.locator('[data-settings-section="shortcuts"]').click();
      await page.locator('.shortcut-row .shortcut-description strong').first().waitFor();
      const shortcutMetrics = await page.evaluate(() => {
        const row = document.querySelector('.shortcut-row');
        const titleEl = row?.querySelector('.shortcut-description strong');
        const descEl = row?.querySelector('.shortcut-description span');
        const pick = el => {
          const cs = getComputedStyle(el);
          return { fontFamily: cs.fontFamily, fontSize: cs.fontSize, fontWeight: cs.fontWeight, lineHeight: cs.lineHeight, color: cs.color };
        };
        return {
          titleText: titleEl?.textContent?.trim(),
          title: titleEl ? pick(titleEl) : null,
          desc: descEl ? pick(descEl) : null,
        };
      });
      assert.deepEqual(shortcutMetrics.title, canonicalTitle, `${theme}: Shortcuts row title must match canonical`);
      assert.deepEqual(shortcutMetrics.desc, canonicalDesc, `${theme}: Shortcuts row desc must match canonical`);
      sweptPages.shortcuts = shortcutMetrics;

      // 5. Model Routing -> toggle strip ("复核优先不同源") & role row ("主对话")
      await page.locator('[data-settings-section="routing"]').click();
      await page.locator('.routing-prefer-copy-title').waitFor();
      const routingMetrics = await page.evaluate(() => {
        const pick = el => {
          const cs = getComputedStyle(el);
          return { fontFamily: cs.fontFamily, fontSize: cs.fontSize, fontWeight: cs.fontWeight, lineHeight: cs.lineHeight, color: cs.color };
        };
        const preferTitle = document.querySelector('.routing-prefer-copy-title');
        const preferDesc = document.querySelector('.routing-prefer-copy-desc');
        const roleTitle = document.querySelector('.routing-role-name');
        const roleDesc = document.querySelector('.routing-role-desc');
        return {
          preferTitle: preferTitle ? pick(preferTitle) : null,
          preferDesc: preferDesc ? pick(preferDesc) : null,
          roleTitle: roleTitle ? pick(roleTitle) : null,
          roleDesc: roleDesc ? pick(roleDesc) : null,
        };
      });
      assert.deepEqual(routingMetrics.preferTitle, canonicalTitle, `${theme}: Routing prefer toggle title must match canonical`);
      assert.deepEqual(routingMetrics.roleTitle, canonicalTitle, `${theme}: Routing role title must match canonical`);
      assert.deepEqual(routingMetrics.preferDesc, canonicalDesc, `${theme}: Routing prefer toggle desc must match canonical`);
      assert.deepEqual(routingMetrics.roleDesc, canonicalDesc, `${theme}: Routing role desc must match canonical`);
      sweptPages.routing = routingMetrics;

      // 6. Security & Permissions -> Computer Use toggle row & Switch geometry
      await page.locator('[data-settings-section="rules"]').click();
      await page.locator('.security-row-main h3').first().waitFor();
      const securityMetrics = await page.evaluate(() => {
        const row = document.querySelector('.security-row');
        const titleEl = row?.querySelector('.security-row-main h3');
        const descEl = row?.querySelector('.security-row-main p');
        const sw = row?.querySelector('button[role="switch"]');
        const swRect = sw?.getBoundingClientRect();
        const pick = el => {
          const cs = getComputedStyle(el);
          return { fontFamily: cs.fontFamily, fontSize: cs.fontSize, fontWeight: cs.fontWeight, lineHeight: cs.lineHeight, color: cs.color };
        };
        return {
          titleText: titleEl?.textContent?.trim(),
          title: titleEl ? pick(titleEl) : null,
          desc: descEl ? pick(descEl) : null,
          switchWidth: swRect ? Math.round(swRect.width) : null,
          switchHeight: swRect ? Math.round(swRect.height) : null,
        };
      });
      assert.deepEqual(securityMetrics.title, canonicalTitle, `${theme}: Security toggle title must match canonical`);
      assert.deepEqual(securityMetrics.desc, canonicalDesc, `${theme}: Security toggle desc must match canonical`);
      assert.equal(securityMetrics.switchWidth, 40, `${theme}: Security switch width must be 40px`);
      assert.equal(securityMetrics.switchHeight, 23, `${theme}: Security switch height must be 23px`);
      sweptPages.permissions = securityMetrics;

      // 7. Mobile Remote Access -> Enable toggle row & Switch geometry
      await page.locator('[data-settings-section="remote"]').click();
      await page.locator('.security-row-main h3').first().waitFor();
      const remoteMetrics = await page.evaluate(() => {
        const row = document.querySelector('.security-row');
        const titleEl = row?.querySelector('.security-row-main h3');
        const descEl = row?.querySelector('.security-row-main p');
        const sw = row?.querySelector('button[role="switch"]');
        const swRect = sw?.getBoundingClientRect();
        const pick = el => {
          const cs = getComputedStyle(el);
          return { fontFamily: cs.fontFamily, fontSize: cs.fontSize, fontWeight: cs.fontWeight, lineHeight: cs.lineHeight, color: cs.color };
        };
        return {
          titleText: titleEl?.textContent?.trim(),
          title: titleEl ? pick(titleEl) : null,
          desc: descEl ? pick(descEl) : null,
          switchWidth: swRect ? Math.round(swRect.width) : null,
          switchHeight: swRect ? Math.round(swRect.height) : null,
        };
      });
      assert.deepEqual(remoteMetrics.title, canonicalTitle, `${theme}: Remote access toggle title must match canonical`);
      assert.deepEqual(remoteMetrics.desc, canonicalDesc, `${theme}: Remote access toggle desc must match canonical`);
      assert.equal(remoteMetrics.switchWidth, 40, `${theme}: Remote access switch width must be 40px`);
      assert.equal(remoteMetrics.switchHeight, 23, `${theme}: Remote access switch height must be 23px`);
      sweptPages.remote = remoteMetrics;

      themes[theme] = {
        screenshot: fileName,
        generalNotificationsCard: {
          titles,
          descriptions,
          allFourTitlesEqual: true,
          bothDescriptionsEqual: true,
          rowMetrics,
        },
        sweptPages,
      };
    }

    const finalWindow = await assertHiddenUnfocused();
    assert.deepEqual(pageErrors, []);
    assert.deepEqual(consoleErrors, []);

    const report = {
      scenario: 'Item #371 Settings toggle & row typography parity across Paper and Obsidian themes',
      ...finalWindow,
      pageErrors,
      consoleErrors,
      themes,
    };
    await writeFile(path.join(outputDir, 'item-371-settings-typography-report.json'), JSON.stringify(report, null, 2));
    console.log(JSON.stringify(report, null, 2));
  } finally {
    await app.close();
  }
} finally {
  await rm(built, { recursive: true, force: true });
}
