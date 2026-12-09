// Hidden, unfocused Electron capture for the reply-details paper cards.
// Production ReplyDetails inside the production drawer chrome. No desktop popup.
import { mkdir, mkdtemp, readdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { createRequire } from 'node:module';
import { build, transformWithEsbuild } from 'vite';
import { electronTestWindowPath, launchElectronTest } from './electron-test-launch.mjs';

const desktop = fileURLToPath(new URL('..', import.meta.url));
const require = createRequire(new URL('../package.json', import.meta.url));
const outputDir = process.env.PEER_ITEM_301_OUT
  ?? '/Users/yinliang/.gemini/antigravity-cli/brain/71d2dce5-5321-4860-b86b-b7cf7bbdfbf8/scratch/item-301-reply-details-cards';

const fixture = `
import { useState } from 'react';
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { ReplyDetails } from './renderer/src/project-agent/conversation/ReplyDetails.tsx';
import { indexBotWork } from './renderer/src/project-agent/state/botWorkState.ts';
import './renderer/src/styles.css';
import './renderer/src/project-agent/styles/bot-drawer.css';

const i18n = createI18n('zh-CN');
const workIndex = indexBotWork([], true);
const started = Date.parse('2026-12-09T06:00:00Z');
const message = {
  id: 'reply-301', kind: 'agent_reply', role: 'assistant', content: '已核对仓库里的回复详情。',
  createdAt: new Date(started).toISOString(), replyTo: [], sources: [], marks: [], dispositions: [], rounds: [],
  proactive: false, cards: [], quoteRefs: [],
  traceModelSpans: [{ startedAtMs: started + 1000, endedAtMs: started + 125000, durationMs: 124000, text: '先看抽屉结构，再核对失败的路径。' }],
  meta: {
    evidenceRefs: ['tool-result://read-1', 'interactive-result://poison'],
    diagnosticTiming: { startedAt: new Date(started).toISOString(), durationMs: 138000, outcome: 'error' },
    traceSummary: { steps: 4, failures: 1, totalDurationMs: 138000 },
  },
};
const processRounds = [{ text: '', toolCalls: [
  { name: 'read_file', toolCallId: 'read-1', input: { path: 'README.md' }, result: { ok: true, text: 'Peer Agent' },
    evidenceRef: 'tool-result://read-1', startedAtMs: started + 2000, endedAtMs: started + 3200, durationMs: 1200, effectStatus: 'success',
    trace: { verb: 'read', status: 'done', targetSummary: 'README.md' } },
  { name: 'grep', toolCallId: 'grep-1', input: { pattern: 'border-bottom', path: 'bot-reply-trace.css' }, result: { ok: true, matchCount: 3 },
    evidenceRef: 'tool-result://grep-1', startedAtMs: started + 4000, endedAtMs: started + 6100, durationMs: 2100, effectStatus: 'success',
    trace: { verb: 'grep', status: 'done', targetSummary: 'border-bottom' } },
  { name: 'read_file', toolCallId: 'fail', input: { path: '../secret' }, result: { ok: false, code: 'invalid_path', error: 'path escapes the workspace' },
    evidenceRef: 'interactive-result://poison', startedAtMs: started + 8000, endedAtMs: started + 8600, durationMs: 600, effectStatus: 'failed',
    trace: { verb: 'read', status: 'failed', errorCode: 'invalid_path', errorSummary: 'path escapes the workspace', targetSummary: '../secret' } },
  { name: 'bash', toolCallId: 'bash-1', input: { command: 'git status --short' }, result: { ok: true, text: '' },
    evidenceRef: 'tool-result://bash-1', startedAtMs: started + 10000, endedAtMs: started + 14000, durationMs: 4000, effectStatus: 'success',
    trace: { verb: 'bash', status: 'done', commandPreview: 'git status --short' } },
] }];
const row = { type: 'message', message, processRounds };

function Drawer() {
  const [open, setOpen] = useState({ 'tool:fail': true });
  const params = new URLSearchParams(location.search);
  document.documentElement.dataset.theme = params.get('theme') === 'dark' ? 'dark' : 'light';
  document.documentElement.dataset.palette = 'frost';
  return <div className="bot-shell" style={{ height: '100vh', display: 'flex', background: 'var(--chrome-canvas)' }}>
    <div style={{ flex: 1 }} />
    <aside className="bot-drawer-dock is-open" style={{ height: '100vh' }}>
      <div className="bot-drawer-body">
        <div className="bot-drawer-chrome">
          <header className="bot-drawer-head"><p>回复详情</p></header>
        </div>
        <div className="bot-detail-content">
          <div className="bot-reply-details-slot">
            <ReplyDetails row={row} workspaceId="bot" botName="peer-dev" workspacePath="/repo" workIndex={workIndex} i18n={i18n}
              disclosure={{ open, toggle: (key, next) => setOpen(current => ({ ...current, [key]: next })) }} onOpenWork={() => {}} />
          </div>
        </div>
      </div>
    </aside>
  </div>;
}

const params = new URLSearchParams(location.search);
document.documentElement.dataset.theme = params.get('theme') === 'dark' ? 'dark' : 'light';
document.documentElement.dataset.palette = 'frost';
document.documentElement.style.height = '100%';
document.body.style.height = '100%';
document.body.style.margin = '0';
createRoot(document.getElementById('root')).render(<Drawer />);
`;

function measureDrawer() {
  const chrome = document.querySelector('.bot-drawer-chrome');
  const card = document.querySelector('.bot-trace-overview-card');
  const root = document.querySelector('.bot-detail-content');
  const chromeBox = chrome.getBoundingClientRect();
  const cardBox = card.getBoundingClientRect();
  const width = style => Number.parseFloat(style) || 0;
  const isDivider = element => {
    const style = getComputedStyle(element);
    return width(style.borderBottomWidth) >= 1
      && width(style.borderTopWidth) === 0
      && width(style.borderLeftWidth) === 0
      && width(style.borderRightWidth) === 0;
  };
  const text = root.innerText;
  const expand = root.querySelector('.bot-trace-expand');
  const icon = expand.querySelector('svg').getBoundingClientRect();
  const range = document.createRange();
  const label = [...expand.childNodes].find(node => node.nodeType === Node.TEXT_NODE && node.textContent.trim());
  range.selectNodeContents(label);
  const labelBox = range.getBoundingClientRect();
  const expandRect = expand.getBoundingClientRect();
  return {
    topGapFromDrawerHeaderToFirstCardPx: Math.round((cardBox.top - chromeBox.bottom) * 10) / 10,
    expandButton: {
      height: Math.round(expandRect.height),
      width: Math.round(expandRect.width * 10) / 10,
      iconTextCenterDeltaY: Math.round(Math.abs((icon.top + icon.height / 2) - (labelBox.top + labelBox.height / 2)) * 10) / 10,
    },
    stepRowBorderBottomCount: [...root.querySelectorAll('.bot-tool-step, .bot-trace-burst')]
      .filter(element => width(getComputedStyle(element).borderBottomWidth) !== 0).length,
    sectionDividerBorderBottomCount: [...root.querySelectorAll('*')].filter(isDivider).length,
    hasEvidenceListSection: Boolean(root.querySelector('.bot-evidence-section, .bot-evidence-list'))
      || text.includes('回复依据') || /操作记录\s*\d/.test(text),
    drawerHeaderHeight: Math.round(chromeBox.height),
    failedOpen: Boolean(root.querySelector('.bot-trace-step[data-failed="true"][open]')),
    readError: text.includes('读取失败'),
  };
}

async function buildFixture(output) {
  const id = '\0peer-item-301-fixture.tsx';
  await build({
    root: desktop, configFile: path.join(desktop, 'vite.config.ts'), logLevel: 'error',
    plugins: [{ name: 'peer-item-301-fixture', enforce: 'pre',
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
    <body><div id="root"></div><script type="module" src="./fixture.js"></script></body></html>`);
}

const built = await mkdtemp(path.join(tmpdir(), 'item301-'));
const pageErrors = [];
const consoleErrors = [];
try {
  await buildFixture(built);
  const launcher = path.join(built, 'main.cjs');
  await writeFile(launcher, `const {app,BrowserWindow}=require('electron');
    const createWindow=require(${JSON.stringify(electronTestWindowPath)}).setupElectronFixtureWindows(app,BrowserWindow);
    app.setPath('userData',${JSON.stringify(path.join(built, 'profile'))});
    app.whenReady().then(() => createWindow({ width: 1100, height: 900, webPreferences: { sandbox: true, contextIsolation: true } })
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
    const open = async theme => {
      const url = pathToFileURL(path.join(built, 'index.html'));
      url.search = new URLSearchParams({ theme }).toString();
      await page.goto(url.href);
      await page.locator('.bot-trace-overview-card').waitFor();
      await page.locator('.bot-trace-step[data-failed="true"][open]').waitFor();
    };
    await open('light');
    const paper = await page.evaluate(measureDrawer);
    await page.locator('.bot-drawer-dock').screenshot({ path: path.join(outputDir, '01-reply-details-paper.png'), animations: 'disabled' });
    await open('dark');
    const obsidian = await page.evaluate(measureDrawer);
    await page.locator('.bot-drawer-dock').screenshot({ path: path.join(outputDir, '02-reply-details-obsidian.png'), animations: 'disabled' });
    await open('light');
    await page.getByRole('button', { name: '宽画布展开' }).click();
    await page.locator('.bot-trace-dialog.is-settled .bot-trace-header').waitFor();
    const wideDialogHeaderHeight = await page.locator('.bot-trace-dialog .bot-trace-header').evaluate(node => Math.round(node.getBoundingClientRect().height));
    await page.locator('.bot-trace-dialog').screenshot({ path: path.join(outputDir, '03-reply-details-wide-paper.png'), animations: 'disabled' });
    const windowState = await app.evaluate(({ BrowserWindow }) => {
      const win = BrowserWindow.getAllWindows()[0];
      return { windowVisible: win.isVisible(), windowFocused: win.isFocused() };
    });
    const report = {
      ...paper,
      obsidianTopGapFromDrawerHeaderToFirstCardPx: obsidian.topGapFromDrawerHeaderToFirstCardPx,
      obsidianExpandButton: obsidian.expandButton,
      wideDialogHeaderHeight,
      ...windowState,
      pageErrors,
      consoleErrors,
    };
    await writeFile(path.join(outputDir, 'report.json'), JSON.stringify(report, null, 2));
    const problems = [];
    if (paper.topGapFromDrawerHeaderToFirstCardPx < 10 || paper.topGapFromDrawerHeaderToFirstCardPx > 14) problems.push('paper top gap ' + paper.topGapFromDrawerHeaderToFirstCardPx);
    if (obsidian.topGapFromDrawerHeaderToFirstCardPx < 10 || obsidian.topGapFromDrawerHeaderToFirstCardPx > 14) problems.push('obsidian top gap ' + obsidian.topGapFromDrawerHeaderToFirstCardPx);
    if (paper.stepRowBorderBottomCount !== 0 || obsidian.stepRowBorderBottomCount !== 0) problems.push('step borders');
    if (paper.sectionDividerBorderBottomCount !== 0 || obsidian.sectionDividerBorderBottomCount !== 0) problems.push('section dividers ' + paper.sectionDividerBorderBottomCount);
    if (paper.hasEvidenceListSection || obsidian.hasEvidenceListSection) problems.push('evidence list still present');
    if (paper.drawerHeaderHeight !== 48 || obsidian.drawerHeaderHeight !== 48) problems.push('drawer header ' + paper.drawerHeaderHeight);
    if (wideDialogHeaderHeight !== 48) problems.push('wide header ' + wideDialogHeaderHeight);
    if (windowState.windowVisible !== false || windowState.windowFocused !== false) problems.push('window visible or focused');
    if (pageErrors.length || consoleErrors.length) problems.push('errors ' + JSON.stringify({ pageErrors, consoleErrors }));
    if (!paper.failedOpen || paper.readError) problems.push('failed step or read error ' + JSON.stringify(paper));
    for (const sample of [paper.expandButton, obsidian.expandButton]) {
      if (sample.iconTextCenterDeltaY > 2 || sample.height !== 26 || sample.width < 58) problems.push('expand button ' + JSON.stringify(sample));
    }
    if (problems.length) throw new Error(problems.join('; ') + ' ' + JSON.stringify(report));
    console.log(JSON.stringify(report, null, 2));
  } finally {
    await app.close();
  }
} finally {
  await rm(built, { recursive: true, force: true });
}
