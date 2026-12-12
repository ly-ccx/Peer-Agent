// Hidden, unfocused ACP reply details capture. Pass --live to exercise the live timing contract.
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
const captureLive = process.argv.includes('--live');
const outputDir = process.env.PEER_CAPTURE_OUT || path.join(tmpdir(),
  captureLive ? 'item-354-acp-live-trace' : 'item-324-acp-trace-and-errors');

const fixture = `
import { Component, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { ReplyDetails } from './renderer/src/project-agent/conversation/ReplyDetails.tsx';
import { indexBotWork } from './renderer/src/project-agent/state/botWorkState.ts';
import './renderer/src/styles.css';
import './renderer/src/project-agent/styles/bot-drawer.css';

const i18n = createI18n('zh-CN');
const workIndex = indexBotWork([], true);
const started = Date.parse('2026-12-10T01:00:00.000Z');
const reads = [0, 1, 2, 3].map(index => ({
  name: 'read_file', toolCallId: 'read-' + index, input: { path: 'file-' + index + '.txt' },
  result: { ok: true, status: 'success' },
  startedAtMs: started + 1000 + index * 100, endedAtMs: started + 1040 + index * 100, durationMs: 40,
  effectStatus: 'success', trace: { verb: 'read_file', status: 'done', targetSummary: 'file-' + index + '.txt' },
}));
const memory = {
  name: 'peer_control/memory_read', toolCallId: 'mem-1',
  input: { serverName: 'peer_control', toolName: 'memory_read' },
  result: { ok: false, status: 'denied', error: 'user denied permission for mcp(peer_control/memory_read)' },
  startedAtMs: started + 1600, endedAtMs: started + 1680, durationMs: 80, effectStatus: 'denied',
  trace: { verb: 'peer_control/memory_read', status: 'failed', errorSummary: 'user denied permission for mcp(peer_control/memory_read)' },
};
const toolsMessage = {
  id: 'reply-324', kind: 'agent_reply', role: 'assistant', content: '',
  createdAt: new Date(started).toISOString(), replyTo: [], sources: [], marks: [], dispositions: [], rounds: [],
  proactive: false, quoteRefs: [],
  cards: [{ cardId: 'card-324', kind: 'agent_unavailable', content: '工具未获权限，这一轮被中断。已完成的步骤已保留，可以继续尝试。',
    meta: { errorCode: 'acp_permission_interrupted' } }],
  traceModelSpans: [{ startedAtMs: started, endedAtMs: started + 900, durationMs: 900, text: '先读仓库' }],
  meta: { diagnosticTiming: { startedAt: new Date(started).toISOString(), durationMs: 1800, outcome: 'error' },
    traceSummary: { steps: 6, failures: 1, totalDurationMs: 1800 } },
};
const legacyMessage = {
  id: 'reply-legacy', kind: 'agent_reply', role: 'assistant', content: '历史回合没有计时。',
  createdAt: new Date(started).toISOString(), replyTo: [], sources: [], marks: [], dispositions: [], rounds: [],
  proactive: false, cards: [], quoteRefs: [],
};
const legacyRounds = [{ text: '', toolCalls: [
  { name: 'read_file', toolCallId: 'old-read', input: { path: 'README.md' }, result: { status: 'success' } },
  { name: 'peer_control/memory_read', toolCallId: 'old-mem', input: {}, result: { status: 'failed', error: 'user denied permission' } },
] }];

function complete(message) {
  return { sources: [], marks: [], replyTo: [], ...message, meta: { ...(message.meta || {}) } };
}
class Boundary extends Component {
  constructor(props) { super(props); this.state = { error: '' }; }
  static getDerivedStateFromError(error) { return { error: String(error && error.stack || error) }; }
  render() { return this.state.error ? <pre id="boot-error">{this.state.error}</pre> : this.props.children; }
}
function liveRow() {
  const start = Date.now() - 53_500;
  const activity = {
    workspaceId: 'bot', conversationId: 'acp', turnId: 'live-acp', revision: 9,
    startedAt: new Date(start).toISOString(), phase: 'thinking', replyTo: [], replyText: '',
    modelSpans: [[0, 10_000], [11_413, 21_000], [21_487, 42_000], [43_190]].map(([from, to], id) => ({
      id, timingSource: 'engine_events', startedAtMs: start + from,
      ...(to === undefined ? { inProgress: true, durationMs: 0 }
        : { endedAtMs: start + to, durationMs: to - from }),
    })),
    segments: [
      { id: 'read-live', name: 'read_file', from: 10_000, to: 11_413, status: 'done', target: 'Cargo.toml' },
      { id: 'shell-live', name: 'run_command', from: 21_000, to: 21_487, status: 'done', target: 'git status --short' },
      { id: 'mem-1', name: 'peer_control/memory_read', from: 42_000, to: 43_190, status: 'error',
        target: '', error: '用户拒绝了权限请求' },
    ].map(tool => ({
      kind: 'tool', id: tool.id, name: tool.name, status: tool.status,
      startedAtMs: start + tool.from, endedAtMs: start + tool.to, durationMs: tool.to - tool.from,
      trace: { verb: tool.name === 'run_command' ? 'bash' : tool.name,
        status: tool.error ? 'failed' : 'done', targetSummary: tool.target, errorSummary: tool.error },
    })),
  };
  return { type: 'activity', activity };
}

function Drawer() {
  const params = new URLSearchParams(location.search);
  const legacy = params.get('scene') === 'legacy';
  const [open, setOpen] = useState({ 'tool:mem-1': true });
  document.documentElement.dataset.theme = params.get('theme') === 'dark' ? 'dark' : 'light';
  document.documentElement.dataset.palette = 'frost';
  const row = params.get('scene') === 'live' ? liveRow() : legacy
    ? { type: 'message', message: complete(legacyMessage), processRounds: legacyRounds }
    : { type: 'message', message: complete(toolsMessage), processRounds: [{ text: '', toolCalls: [...reads, memory] }] };
  return <div className="bot-shell" style={{ height: '100vh', display: 'flex', background: 'var(--chrome-canvas)' }}>
    <div style={{ flex: 1 }} />
    <aside className="bot-drawer-dock is-open" style={{ height: '100vh', width: 414, opacity: 1 }}>
      <div className="bot-drawer-body">
        <div className="bot-drawer-chrome"><header className="bot-drawer-head"><p>回复详情</p></header></div>
        <div className="bot-detail-content">
          <div className="bot-reply-details-slot">
            <Boundary>
              <ReplyDetails row={row} workspaceId="bot" botName="peer-dev" workspacePath="/repo" workIndex={workIndex} i18n={i18n}
                disclosure={{ open, toggle: (key, next) => setOpen(current => ({ ...current, [key]: next })) }} onOpenWork={() => {}} />
            </Boundary>
          </div>
        </div>
      </div>
    </aside>
  </div>;
}

document.documentElement.style.height = '100%';
document.body.style.height = '100%';
document.body.style.margin = '0';
window.addEventListener('error', event => { document.body.dataset.bootError = event.message; });
createRoot(document.getElementById('root')).render(<Drawer />);
`;

