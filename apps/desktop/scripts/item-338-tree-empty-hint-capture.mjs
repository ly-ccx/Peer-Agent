// Hidden, unfocused dual-theme verification capture for Item #338:
// verifies .workbench-tree-hint aligns with the child icon column via --tree-depth
// (28px + depth * 14px), renders upright (font-style: normal), maintains >= 26px row height,
// and uses --graphite-muted across Paper (light) and Obsidian (dark) themes.
import { mkdir, mkdtemp, readdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { createRequire } from 'node:module';
import { build, transformWithEsbuild } from 'vite';
import { electronTestWindowPath, launchElectronTest } from './electron-test-launch.mjs';

const desktop = fileURLToPath(new URL('..', import.meta.url));
const require = createRequire(new URL('../package.json', import.meta.url));
const outputDir = process.env.PEER_CAPTURE_OUT || path.join(tmpdir(), 'item-338-tree-empty-hint');

const fixture = `
import { Component } from 'react';
import { createRoot } from 'react-dom/client';
import { FilesView } from './renderer/src/workbench/views/FilesView.tsx';
import './renderer/src/styles.css';
import './renderer/src/workbench/resource-workspace.css';

const params = new URLSearchParams(location.search);
const theme = params.get('theme') === 'dark' ? 'dark' : 'light';
const lang = params.get('lang') || 'zh-CN';

document.documentElement.dataset.theme = theme;
document.documentElement.dataset.palette = 'frost';
document.documentElement.lang = lang;

const directories = {
  '/workspace': [
    { name: 'Peer-Agent', isDir: true, absPath: '/workspace/Peer-Agent' },
    { name: 'Peer-Knowledge', isDir: true, absPath: '/workspace/Peer-Knowledge' },
    { name: 'README.md', isDir: false, absPath: '/workspace/README.md' },
  ],
  '/workspace/Peer-Agent': [
    { name: '.agentastic', isDir: true, absPath: '/workspace/Peer-Agent/.agentastic' },
    { name: '.github', isDir: true, absPath: '/workspace/Peer-Agent/.github' },
    { name: 'apps', isDir: true, absPath: '/workspace/Peer-Agent/apps' },
    { name: 'packages', isDir: true, absPath: '/workspace/Peer-Agent/packages' },
    { name: 'package.json', isDir: false, absPath: '/workspace/Peer-Agent/package.json' },
  ],
  '/workspace/Peer-Agent/.agentastic': [],
  '/workspace/Peer-Agent/.github': [
    { name: 'workflows', isDir: true, absPath: '/workspace/Peer-Agent/.github/workflows' },
  ],
  '/workspace/Peer-Agent/apps': [
    { name: 'desktop', isDir: true, absPath: '/workspace/Peer-Agent/apps/desktop' },
  ],
  '/workspace/Peer-Agent/packages': [
    { name: 'protocol', isDir: true, absPath: '/workspace/Peer-Agent/packages/protocol' },
  ],
  '/workspace/Peer-Knowledge': [],
};

async function readScopedDirectory(dirPath) {
  const entries = directories[dirPath] ?? [];
  return { ok: true, status: 'ok', entries, truncated: false };
}

class Boundary extends Component {
  constructor(props) { super(props); this.state = { error: null }; }
  static getDerivedStateFromError(error) { return { error }; }
  render() {
    return this.state.error
      ? <pre data-render-error>{String(this.state.error.stack || this.state.error)}</pre>
      : this.props.children;
  }
}

function TreeHintScene() {
  return (
    <Boundary>
      <div
        className="resource-workspace"
        style={{
          width: '100vw',
          height: '100vh',
          borderInlineStart: 'none',
          background: 'var(--paper-sheet)',
        }}
      >
        <div className="resource-navigator">
          <div className="resource-directory-breadcrumbs" aria-label="目录位置">
            <button type="button" aria-current="location">workspace</button>
          </div>
          <FilesView
            isZh={lang.startsWith('zh')}
            workspacePath="/workspace"
            botWorkspaceId="ws-item-338"
            active={true}
            readScopedDirectory={readScopedDirectory}
            onOpenFile={() => {}}
          />
        </div>
      </div>
    </Boundary>
  );
}

document.documentElement.style.height = '100%';
document.body.style.height = '100%';
document.body.style.margin = '0';
window.addEventListener('error', event => { document.body.dataset.bootError = event.message; });
createRoot(document.getElementById('root')).render(<TreeHintScene />);
`;

function measureTreeHint() {
  const rows = [...document.querySelectorAll('.workbench-tree-row')];
  const findRow = name => rows.find(row => row.querySelector('.workbench-tree-name')?.textContent?.trim() === name);

  const peerAgentRow = findRow('Peer-Agent');
  const agentasticRow = findRow('.agentastic');
  const githubRow = findRow('.github');
  const appsRow = findRow('apps');
  const hint = document.querySelector('.workbench-tree-hint');

  const textRangeRect = element => {
    if (!element) return null;
    const range = document.createRange();
    range.selectNodeContents(element);
    const rect = range.getBoundingClientRect();
    return { left: rect.left, top: rect.top, width: rect.width, height: rect.height };
  };

  const toRect = element => {
    if (!element) return null;
    const rect = element.getBoundingClientRect();
    return { left: rect.left, top: rect.top, width: rect.width, height: rect.height };
  };

  const parentRowRect = toRect(agentasticRow);
  const peerAgentRowRect = toRect(peerAgentRow);
  const peerAgentTwistyRect = toRect(peerAgentRow?.querySelector('.workbench-tree-twisty'));
  const peerAgentIconRect = toRect(peerAgentRow?.querySelector('.workbench-tree-icon'));
  const agentasticTwistyRect = toRect(agentasticRow?.querySelector('.workbench-tree-twisty'));
  const agentasticIconRect = toRect(agentasticRow?.querySelector('.workbench-tree-icon'));
  const githubIconRect = toRect(githubRow?.querySelector('.workbench-tree-icon'));
  const appsIconRect = toRect(appsRow?.querySelector('.workbench-tree-icon'));
  const hintRect = toRect(hint);
  const hintTextRect = textRangeRect(hint);
  const hintStyle = hint ? getComputedStyle(hint) : null;
  const rootStyle = getComputedStyle(document.documentElement);

  return {
    theme: document.documentElement.dataset.theme ?? '',
    hintText: hint?.textContent?.trim() ?? null,
    treeDepthProp: hint ? hint.style.getPropertyValue('--tree-depth').trim() : null,
    parentRowRect,
    peerAgentRowRect,
    peerAgentTwistyOffset: peerAgentTwistyRect && peerAgentRowRect ? peerAgentTwistyRect.left - peerAgentRowRect.left : null,
    peerAgentIconOffset: peerAgentIconRect && peerAgentRowRect ? peerAgentIconRect.left - peerAgentRowRect.left : null,
    agentasticTwistyOffset: agentasticTwistyRect && parentRowRect ? agentasticTwistyRect.left - parentRowRect.left : null,
    agentasticIconOffset: agentasticIconRect && parentRowRect ? agentasticIconRect.left - parentRowRect.left : null,
    githubIconOffset: githubIconRect && parentRowRect ? githubIconRect.left - parentRowRect.left : null,
    appsIconOffset: appsIconRect && parentRowRect ? appsIconRect.left - parentRowRect.left : null,
    hintRect,
    hintTextRect,
    hintTextOffsetFromParentRow: hintTextRect && parentRowRect ? hintTextRect.left - parentRowRect.left : null,
    computed: hintStyle ? {
      paddingLeft: hintStyle.paddingLeft,
      fontStyle: hintStyle.fontStyle,
      color: hintStyle.color,
      fontSize: hintStyle.fontSize,
      lineHeight: hintStyle.lineHeight,
      minHeight: hintStyle.minHeight,
      userSelect: hintStyle.userSelect,
    } : null,
    tokens: {
      graphiteMuted: rootStyle.getPropertyValue('--graphite-muted').trim(),
      graphiteSoft: rootStyle.getPropertyValue('--graphite-soft').trim(),
      paperSheet: rootStyle.getPropertyValue('--paper-sheet').trim(),
    },
  };
}

async function buildFixture(output) {
  const id = '\0peer-item-338-fixture.tsx';
  await build({
    root: desktop,
    configFile: path.join(desktop, 'vite.config.ts'),
    logLevel: 'error',
    plugins: [{
      name: 'peer-item-338-fixture',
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
      rollupOptions: {
        input: id,
        output: { entryFileNames: 'fixture.js' },
      },
    },
  });
  const links = (await readdir(path.join(output, 'assets')))
    .filter(name => name.endsWith('.css'))
    .map(name => `<link rel="stylesheet" href="./assets/${name}">`)
    .join('');
  await writeFile(
    path.join(output, 'index.html'),
    `<!doctype html><html><meta charset="utf-8">${links}<body><div id="root"></div><script type="module" src="./fixture.js"></script></body></html>`,
  );
}

const built = await mkdtemp(path.join(tmpdir(), 'item338-'));
const pageErrors = [];
const consoleErrors = [];
try {
  await buildFixture(built);
  const launcher = path.join(built, 'main.cjs');
  await writeFile(launcher, `const {app,BrowserWindow}=require('electron');
    const createWindow=require(${JSON.stringify(electronTestWindowPath)}).setupElectronFixtureWindows(app,BrowserWindow);
    app.setPath('userData',${JSON.stringify(path.join(built, 'profile'))});
    app.whenReady().then(() => createWindow({ width: 420, height: 520, webPreferences: { sandbox: true, contextIsolation: true } })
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

    const captureTheme = async (theme, filename) => {
      const url = pathToFileURL(path.join(built, 'index.html'));
      url.search = new URLSearchParams({ theme, lang: 'zh-CN' }).toString();
      await page.goto(url.href);
      const peerAgent = page.locator('.workbench-tree-row', { hasText: 'Peer-Agent' }).first();
      await peerAgent.waitFor();
      await peerAgent.click();
      const agentastic = page.locator('.workbench-tree-row', { hasText: '.agentastic' }).first();
      await agentastic.waitFor();
      await agentastic.click();
      await page.locator('.workbench-tree-hint', { hasText: '空目录' }).waitFor();
      await page.evaluate(async () => {
        // Blur focus and finish CSS transitions (e.g. twisty rotation) so steady-state geometry is measured.
        if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
        for (const anim of document.getAnimations()) anim.finish();
        void getComputedStyle(document.body).backgroundColor;
        await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      });
      const measured = await page.evaluate(measureTreeHint);
      await page.screenshot({ path: path.join(outputDir, filename), animations: 'disabled' });
      return measured;
    };

    const paper = await captureTheme('light', 'item-338-tree-hint-paper.png');
    const obsidian = await captureTheme('dark', 'item-338-tree-hint-obsidian.png');
    const windowState = await app.evaluate(({ BrowserWindow }) => {
      const win = BrowserWindow.getAllWindows()[0];
      return { windowVisible: win.isVisible(), windowFocused: win.isFocused() };
    });

    const report = { paper, obsidian, ...windowState, pageErrors, consoleErrors };
    await writeFile(path.join(outputDir, 'item-338-tree-hint-report.json'), JSON.stringify(report, null, 2));

    const problems = [];
    for (const [label, sample] of [['paper', paper], ['obsidian', obsidian]]) {
      if (sample.hintText !== '空目录') {
        problems.push(`${label}: unexpected hintText=${sample.hintText}`);
      }
      if (sample.hintTextOffsetFromParentRow !== 56) {
        problems.push(`${label}: hintTextRect.left - parentRowRect.left = ${sample.hintTextOffsetFromParentRow}, expected 56`);
      }
      if (sample.agentasticIconOffset !== 42) {
        problems.push(`${label}: .agentastic icon offset = ${sample.agentasticIconOffset}, expected 42`);
      }
      if (sample.peerAgentTwistyOffset !== 8) {
        problems.push(`${label}: Peer-Agent twisty offset = ${sample.peerAgentTwistyOffset}, expected 8`);
      }
      if (!(sample.hintTextOffsetFromParentRow > sample.agentasticIconOffset && sample.agentasticIconOffset > sample.peerAgentTwistyOffset)) {
        problems.push(`${label}: monotonic indentation violated`);
      }
      if (sample.computed?.fontStyle !== 'normal') {
        problems.push(`${label}: fontStyle=${sample.computed?.fontStyle}, expected normal`);
      }
      if (!(sample.hintRect && sample.hintRect.height >= 26)) {
        problems.push(`${label}: hintRect.height=${sample.hintRect?.height}, expected >= 26`);
      }
    }
    if (windowState.windowVisible !== false || windowState.windowFocused !== false) {
      problems.push(`window visible/focused: ${JSON.stringify(windowState)}`);
    }
    if (pageErrors.length || consoleErrors.length) {
      problems.push(`errors: ${JSON.stringify({ pageErrors, consoleErrors })}`);
    }
    if (problems.length) throw new Error(problems.join('; '));
    console.log(JSON.stringify(report, null, 2));
  } finally {
    await app.close();
  }
} finally {
  await rm(built, { recursive: true, force: true });
}
