// Hidden, unfocused dual-theme visual and quantitative verification for Item #341:
// 1. ModelRoutingPanel initial loading state (!view && loading === true) renders Frost v2
//    solid 1px paper skeleton cards (2x2 tier cards + role list card) with ZERO top-right
//    isolated "正在读取设置..." text in .routing-page-head.
// 2. Resolving modelRoutingGet immediately transitions to real tier & role cards while
//    echoing saved non-default external models even before background probes complete.
// 3. Post-load save feedback still renders normally in .routing-page-head.
import { mkdir, mkdtemp, readdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { createRequire } from 'node:module';
import { build, transformWithEsbuild } from 'vite';
import { electronTestWindowPath, launchElectronTest } from './electron-test-launch.mjs';

const desktop = fileURLToPath(new URL('..', import.meta.url));
const require = createRequire(new URL('../package.json', import.meta.url));
const outputDir = process.env.PEER_CAPTURE_OUT || path.join(tmpdir(), 'item-341-routing-loading');

const fixture = `
import { Component } from 'react';
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { UnsavedChangesProvider } from './renderer/src/ui/forms/UnsavedChanges.tsx';
import { ModelRoutingPanel } from './renderer/src/app/components/settings/ModelRoutingPanel.tsx';
import './renderer/src/styles.css';
import './renderer/src/app/components/settings-controls.css';
import './renderer/src/styles/settings-page.css';
import './renderer/src/ui/settings/frost-settings.css';
import './renderer/src/app/components/settings/model-routing.css';

class Boundary extends Component {
  constructor(props) { super(props); this.state = { error: '' }; }
  static getDerivedStateFromError(error) { return { error: String(error && error.stack || error) }; }
  render() { return this.state.error ? <pre id="boot-error">{this.state.error}</pre> : this.props.children; }
}

const i18n = createI18n('zh-CN');

function App() {
  const params = new URLSearchParams(location.search);
  const theme = params.get('theme') === 'light' ? 'light' : 'dark';
  document.documentElement.dataset.theme = theme;
  document.documentElement.dataset.palette = 'frost';
  document.documentElement.lang = 'zh-CN';
  return (
    <Boundary>
      <div className="settings-page" style={{ height: '100vh', gridTemplateColumns: '1fr' }}>
        <section className="settings-content" style={{ overflow: 'auto', minHeight: '100vh' }}>
          <UnsavedChangesProvider i18n={i18n}>
            <ModelRoutingPanel i18n={i18n} />
          </UnsavedChangesProvider>
        </section>
      </div>
    </Boundary>
  );
}

createRoot(document.getElementById('root')).render(<App />);
`;

async function buildFixture(output) {
  const id = '\0peer-item-341-fixture.tsx';
  await build({
    root: desktop,
    configFile: path.join(desktop, 'vite.config.ts'),
    logLevel: 'error',
    plugins: [{
      name: 'peer-item-341-fixture',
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
  const links = (await readdir(path.join(output, 'assets')))
    .filter((name) => name.endsWith('.css'))
    .map((name) => `<link rel="stylesheet" href="./assets/${name}">`)
    .join('');

  const preloadApi = `<script>
    (() => {
      const __off = () => () => {};
      let routingDeferred = null;
      let probeDeferred = null;
      let routingState = {
        routing: {
          tiers: {
            strong: {
              primary: 'deepseek-r1',
              fallbacks: [],
              primaryTarget: { runtimeId: 'codex-default', modelId: 'gpt-5.4', reasoningEffort: 'high' },
              fallbackTargets: [{ runtimeId: 'local:peer', modelId: 'deepseek-r1' }],
            },
            fast: {
              primary: 'deepseek-chat',
              fallbacks: [],
              primaryTarget: { runtimeId: 'local:peer', modelId: 'deepseek-chat' },
              fallbackTargets: [],
            },
            economy: {
              primary: 'deepseek-chat',
              fallbacks: [],
              primaryTarget: { runtimeId: 'local:peer', modelId: 'deepseek-chat' },
              fallbackTargets: [],
            },
            vision: {
              primary: 'deepseek-vl',
              fallbacks: [],
              primaryTarget: { runtimeId: 'local:peer', modelId: 'deepseek-vl' },
              fallbackTargets: [],
            },
          },
          roles: {
            project_agent: { mode: 'tier', tier: 'strong' },
            session_worker: { mode: 'tier', tier: 'strong' },
            explorer: { mode: 'tier', tier: 'fast' },
            verifier: { mode: 'tier', tier: 'strong' },
            visual_verifier: { mode: 'tier', tier: 'vision' },
            memory_curator: { mode: 'tier', tier: 'economy' },
            compactor: { mode: 'tier', tier: 'economy' },
            objective_probe: { mode: 'tier', tier: 'economy' },
          },
          verifierPreferDifferentFamily: true,
        },
        providers: [
          { id: 'deepseek-r1', label: 'DeepSeek R1', providerName: 'DeepSeek', groupId: 'deepseek', model: 'deepseek-reasoner', supportsVision: false, supportsTools: true, supportsStructured: true, contextTokens: 128000 },
          { id: 'deepseek-chat', label: 'DeepSeek V3', providerName: 'DeepSeek', groupId: 'deepseek', model: 'deepseek-chat', supportsVision: false, supportsTools: true, supportsStructured: true, contextTokens: 128000 },
          { id: 'deepseek-vl', label: 'DeepSeek VL', providerName: 'DeepSeek', groupId: 'deepseek', model: 'deepseek-vl', supportsVision: true, supportsTools: true, supportsStructured: true, contextTokens: 128000 },
        ],
        singleModel: false,
        runtimes: [
          {
            instanceId: 'local:peer',
            manifestId: 'peer',
            displayName: 'Peer Core',
            kind: 'peer',
            ready: true,
            subtitle: 'Peer',
            models: [
              { id: 'deepseek-r1', label: 'DeepSeek R1', providerName: 'DeepSeek', family: 'deepseek', supportsVision: false },
              { id: 'deepseek-chat', label: 'DeepSeek V3', providerName: 'DeepSeek', family: 'deepseek', supportsVision: false },
              { id: 'deepseek-vl', label: 'DeepSeek VL', providerName: 'DeepSeek', family: 'deepseek', supportsVision: true },
            ],
          },
          {
            instanceId: 'codex-default',
            manifestId: 'codex',
            displayName: 'Codex CLI',
            kind: 'codex',
            ready: false,
            probing: true,
            subtitle: 'OpenAI Codex CLI',
            models: [{ id: 'default', label: 'Engine default', family: 'openai', supportsVision: false }],
          },
        ],
      };

      const manifests = {
        manifests: [
          { id: 'peer', category: 'builtin', transport: 'peer_native', displayName: 'Peer Core', shortDescription: 'Peer', capabilities: { workerEpisode: true, directChat: true } },
          { id: 'codex', category: 'native_cli', transport: 'codex_app_server', displayName: 'Codex CLI', shortDescription: 'OpenAI Codex CLI', capabilities: { workerEpisode: true, directChat: true } },
        ],
      };
      const instances = {
        revision: 7,
        defaultInstanceId: 'local:peer',
        instances: [
          { instanceId: 'local:peer', manifestId: 'peer', displayName: 'Peer Core', enabled: true },
          { instanceId: 'codex-default', manifestId: 'codex', displayName: 'Codex CLI', enabled: true },
        ],
        discoveredInstances: [],
      };
      const probeResult = {
        revision: 7,
        probes: [{
          instanceId: 'codex-default',
          manifestId: 'codex',
          kind: 'codex',
          transport: 'codex_app_server',
          installationPath: '/usr/local/bin/codex',
          admitted: true,
          admissionCode: null,
          admissionBlockers: [],
          version: 'codex 0.42.0',
          protocol: 'app-server',
          capabilities: null,
          diagnostic: null,
          routingModels: [
            { id: 'gpt-5.4', label: 'GPT 5.4', family: 'openai', supportsVision: true, reasoningEffortLevels: ['medium', 'high', 'xhigh'] },
            { id: 'gpt-5.3-codex', label: 'GPT 5.3 Codex', family: 'openai', supportsVision: false, reasoningEffortLevels: ['medium', 'high'] },
          ],
        }],
      };

      window.__peerTestControl = {
        resolveRouting() {
          if (routingDeferred) {
            routingDeferred(structuredClone(routingState));
            routingDeferred = null;
          }
        },
        resolveProbe() {
          if (probeDeferred) {
            probeDeferred(structuredClone(probeResult));
            probeDeferred = null;
          }
        },
      };

      window.peerAgent = new Proxy({
        getSettings: async () => ({}),
        modelRoutingGet: () => new Promise((resolve) => { routingDeferred = resolve; }),
        modelRoutingPreview: async () => ({
          ...structuredClone(routingState),
          resolutions: Object.keys(routingState.routing.roles).map((role) => ({
            role,
            ok: true,
            runtimeId: 'local:peer',
            modelId: 'deepseek-chat',
            modelProviderId: 'deepseek-chat',
            label: 'DeepSeek V3',
            source: 'tier',
            missing: null,
            reason: null,
            spendExceeded: false,
            sameFamilyAsWorker: false,
          })),
        }),
        modelRoutingUpdate: async (patch) => {
          routingState = {
            ...routingState,
            routing: {
              ...routingState.routing,
              ...patch,
              tiers: { ...routingState.routing.tiers, ...(patch?.tiers ?? {}) },
              roles: { ...routingState.routing.roles, ...(patch?.roles ?? {}) },
            },
          };
          return structuredClone(routingState);
        },
        runtimeManifestsList: async () => structuredClone(manifests),
        runtimeInstancesList: async () => structuredClone(instances),
        runtimeInstancesProbe: () => new Promise((resolve) => { probeDeferred = resolve; }),
      }, {
        get(target, prop) {
          if (Object.prototype.hasOwnProperty.call(target, prop)) return target[prop];
          if (typeof prop === 'string' && prop.startsWith('on')) return __off;
          return async () => ({ ok: true });
        },
      });
    })();
  </script>`;

  await writeFile(
    path.join(output, 'index.html'),
    `<!doctype html><html><meta charset="utf-8">${links}${preloadApi}<body><div id="root"></div><script type="module" src="./fixture.js"></script></body></html>`,
  );
}

function measureLoadingState() {
  const resolveColor = (varName) => {
    const probe = document.createElement('div');
    probe.style.backgroundColor = `var(${varName})`;
    probe.style.display = 'none';
    document.body.appendChild(probe);
    const color = getComputedStyle(probe).backgroundColor;
    probe.remove();
    return color;
  };
  const head = document.querySelector('.routing-page-head');
  const headFeedback = head?.querySelector('.ui-form-feedback');
  const headText = head?.textContent?.trim() ?? '';
  const skeleton = document.querySelector('.settings-loading-skeleton');
  const cards = [...document.querySelectorAll('[data-settings-skeleton-card]')].map((node) => {
    const rect = node.getBoundingClientRect();
    const style = getComputedStyle(node);
    return {
      kind: node.getAttribute('data-settings-skeleton-card'),
      visible: rect.width > 0 && rect.height > 0,
      width: Math.round(rect.width),
      height: Math.round(rect.height),
      borderTopWidth: style.borderTopWidth,
      backgroundColor: style.backgroundColor,
    };
  });
  const paperRaised = resolveColor('--paper-raised');
  const paperSheet = resolveColor('--paper-sheet');
  const content = document.querySelector('.settings-content');
  return {
    theme: document.documentElement.dataset.theme,
    paperRaised,
    paperSheet,
    headHasFeedback: Boolean(headFeedback),
    headHasLoadingText: headText.includes('正在读取设置'),
    headText,
    skeletonRole: skeleton?.getAttribute('role') ?? null,
    skeletonAriaLabel: skeleton?.getAttribute('aria-label') ?? null,
    skeletonVisibleText: skeleton?.textContent?.trim() ?? '',
    visibleCardCount: cards.filter((c) => c.visible).length,
    allCardsSolid1pxPaperRaised: cards.length >= 4 && cards.every(
      (c) => c.visible && c.borderTopWidth === '1px' && c.backgroundColor === paperRaised && c.backgroundColor !== paperSheet,
    ),
    cards,
    overflowX: content ? content.scrollWidth > content.clientWidth + 1 : true,
  };
}

function measureLoadedState() {
  const tierCards = [...document.querySelectorAll('[data-routing-tier]')];
  const roleRows = [...document.querySelectorAll('.routing-role-row')];
  const strongCard = document.querySelector('[data-routing-tier="strong"]');
  const headFeedback = document.querySelector('.routing-page-head .ui-form-feedback');
  return {
    hasSkeleton: Boolean(document.querySelector('.settings-loading-skeleton')),
    tierCardCount: tierCards.length,
    roleRowCount: roleRows.length,
    strongCardText: strongCard?.textContent?.trim() ?? '',
    headFeedbackText: headFeedback?.textContent?.trim() ?? '',
  };
}

const built = await mkdtemp(path.join(tmpdir(), 'item341-'));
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
    page.on('pageerror', (error) => pageErrors.push(String(error)));
    page.on('console', (message) => { if (message.type() === 'error') consoleErrors.push(message.text()); });
    await mkdir(outputDir, { recursive: true });

    const captureTheme = async (theme, pngName) => {
      const url = pathToFileURL(path.join(built, 'index.html'));
      url.search = new URLSearchParams({ theme }).toString();
      await page.goto(url.href);
      await page.locator('.settings-loading-skeleton').waitFor();
      await page.evaluate(() => document.fonts.ready);
      await page.waitForTimeout(160);

      const loadingMetrics = await page.evaluate(measureLoadingState);
      await page.screenshot({
        path: path.join(outputDir, pngName),
        animations: 'disabled',
      });

      // Transition to loaded state while background probe is still pending.
      await page.evaluate(() => window.__peerTestControl.resolveRouting());
      await page.locator('[data-routing-tier="strong"]').waitFor();
      await page.waitForTimeout(120);
      const loadedBeforeProbe = await page.evaluate(measureLoadedState);

      // Resolve background probe and verify zero reload / zero flicker.
      await page.evaluate(() => window.__peerTestControl.resolveProbe());
      await page.waitForTimeout(120);
      const loadedAfterProbe = await page.evaluate(measureLoadedState);

      // Trigger a save via the switch and verify post-load feedback appears in header.
      await page.locator('.routing-prefer-strip [role="switch"]').click();
      await page.locator('.routing-page-head .ui-form-feedback').waitFor();
      const afterSave = await page.evaluate(measureLoadedState);

      return { loadingMetrics, loadedBeforeProbe, loadedAfterProbe, afterSave };
    };

    const obsidian = await captureTheme('dark', 'item-341-routing-loading-obsidian.png');
    const paper = await captureTheme('light', 'item-341-routing-loading-paper.png');

    const windowState = await app.evaluate(({ BrowserWindow }) => {
      const win = BrowserWindow.getAllWindows()[0];
      return { windowVisible: win.isVisible(), windowFocused: win.isFocused() };
    });

    const report = {
      ...windowState,
      pageErrors,
      consoleErrors,
      obsidian,
      paper,
    };
    await writeFile(
      path.join(outputDir, 'item-341-routing-loading-report.json'),
      JSON.stringify(report, null, 2),
    );

    const problems = [];
    if (windowState.windowVisible !== false) problems.push('windowVisible was not false');
    if (windowState.windowFocused !== false) problems.push('windowFocused was not false');
    if (pageErrors.length) problems.push(`pageErrors: ${pageErrors.join('; ')}`);
    if (consoleErrors.length) problems.push(`consoleErrors: ${consoleErrors.join('; ')}`);

    for (const [name, sample] of [['obsidian', obsidian], ['paper', paper]]) {
      const lm = sample.loadingMetrics;
      if (lm.headHasFeedback) problems.push(`${name}: .routing-page-head unexpectedly rendered .ui-form-feedback during initial loading`);
      if (lm.headHasLoadingText) problems.push(`${name}: .routing-page-head still contains 正在读取设置 text`);
      if (lm.skeletonRole !== 'status') problems.push(`${name}: skeleton missing role=status`);
      if (lm.skeletonVisibleText !== '') problems.push(`${name}: skeleton contains visible text "${lm.skeletonVisibleText}"`);
      if (lm.visibleCardCount < 4) problems.push(`${name}: expected >= 4 skeleton cards, got ${lm.visibleCardCount}`);
      if (!lm.allCardsSolid1pxPaperRaised) problems.push(`${name}: skeleton cards did not match solid 1px --paper-raised distinct from --paper-sheet`);
      if (lm.overflowX) problems.push(`${name}: horizontal overflow in loading state`);

      if (sample.loadedBeforeProbe.hasSkeleton) problems.push(`${name}: skeleton did not clear after routing load`);
      if (sample.loadedBeforeProbe.tierCardCount !== 4) problems.push(`${name}: expected 4 tier cards after load`);
      if (!sample.loadedBeforeProbe.strongCardText.includes('Codex CLI') || !sample.loadedBeforeProbe.strongCardText.includes('gpt-5.4')) {
        problems.push(`${name}: saved external model Codex CLI / gpt-5.4 did not echo before probe resolved: "${sample.loadedBeforeProbe.strongCardText}"`);
      }
      if (sample.loadedAfterProbe.hasSkeleton) problems.push(`${name}: background probe triggered loading skeleton again`);
      if (!sample.afterSave.headFeedbackText.includes('已保存')) {
        problems.push(`${name}: post-load save feedback missing 已保存, got "${sample.afterSave.headFeedbackText}"`);
      }
    }

    if (problems.length) {
      throw new Error(`Item #341 capture assertions failed:\n- ${problems.join('\n- ')}`);
    }
    console.log(`Captured Obsidian + Paper screenshots and JSON report in ${outputDir}`);
  } finally {
    await app.close();
  }
} finally {
  await rm(built, { recursive: true, force: true });
}
