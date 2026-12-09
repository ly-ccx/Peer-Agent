// Hidden, unfocused Electron capture for a historical settled Matter timeline.
// Output directory comes from PEER_CAPTURE_OUT. No machine-specific paths.
import { mkdir, mkdtemp, readdir, rm, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { createRequire } from 'node:module';
import { build, transformWithEsbuild } from 'vite';
import { electronTestWindowPath, launchElectronTest } from './electron-test-launch.mjs';

const desktop = fileURLToPath(new URL('..', import.meta.url));
const require = createRequire(new URL('../package.json', import.meta.url));
const outputDir = process.env.PEER_CAPTURE_OUT || path.join(os.tmpdir(), 'item-315-matter-timeline-clean');

function installApi() {
  document.documentElement.dataset.theme = new URLSearchParams(location.search).get('theme') === 'dark' ? 'dark' : 'light';
  window.__evidenceCalls = [];
  window.__traceClicks = 0;
  window.peerAgent = new Proxy({}, {
    get(_target, prop) {
      if (prop === 'projectAgentReadEvidence') return async request => {
        window.__evidenceCalls.push(request);
        return { ok: true, items: [] };
      };
      if (prop === 'projectMatter') return async () => ({ ok: true, events: [], latestSeq: 0 });
      if (typeof prop === 'string' && prop.startsWith('on')) return () => () => {};
      return async () => ({ ok: true });
    },
  });
}

const fixture = `
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { MatterDetailView } from './renderer/src/project-agent/matter/MatterDetailView.tsx';
import { indexBotWork } from './renderer/src/project-agent/state/botWorkState.ts';
import './renderer/src/styles.css';
import './renderer/src/project-agent/styles/bot-matter.css';

const i18n = createI18n('zh-CN');
const hash = 'a'.repeat(64);
const other = 'b'.repeat(64);
const calls = Array.from({ length: 8 }, (_, index) => 'tool-result://call-00491945-902c-46d4-aa1f-5b3c6b1e123' + index);
const garbage = [
  '/var/folders/peer/conversations/matter-315.tool-results/' + hash + '.json',
  '/var/folders/peer/conversations/matter-315.tool-results/' + other + '.json',
  ...calls,
];
const human = 'runs/run-1/report.md';
const run = {
  sessionId: 'session-315', followUpEpoch: 0, role: 'worker', state: 'settled', planId: 'plan-315',
  hostStatus: 'accepted', evidenceRefs: [...garbage, human],
};
const matter = {
  matterId: 'm315', number: 315, title: '任务书时间线', status: 'in_progress', needsYou: false,
  revision: 3, briefRevision: 1, waitReason: null, cancelReason: null, cancelSettling: false,
  doneMeans: '交付报告', deliveryHistory: [], lifecycleState: 'working', latestRunHostStatus: 'accepted',
  lastEffectiveChangeAt: '2026-12-09T12:00:00.000Z',
};
const detail = {
  matter, runs: [run], nextActivitySeq: null, nextRunOffset: null,
  activities: [{
    activityId: 'act-settled', seq: 4, kind: 'run_settled', actorKind: 'host', body: '',
    createdAt: '2026-12-09T12:00:00.000Z', payload: run,
  }],
};
const read = {
  value: detail, error: '', threadError: null, messages: [], deliveryBlocker: null, pendingInputsErrorCode: null,
  reload() {}, loadActivities() {}, loadRuns() {},
};

document.documentElement.dataset.theme = new URLSearchParams(location.search).get('theme') === 'dark' ? 'dark' : 'light';
document.documentElement.style.height = '100%';
document.body.style.margin = '0';
createRoot(document.getElementById('root')).render(
  <div style={{ width: 720, margin: '24px auto' }}>
    <MatterDetailView workspaceId="desktop" matterId="m315" hidden={false} read={read} workIndex={indexBotWork([], false)}
      i18n={i18n} isZh botName="Peer" onRun={() => { window.__traceClicks += 1; }} onEvidence={() => {}} />
  </div>
);
`;

function measureTimeline() {
  const processRef = reference => {
    const value = String(reference).trim().toLowerCase();
    if (!value) return true;
    const scheme = value.split('://')[0];
    if (value.includes('://') && (scheme === 'tool-result' || scheme === 'tool-attempt' || scheme === 'working-plan'
      || (scheme.startsWith('local-') && scheme.endsWith('-artifact')))) return true;
    if (value.includes('.tool-results/') || value.includes('.tool-results\\')) return true;
    const name = value.split(/[/\\]/).at(-1) ?? '';
    const stem = name.endsWith('.json') || name.endsWith('.txt') ? name.slice(0, name.lastIndexOf('.')) : name;
    if (/^call-[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(stem)) return true;
    return /^[0-9a-f]{32,64}$/.test(stem);
  };
  const feed = document.querySelector('.matter-ledger-feed');
  const titles = [...feed.querySelectorAll('.matter-evidence strong')].map(node => (node.textContent || '').trim());
  const garbageTitles = titles.filter(title => /call-/i.test(title) || /^[0-9a-f]{32,}$/i.test(title));
  const text = feed.innerText || '';
  const calls = window.__evidenceCalls || [];
  const invalid = calls.some(request => {
    const refs = [request?.evidenceRef, ...(Array.isArray(request?.evidenceRefs) ? request.evidenceRefs : [])];
    return refs.some(ref => typeof ref === 'string' && processRef(ref));
  });
  return {
    renderedGarbageCardCount: garbageTitles.length + (/call-/i.test(text) || /[0-9a-f]{32,}/i.test(text) ? 1 : 0),
    cardTitles: titles,
    hasViewTraceButton: Boolean(feed.querySelector('.matter-trace-button')),
    traceClicks: window.__traceClicks,
    readEvidenceCalledWithInvalidPath: invalid,
    evidenceCalls: calls.length,
  };
}

async function buildFixture(output) {
  const id = '\0peer-item-315-fixture.tsx';
  await build({
    root: desktop, configFile: path.join(desktop, 'vite.config.ts'), logLevel: 'error',
    plugins: [{ name: 'peer-item-315-fixture', enforce: 'pre',
      resolveId(specifier, importer) {
        if (specifier === id) return id;
        if (importer === id && specifier.startsWith('./')) return path.resolve(desktop, specifier);
      },
      load(specifier) { if (specifier === id) return transformWithEsbuild(fixture, id, { loader: 'tsx', jsx: 'automatic' }); },
    }],
    build: { outDir: output, emptyOutDir: true, cssCodeSplit: false, rollupOptions: { input: id,
      output: { entryFileNames: 'fixture.js' } } },
  });
  const links = (await readdir(path.join(output, 'assets'))).filter(name => name.endsWith('.css'))
    .map(name => `<link rel="stylesheet" href="./assets/${name}">`).join('');
  await writeFile(path.join(output, 'index.html'), `<!doctype html><html><meta charset="utf-8">${links}
    <style>html,body,#root{margin:0;background:var(--paper-sheet)}</style>
    <body><div id="root"></div><script>(${installApi.toString()})();</script><script type="module" src="./fixture.js"></script></body></html>`);
}

const built = await mkdtemp(path.join(os.tmpdir(), 'item315-'));
const pageErrors = [];
const consoleErrors = [];
const scenes = {};
try {
  await buildFixture(built);
  const launcher = path.join(built, 'main.cjs');
  await writeFile(launcher, `const {app,BrowserWindow}=require('electron');
    const createWindow=require(${JSON.stringify(electronTestWindowPath)}).setupElectronFixtureWindows(app,BrowserWindow);
    app.setPath('userData',${JSON.stringify(path.join(built, 'profile'))});
    app.whenReady().then(() => createWindow({ width: 960, height: 800, webPreferences: { sandbox: true, contextIsolation: true } })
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
    const shoot = async (name, theme) => {
      const url = pathToFileURL(path.join(built, 'index.html'));
      url.search = new URLSearchParams({ theme }).toString();
      await page.goto(url.href);
      await page.getByRole('button', { name: '查看执行轨迹' }).waitFor();
      await page.waitForFunction(() => Array.isArray(window.__evidenceCalls) && window.__evidenceCalls.length > 0);
      await page.evaluate(() => document.querySelector('.matter-trace-button')?.click());
      await page.evaluate(() => document.fonts.ready);
      const sample = await page.evaluate(measureTimeline);
      scenes[name] = sample;
      await page.locator('.matter-ledger-feed').screenshot({ path: path.join(outputDir, name), animations: 'disabled' });
      return sample;
    };
    const obsidian = await shoot('01-matter-timeline-obsidian.png', 'dark');
    const paper = await shoot('02-matter-timeline-paper.png', 'light');
    const windowState = await app.evaluate(({ BrowserWindow }) => {
      const win = BrowserWindow.getAllWindows()[0];
      return { windowVisible: win.isVisible(), windowFocused: win.isFocused() };
    });
    const report = {
      renderedGarbageCardCount: obsidian.renderedGarbageCardCount + paper.renderedGarbageCardCount,
      hasViewTraceButton: obsidian.hasViewTraceButton && paper.hasViewTraceButton && obsidian.traceClicks === 1 && paper.traceClicks === 1,
      readEvidenceCalledWithInvalidPath: obsidian.readEvidenceCalledWithInvalidPath || paper.readEvidenceCalledWithInvalidPath,
      windowVisible: windowState.windowVisible,
      windowFocused: windowState.windowFocused,
      pageErrors,
      consoleErrors,
      scenes,
    };
    await writeFile(path.join(outputDir, 'report.json'), JSON.stringify(report, null, 2));
    const problems = [];
    if (report.renderedGarbageCardCount !== 0) problems.push('garbage cards ' + report.renderedGarbageCardCount);
    if (report.hasViewTraceButton !== true) problems.push('trace button ' + JSON.stringify({ obsidian, paper }));
    if (report.readEvidenceCalledWithInvalidPath !== false) problems.push('invalid evidence read');
    if (report.windowVisible !== false || report.windowFocused !== false) problems.push('window visible or focused');
    if (pageErrors.length || consoleErrors.length) problems.push('errors ' + JSON.stringify({ pageErrors, consoleErrors }));
    if (problems.length) throw new Error(problems.join('; '));
    console.log(JSON.stringify({ outputDir, ...report, scenes: undefined }, null, 2));
  } finally {
    await app.close();
  }
} finally {
  await rm(built, { recursive: true, force: true });
}
