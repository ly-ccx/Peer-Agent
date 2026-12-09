// Hidden, unfocused Electron capture for the task workspace model badge and origin jump.
import { mkdir, mkdtemp, readdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { createRequire } from 'node:module';
import { build, transformWithEsbuild } from 'vite';
import { electronTestWindowPath, launchElectronTest } from './electron-test-launch.mjs';

const desktop = fileURLToPath(new URL('..', import.meta.url));
const require = createRequire(new URL('../package.json', import.meta.url));
const outputDir = process.env.PEER_CAPTURE_OUT || path.join(tmpdir(), 'item-311-task-workspace-polish');

const fixture = `
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { readDrawerSession } from './renderer/src/project-agent/state/drawerState.ts';
import { TaskWorkspaceView } from './renderer/src/project-agent/task-workspace/TaskWorkspaceView.tsx';
import './renderer/src/styles.css';

const i18n = createI18n('zh-CN');
const session = readDrawerSession({
  sessionId: 'task-311',
  planId: 'plan-311',
  status: 'running',
  origin: {
    anchorMessageId: 'msg-origin',
    modelSelection: {
      worker: { modelId: 'glm-5.4', modelProviderId: 'glm-coding-plan-cn', reasoningEffort: 'high' },
    },
  },
  deliveryBinding: {
    targetBranch: 'PeerAgent/rc-55-train',
    baseCommit: 'e81be11b1c86cce74fd1cd905b740b637e14dc4a',
    taskBranch: 'PeerAgent/fix-item-311',
    executionIsolation: 'worktree',
    worktreePath: '/tmp/item-311',
    targetWorkspacePath: '/repo/grouper',
  },
});
const models = [{
  id: 'uuid-glm', groupId: 'glm-coding-plan-cn', model: 'glm-5.4', label: 'GLM-5.4',
  providerName: 'GLM', authMethod: 'api_key', supportsVision: false, supportsTools: true,
  supportsStructured: false, contextTokens: 128000,
}];

function Stage() {
  const params = new URLSearchParams(location.search);
  document.documentElement.dataset.theme = params.get('theme') === 'dark' ? 'dark' : 'light';
  document.documentElement.dataset.palette = 'frost';
  return <div className="item-311-stage" style={{ height: '100vh', display: 'flex', flexDirection: 'column', background: 'var(--chrome-canvas, var(--paper-sheet))' }}>
    <header className="bot-main-head" style={{ display: 'flex', alignItems: 'center', gap: 8, height: 48, paddingInline: 16 }}>
      <span>peer-dev</span><span>›</span><h1 style={{ fontSize: 14, margin: 0 }}>设置页 A 纸面卡片方案铺满全部页面 · 完整设计稿</h1>
    </header>
    <TaskWorkspaceView
      workspaceId="project" workspacePath="/repo/grouper" sessionId="task-311" session={session}
      title="设置页 A 纸面卡片方案铺满全部页面 · 完整设计稿" titleId="task-title"
      taskReport={{ detail: session, state: 'ready' }} profile={{ displayName: 'peer-dev' }} models={models}
      context={{ workspaceId: 'project', sessionId: 'task-311', messageId: 'msg-origin', content: '', createdAt: '2026-12-09T00:00:00.000Z', question: null }}
      inspectorId="inspector" inspectorTab="coordination" inspectorTriggerRef={{ current: null }}
      i18n={i18n} isZh
      onOpenInspectorTab={() => {}} onCloseInspector={() => {}}
      onBackToBot={(id) => { window.__originJump = id || ''; }}
      onTaskConversation={() => {}} onOpenTask={() => {}} onCiteToBot={() => {}}
      onRefreshSessions={async () => {}}
    />
  </div>;
}

document.documentElement.style.height = '100%';
document.body.style.height = '100%';
document.body.style.margin = '0';
createRoot(document.getElementById('root')).render(<Stage />);
`;

function measureWorkspace() {
  const model = document.querySelector('.bot-task-frozen-model');
  const jump = document.querySelector('.task-origin-jump');
  const lineage = document.querySelector('.task-branch-lineage');
  const trigger = document.querySelector('.task-branch-lineage-trigger');
  const frozenModelText = model ? model.innerText.replace(/\s+/g, ' ').trim() : '';
  const jumpBox = jump ? jump.getBoundingClientRect() : null;
  const lineBox = lineage ? lineage.getBoundingClientRect() : null;
  const triggerBox = trigger ? trigger.getBoundingClientRect() : null;
  const fontSize = jump ? Number.parseFloat(getComputedStyle(jump).fontSize) : 0;
  const sameRow = Boolean(jumpBox && lineBox && triggerBox)
    && Math.abs((jumpBox.top + jumpBox.height / 2) - (lineBox.top + lineBox.height / 2)) < 8
    && jumpBox.left >= triggerBox.left;
  const backButtonAlignedCompact = Boolean(jump && lineage && jump.parentElement === lineage)
    && sameRow
    && fontSize <= 12
    && jumpBox.height <= 28
    && !document.body.innerText.includes('回到发起消息')
    && !frozenModelText.toLowerCase().includes('default');
  return {
    frozenModelText,
    backButtonAlignedCompact,
    originFontSize: fontSize,
    originHeight: jumpBox ? Math.round(jumpBox.height) : 0,
  };
}

async function buildFixture(output) {
  const id = '\0peer-item-311-fixture.tsx';
  await build({
    root: desktop, configFile: path.join(desktop, 'vite.config.ts'), logLevel: 'error',
    plugins: [{ name: 'peer-item-311-fixture', enforce: 'pre',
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
    <body><div id="root"></div>
    <script>
      window.__originJump = '';
      window.peerAgent = new Proxy({}, { get(_target, key) {
        if (typeof key !== 'string') return undefined;
        if (key.startsWith('on')) return () => () => {};
        if (key === 'llmListProviders' || key === 'listCapabilities' || key === 'listSkills' || key === 'mcpListCapabilities') return async () => [];
        if (key === 'getSettings') return async () => ({});
        if (key === 'projectAgentListApprovals') return async () => ({ ok: true, approvals: [] });
        if (key === 'projectAgentReadAccessPolicy') return async () => ({ ok: true, policy: { accessLevel: 'session_local' } });
        return async () => ({ ok: true, approvals: [], messages: [], providers: [], items: [], sessions: [], settings: {} });
      }});
    </script>
    <script type="module" src="./fixture.js"></script></body></html>`);
}

const built = await mkdtemp(path.join(tmpdir(), 'item311-'));
const pageErrors = [];
const consoleErrors = [];
try {
  await buildFixture(built);
  const launcher = path.join(built, 'main.cjs');
  await writeFile(launcher, `const {app,BrowserWindow}=require('electron');
    const createWindow=require(${JSON.stringify(electronTestWindowPath)}).setupElectronFixtureWindows(app,BrowserWindow);
    app.setPath('userData',${JSON.stringify(path.join(built, 'profile'))});
    app.whenReady().then(() => createWindow({ width: 1100, height: 820, webPreferences: { sandbox: true, contextIsolation: true } })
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
      await page.locator('.bot-task-frozen-model').waitFor();
      await page.locator('.task-origin-jump').waitFor();
      await page.locator('.task-branch-lineage-trigger').waitFor();
    };
    await open('light');
    await page.locator('.task-origin-jump').click();
    const paper = await page.evaluate(measureWorkspace);
    const originJumpId = await page.evaluate(() => window.__originJump);
    await page.locator('.item-311-stage').screenshot({ path: path.join(outputDir, '01-task-workspace-paper.png'), animations: 'disabled' });
    await open('dark');
    const obsidian = await page.evaluate(measureWorkspace);
    await page.locator('.item-311-stage').screenshot({ path: path.join(outputDir, '02-task-workspace-obsidian.png'), animations: 'disabled' });
    const windowState = await app.evaluate(({ BrowserWindow }) => {
      const win = BrowserWindow.getAllWindows()[0];
      return { windowVisible: win.isVisible(), windowFocused: win.isFocused() };
    });
    const report = {
      ...paper,
      obsidianFrozenModelText: obsidian.frozenModelText,
      obsidianBackButtonAlignedCompact: obsidian.backButtonAlignedCompact,
      originJumpId,
      ...windowState,
      pageErrors,
      consoleErrors,
    };
    await writeFile(path.join(outputDir, 'report.json'), JSON.stringify(report, null, 2));
    const problems = [];
    if (!paper.frozenModelText.includes('GLM-5.4') || paper.frozenModelText.toLowerCase().includes('default')) problems.push('paper model ' + paper.frozenModelText);
    if (!obsidian.frozenModelText.includes('GLM-5.4') || obsidian.frozenModelText.toLowerCase().includes('default')) problems.push('obsidian model ' + obsidian.frozenModelText);
    if (!paper.backButtonAlignedCompact || !obsidian.backButtonAlignedCompact) problems.push('origin jump not compact');
    if (originJumpId !== 'msg-origin') problems.push('origin click ' + originJumpId);
    if (windowState.windowVisible !== false || windowState.windowFocused !== false) problems.push('window visible or focused');
    if (pageErrors.length || consoleErrors.length) problems.push('errors ' + JSON.stringify({ pageErrors, consoleErrors }));
    if (problems.length) throw new Error(problems.join('; ') + ' ' + JSON.stringify(report));
    console.log(JSON.stringify(report, null, 2));
  } finally {
    await app.close();
  }
} finally {
  await rm(built, { recursive: true, force: true });
}