function measureScene() {
  const round = value => Math.round(value * 100) / 100;
  const root = document.querySelector('.bot-detail-content');
  const stream = root.querySelector('.bot-trace-stream');
  const panel = document.querySelector('.bot-trace-panel');
  const open = root.querySelector('.bot-trace-step[open]');
  const rows = Array.from(root.querySelectorAll('.bot-trace-row'));
  const row = rows[0];
  const icon = row?.querySelector('.bot-trace-icon');
  const rowBox = row?.getBoundingClientRect();
  const iconBox = icon?.getBoundingClientRect();
  const contentOpacity = open ? getComputedStyle(open, '::details-content').opacity : '1';
  const rowGeometry = rows.map((entry, index) => {
    const line = entry.querySelector('.bot-trace-line');
    const error = entry.querySelector('.bot-trace-error');
    const duration = entry.querySelector('.bot-trace-duration');
    const lineBox = line?.getBoundingClientRect() ?? null;
    const errorBox = error?.getBoundingClientRect() ?? null;
    const durationBox = duration?.getBoundingClientRect() ?? null;
    return {
      index,
      verb: entry.querySelector('.bot-trace-verb')?.textContent?.trim() ?? '',
      hasError: Boolean(errorBox),
      hasDuration: Boolean(durationBox && (duration?.textContent?.trim() || durationBox.width > 0)),
      lineRight: lineBox ? round(lineBox.right) : null,
      errorRight: errorBox ? round(errorBox.right) : null,
      durationLeft: durationBox ? round(durationBox.left) : null,
      lineVsDurationGapPx: lineBox && durationBox ? round(durationBox.left - lineBox.right) : null,
      errorVsDurationGapPx: errorBox && durationBox ? round(durationBox.left - errorBox.right) : null,
      errorVsLineGapPx: errorBox && lineBox ? round(lineBox.right - errorBox.right) : null,
    };
  });
  const models = root.querySelectorAll('.bot-trace-segment[data-lane="model"]');
  const liveModel = root.querySelector('.bot-trace-segment[data-lane="model"][data-in-progress="true"]');
  return {
    text: root.innerText,
    modelCount: models.length,
    openModelCount: root.querySelectorAll('.bot-trace-segment[data-lane="model"][data-in-progress="true"]').length,
    openModelWidth: parseFloat(liveModel?.style.width ?? '0'),
    modelTime: root.querySelector('.bot-trace-lane .bot-trace-lane-label span')?.textContent?.trim(),
    insight: root.querySelector('.bot-trace-insight')?.textContent?.trim(),
    hasOffsets: stream?.getAttribute('data-has-offsets') ?? '',
    offsetCount: root.querySelectorAll('.bot-trace-offset').length,
    iconInsetPx: rowBox && iconBox ? Math.round((iconBox.left - rowBox.left) * 10) / 10 : null,
    panelOpacity: panel ? getComputedStyle(panel).opacity : '',
    detailsOpacity: contentOpacity,
    failedOpen: Boolean(root.querySelector('.bot-trace-step[data-failed="true"][open]')),
    rowGeometry,
  };
}

