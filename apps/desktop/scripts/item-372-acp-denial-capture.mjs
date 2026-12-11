import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdir, mkdtemp, readdir, rm, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { build, transformWithEsbuild } from 'vite';
import { electronTestWindowPath, launchElectronTest } from './electron-test-launch.mjs';

const desktop = fileURLToPath(new URL('..', import.meta.url));
const require = createRequire(new URL('../package.json', import.meta.url));
const output = process.env.PEER_CAPTURE_OUT ?? path.join(tmpdir(), 'item-372-acp-denial');
const revision = execFileSync('git', ['rev-parse', 'HEAD'], { cwd: desktop, encoding: 'utf8' }).trim();
const target = 'Peer-Knowledge/knowledge/architecture/26-bot-bus-and-matter-orchestration-architecture.md';
const cases = [
  { id: 'payload', deniedTool: 'file_edit', deniedToolName: 'write_file',
    denialReasonCode: 'protected_payload_denied', deniedTargetCategory: 'credential_payload', deniedTargetSummary: target },
  { id: 'target', deniedTool: 'file_read', deniedToolName: 'read_file',
    denialReasonCode: 'protected_tool_target_denied', deniedTargetCategory: 'git_metadata' },
  { id: 'command', deniedTool: 'command', deniedToolName: 'run_command',
    denialReasonCode: 'protected_command_denied', deniedTargetCategory: 'command_policy' },
];

const fixture = `
import { useState } from 'react';
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { CardView } from './renderer/src/project-agent/conversation/CardView.tsx';
import { ReplyDetails } from './renderer/src/project-agent/conversation/ReplyDetails.tsx';
import { normalizeBotMessage } from './renderer/src/project-agent/state/botConversationState.ts';
import { indexBotWork } from './renderer/src/project-agent/state/botWorkState.ts';
import './renderer/src/styles.css';
import './renderer/src/project-agent/styles/bot-drawer.css';

const i18n = createI18n('zh-CN');
const workIndex = indexBotWork([], true);
const started = Date.parse('2026-12-11T03:05:06Z');
const records = ${JSON.stringify(cases)};
const meta = diagnostic => ({ errorCode: 'acp_permission_interrupted', diagnostic });
const content = '工具未获权限，这一轮被中断。';
const rows = records.map(({ id, ...diagnostic }, index) => {
  const message = normalizeBotMessage({ id: 'card-' + id, kind: 'system_card', role: 'assistant', content,
    createdAt: new Date(started).toISOString(), turnId: id, meta: meta(diagnostic),
    cards: [{ cardId: id, kind: 'agent_unavailable', content, actions: [{ id: 'retry' }] }] });
  const toolStart = started + 900 + index * 500;
  const turn = normalizeBotMessage({ id, turnId: id, kind: 'agent_turn', role: 'assistant', meta: {
    ...meta(diagnostic), diagnosticTiming: { startedAt: new Date(started).toISOString(), durationMs: 2_500, outcome: 'error' },
  }, rounds: [{ toolCalls: [{ toolCallId: id, name: diagnostic.deniedToolName, input: {},
    result: { ok: false, status: 'denied', denial: diagnostic }, effectStatus: 'denied',
    startedAtMs: toolStart, endedAtMs: toolStart + 22, durationMs: 22,
    trace: { verb: diagnostic.deniedToolName, status: 'failed', errorCode: diagnostic.denialReasonCode,
      targetSummary: diagnostic.deniedTargetSummary },
  }] }] });
  return { type: 'message', message, processTurn: turn, processRounds: turn.rounds };
});

const processRow = { ...rows[0], processRounds: rows.flatMap(row => row.processRounds) };

function Fixture() {
  const [open, setOpen] = useState(Object.fromEntries(records.map(({ id }) => ['tool:' + id, true])));
  const disclosure = { open, toggle: (key, next) => setOpen(current => ({ ...current, [key]: next })) };
  return <main className="bot-shell" style={{ height: '100vh', display: 'grid',
    gridTemplateColumns: 'minmax(0, 1fr) minmax(0, 1.55fr)', gap: 36, padding: 32, boxSizing: 'border-box',
    background: 'var(--chrome-canvas)', overflow: 'auto' }}>
    <article style={{ minWidth: 0, paddingTop: 10 }}>
      <h2 style={{ margin: '0 0 26px', fontSize: 17 }}>peer-dev</h2>
      <div className="bot-user" style={{ marginBottom: 22 }}>1</div>
      {rows.map(row => <div className="bot-system" key={row.message.id} style={{ marginBottom: 24 }}>
        <CardView workspaceId="fixture" cards={row.message.cards} i18n={i18n} />
      </div>)}
    </article>
    <aside className="bot-detail-content" style={{ minWidth: 0 }}>
      <h2 style={{ margin: '10px 0 18px', fontSize: 17 }}>过程详情</h2>
      <div className="bot-reply-details-slot">
        <ReplyDetails row={processRow} workspaceId="fixture" botName="peer-dev" workIndex={workIndex} i18n={i18n}
          onOpenWork={() => {}} disclosure={disclosure} />
      </div>
    </aside>
  </main>;
}

document.documentElement.dataset.theme = new URLSearchParams(location.search).get('theme') || 'light';
document.documentElement.dataset.palette = 'frost';
document.body.style.margin = '0';
createRoot(document.getElementById('root')).render(<Fixture />);
`;