async function buildFixture(output) {
  const id = '\0peer-item-324-fixture.tsx';
  await build({
    root: desktop, configFile: path.join(desktop, 'vite.config.ts'), logLevel: 'error',
    plugins: [{ name: 'peer-item-324-fixture', enforce: 'pre',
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

async function settled(page) {
  await page.waitForFunction(() => {
    const panel = document.querySelector('.bot-trace-panel');
    if (!panel || getComputedStyle(panel).opacity !== '1') return false;
    const open = document.querySelector('.bot-trace-step[open]');
    if (!open) return true;
    const opacity = getComputedStyle(open, '::details-content').opacity;
    return opacity === '1' || opacity === '';
  });
}

const built = await mkdtemp(path.join(tmpdir(), 'item324-'));
const pageErrors = [];
const consoleErrors = [];
try {
  await buildFixture(built);
  const launcher = path.join(built, 'main.cjs');
  await writeFile(launcher, `const {app,BrowserWindow}=require('electron');
    const createWindow=require(${JSON.stringify(electronTestWindowPath)}).setupElectronFixtureWindows(app,BrowserWindow);
    app.setPath('userData',${JSON.stringify(path.join(built, 'profile'))});
    app.whenReady().then(() => createWindow({ width: 1100, height: 980, webPreferences: { sandbox: true, contextIsolation: true } })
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
    const open = async (theme, scene) => {
      const url = pathToFileURL(path.join(built, 'index.html'));
      url.search = new URLSearchParams({ theme, scene }).toString();
      await page.goto(url.href);
      try {
        await page.locator('.bot-trace-panel').waitFor();
      } catch (error) {
        const debug = await page.evaluate(() => ({
          bootError: document.body.dataset.bootError ?? '',
          text: document.body.innerText,
          html: document.body.innerHTML.slice(0, 2000),
        }));
        throw new Error(String(error) + ' ' + JSON.stringify(debug));
      }
      if (scene === 'tools') {
        await page.getByRole('radio', { name: '全部事件' }).click();
        await page.locator('.bot-trace-step[data-failed="true"][open]').waitFor();
      }
      await settled(page);
      const failed = page.locator('.bot-trace-step[data-failed="true"]');
      if (await failed.count()) await failed.scrollIntoViewIfNeeded();
    };
    if (captureLive) {
      const windowState = () => app.evaluate(({ BrowserWindow }) => {
        const windows = BrowserWindow.getAllWindows();
        return {
          windowVisible: windows.some(win => win.isVisible()),
          windowFocused: windows.some(win => win.isFocused()),
        };
      });
      const assertWindow = async () => {
        assert.deepEqual(await windowState(), { windowVisible: false, windowFocused: false });
      };
      await assertWindow();
      const themes = {};
      for (const [theme, name] of [['light', 'paper'], ['dark', 'obsidian']]) {
        await open(theme, 'live');
        await assertWindow();
        const before = await page.evaluate(measureScene);
        await page.waitForFunction(previous => {
          const model = document.querySelector('.bot-trace-segment[data-lane="model"][data-in-progress="true"]');
          const total = document.querySelector('.bot-trace-lane .bot-trace-lane-label span');
          return parseFloat(model?.style.width ?? '0') > previous.width && total?.textContent !== previous.time;
        }, { width: before.openModelWidth, time: before.modelTime });
        const after = await page.evaluate(measureScene);
        assert.ok(after.modelCount >= 2);
        assert.equal(after.openModelCount, 1);
        assert.notEqual(after.modelTime, '无记录');
        assert.match(after.modelTime ?? '', /[0-9]/);
        assert.equal(after.insight, '模型分段按引擎事件与工具间隙推导 · 1 处失败');
        assert.doesNotMatch(after.text, /这次回复没有模型分段计时/);
        assert.match(after.text, /正在整理思路/);
        assert.ok(after.failedOpen);
        const screenshot = `item-354-acp-live-trace-${name}.png`;
        await page.locator('.bot-drawer-dock').screenshot({ path: path.join(outputDir, screenshot), animations: 'disabled' });
        await assertWindow();
        themes[name] = { before, after, screenshot };
      }
      assert.deepEqual(pageErrors, []);
      assert.deepEqual(consoleErrors, []);
      await writeFile(path.join(outputDir, 'item-354-acp-live-trace-report.json'),
        JSON.stringify({
          scenario: 'ACP activity fixture rendered by the desktop reply-details component',
          revision: process.env.PEER_CAPTURE_REVISION,
          ...await windowState(), pageErrors, consoleErrors, themes,
        }, null, 2));
    } else {
      await open('light', 'tools');
      const paper = await page.evaluate(measureScene);
      await page.locator('.bot-drawer-dock').screenshot({ path: path.join(outputDir, '01-acp-trace-real-tools-paper.png'), animations: 'disabled' });
      await open('dark', 'tools');
      const obsidian = await page.evaluate(measureScene);
      await page.locator('.bot-drawer-dock').screenshot({ path: path.join(outputDir, '02-acp-trace-real-tools-obsidian.png'), animations: 'disabled' });
      await open('light', 'legacy');
      const legacy = await page.evaluate(measureScene);
      await page.locator('.bot-drawer-dock').screenshot({ path: path.join(outputDir, '03-acp-trace-legacy-no-offset-paper.png'), animations: 'disabled' });
      const windowState = await app.evaluate(({ BrowserWindow }) => {
        const win = BrowserWindow.getAllWindows()[0];
        return { windowVisible: win.isVisible(), windowFocused: win.isFocused() };
      });
      const report = { paper, obsidian, legacy, ...windowState, pageErrors, consoleErrors };
      await writeFile(path.join(outputDir, 'report.json'), JSON.stringify(report, null, 2));
      const problems = [];
      for (const [label, sample] of [['paper', paper], ['obsidian', obsidian]]) {
        if (!sample.text.includes('read_file') || !sample.text.includes('peer_control/memory_read')) problems.push(label + ' missing tool names');
        if (sample.text.includes('acp.tool')) problems.push(label + ' bare acp.tool');
        if (!sample.text.includes('1 处失败') || sample.text.includes('5 处失败')) problems.push(label + ' failure count ' + sample.text);
        if (sample.text.includes('无记录') || sample.text.includes('这次回复没有模型分段计时')) problems.push(label + ' missing timing');
        if (!sample.failedOpen || sample.hasOffsets !== 'true' || sample.offsetCount < 1) problems.push(label + ' tools layout ' + JSON.stringify(sample));
        if (sample.panelOpacity !== '1' || (sample.detailsOpacity !== '1' && sample.detailsOpacity !== '')) problems.push(label + ' opacity ' + sample.panelOpacity + '/' + sample.detailsOpacity);
        const errorRows = sample.rowGeometry.filter(entry => entry.hasError && entry.hasDuration);
        if (!errorRows.length) problems.push(label + ' missing measured error row');
        for (const entry of sample.rowGeometry) {
          if (entry.lineRight !== null && entry.durationLeft !== null && entry.lineRight > entry.durationLeft + 0.5) {
            problems.push(`${label} row[${entry.index}] line overlaps duration (${entry.lineRight} > ${entry.durationLeft})`);
          }
          if (entry.errorRight !== null && entry.durationLeft !== null && entry.errorRight > entry.durationLeft + 0.5) {
            problems.push(`${label} row[${entry.index}] error overlaps duration (${entry.errorRight} > ${entry.durationLeft})`);
          }
          if (entry.errorRight !== null && entry.lineRight !== null && entry.errorRight > entry.lineRight + 0.5) {
            problems.push(`${label} row[${entry.index}] error overflows line (${entry.errorRight} > ${entry.lineRight})`);
          }
        }
      }
      if (legacy.offsetCount !== 0 || legacy.hasOffsets !== 'false') problems.push('legacy offsets ' + JSON.stringify(legacy));
      if (legacy.iconInsetPx === null || legacy.iconInsetPx > 12) problems.push('legacy inset ' + legacy.iconInsetPx);
      if (windowState.windowVisible !== false || windowState.windowFocused !== false) problems.push('window visible or focused');
      if (pageErrors.length || consoleErrors.length) problems.push('errors ' + JSON.stringify({ pageErrors, consoleErrors }));
      if (problems.length) throw new Error(problems.join('; '));
      console.log(JSON.stringify(report, null, 2));
    }
  } finally {
    await app.close();
  }
} finally {
  await rm(built, { recursive: true, force: true });
}