const built = await mkdtemp(path.join(tmpdir(), 'item372-'));
try {
  const id = '\0peer-item-372-fixture.tsx';
  await build({
    root: desktop, configFile: path.join(desktop, 'vite.config.ts'), logLevel: 'error',
    plugins: [{ name: 'peer-item-372-fixture', enforce: 'pre',
      resolveId(specifier, importer) {
        if (specifier === id) return id;
        if (importer === id && specifier.startsWith('./')) return path.resolve(desktop, specifier);
      },
      load(specifier) { if (specifier === id) return transformWithEsbuild(fixture, id, { loader: 'tsx', jsx: 'automatic' }); },
    }],
    build: { outDir: built, emptyOutDir: true, cssCodeSplit: false,
      rollupOptions: { input: id, output: { entryFileNames: 'fixture.js' } } },
  });
  const links = (await readdir(path.join(built, 'assets'))).filter(name => name.endsWith('.css'))
    .map(name => `<link rel="stylesheet" href="./assets/${name}">`).join('');
  const html = path.join(built, 'index.html');
  await writeFile(html, `<!doctype html><meta charset="utf-8">${links}
    <div id="root"></div><script type="module" src="./fixture.js"></script>`);
  const launcher = path.join(built, 'main.cjs');
  await writeFile(launcher, `const {app,BrowserWindow}=require('electron');
    const createWindow=require(${JSON.stringify(electronTestWindowPath)}).setupElectronFixtureWindows(app,BrowserWindow);
    app.setPath('userData',${JSON.stringify(path.join(built, 'profile'))});
    app.whenReady().then(() => createWindow({width:1240,height:1080,webPreferences:{sandbox:true,contextIsolation:true}})
      .loadFile(${JSON.stringify(html)}));`);
  const app = await launchElectronTest({ args: [launcher], executablePath: require('electron'),
    env: { ...process.env, PEER_ELECTRON_SHOW_WINDOW: '0', PEER_AGENT_HOME: path.join(built, 'peer-home') } }, 'hidden');
  const pageErrors = [];
  const consoleErrors = [];
  const themes = {};
  try {
    const page = await app.firstWindow();
    page.setDefaultTimeout(20_000);
    page.on('pageerror', error => pageErrors.push(String(error)));
    page.on('console', message => { if (message.type() === 'error') consoleErrors.push(message.text()); });
    await mkdir(output, { recursive: true });
    const windowState = () => app.evaluate(({ BrowserWindow }) => {
      const win = BrowserWindow.getAllWindows()[0];
      return { windowVisible: win.isVisible(), windowFocused: win.isFocused() };
    });
    for (const [name, theme] of [['paper', 'light'], ['obsidian', 'dark']]) {
      const url = pathToFileURL(html);
      url.searchParams.set('theme', theme);
      await page.goto(url.href);
      await page.waitForFunction(() => {
        const rows = [...document.querySelectorAll('.bot-trace-step[data-failed="true"][open]')];
        return rows.length === 3 && rows.every(row => ['', '1'].includes(getComputedStyle(row, '::details-content').opacity));
      });
      await page.evaluate(() => document.fonts.ready);
      const cards = await page.locator('.bot-unavailable-reply .bot-live-status').allTextContents();
      const details = await page.locator('.bot-trace-step[open]').allTextContents();
      const targets = await page.locator('.bot-trace-step[open] .bot-trace-target').allTextContents();
      const names = await page.locator('.bot-trace-step[open] .bot-trace-tool-name').allTextContents();
      assert.equal(cards.length, 3);
      assert.deepEqual(names, cases.map(row => row.deniedToolName));
      assert.deepEqual(targets, [target, 'Git 元数据', '命令']);
      for (const [index, reason] of [/高置信凭据/, /目标路径属于受保护/, /命令触发了安全策略/].entries()) {
        assert.match(cards[index], reason);
        assert.match(details[index], reason);
        assert.ok(cards[index].includes(names[index]) && cards[index].includes(targets[index]));
        assert.ok(details[index].includes(names[index]) && details[index].includes(targets[index]));
      }
      const geometry = await page.locator('.bot-trace-step[open]').evaluateAll(rows => rows.map(row => {
        const verb = row.querySelector('.bot-trace-verb');
        return { fitsViewport: row.getBoundingClientRect().bottom <= window.innerHeight,
          fullToolName: verb.scrollWidth <= verb.clientWidth + 1 };
      }));
      assert.ok(geometry.every(row => row.fitsViewport && row.fullToolName));
      const entire = await page.locator('body').innerText();
      assert.doesNotMatch(entire, /protected_(payload|tool_target|command)_denied|acp_permission_interrupted/);
      assert.equal(await page.locator('.bot-trace-step[open] .bot-trace-preview').count() > 0, true);
      const screenshot = `item-372-acp-denial-${name}.png`;
      await page.screenshot({ path: path.join(output, screenshot), animations: 'disabled' });
      const state = await windowState();
      assert.deepEqual(state, { windowVisible: false, windowFocused: false });
      themes[name] = { screenshot, theme, ...state, cards, names, targets, geometry };
    }
    assert.deepEqual(pageErrors, []);
    assert.deepEqual(consoleErrors, []);
    await writeFile(path.join(output, 'item-372-acp-denial-report.json'), JSON.stringify({
      revision, fixture: 'synthetic ACP denials in the desktop renderer', ...await windowState(), pageErrors, consoleErrors, themes,
    }, null, 2) + '\n');
  } finally {
    await app.close();
  }
} finally {
  await rm(built, { recursive: true, force: true });
}
