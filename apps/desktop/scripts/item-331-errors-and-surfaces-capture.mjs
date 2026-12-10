// Hidden, unfocused dual-theme visual verification for Item #331 PR C:
// 1. External failure cards (codex_unauthorized / runtime_turn_timeout) + top delivery banner (INPUT_EXECUTION_FAILED)
//    with zero raw English error codes and zero generic fallback copy.
// 2. Reply details drawer displaying real external engine timing + runtimeContextUsage ("上下文 18.4k / 128k").
import { mkdir, mkdtemp, readdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { createRequire } from 'node:module';
import { build, transformWithEsbuild } from 'vite';
import { electronTestWindowPath, launchElectronTest } from './electron-test-launch.mjs';

const desktop = fileURLToPath(new URL('..', import.meta.url));
const require = createRequire(new URL('../package.json', import.meta.url));
const outputDir = process.env.PEER_CAPTURE_OUT || path.join(tmpdir(), 'item-331-pr-c-ui');

const fixture = `
import { Component, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { BotInputDeliveryControl } from './renderer/src/project-agent/conversation/BotRecoveryControl.tsx';
import { CardView } from './renderer/src/project-agent/conversation/CardView.tsx';
import { ReplyDetails } from './renderer/src/project-agent/conversation/ReplyDetails.tsx';
import { indexBotWork } from './renderer/src/project-agent/state/botWorkState.ts';
import './renderer/src/styles.css';
import './renderer/src/project-agent/styles/bot-conversation.css';
import './renderer/src/project-agent/styles/bot-drawer.css';
import './renderer/src/project-agent/styles/bot-recovery-control.css';

const off = () => () => {};
window.peerAgent = new Proxy({
  getSettings: async () => ({}),
  getShortcutStatus: async () => ({ bindings: {}, sendMessage: 'enter' }),
  projectAgentRecovery: async () => ({ ok: true, view: null }),
  projectAgentRetry: async () => ({ ok: true }),
}, {
  get(target, prop) {
    if (Object.prototype.hasOwnProperty.call(target, prop)) return target[prop];
    if (typeof prop === 'string' && prop.startsWith('on')) return off;
    return async () => ({ ok: true });
  },
});

const i18n = createI18n('zh-CN');
const workIndex = indexBotWork([], true);
const started = Date.parse('2026-12-10T06:00:00.000Z');

const failureCards = [
  {
    cardId: 'card-codex-auth',
    kind: 'agent_unavailable',
    content: '请先在终端完成 Codex 登录，再回到这里重试。',
    meta: { errorCode: 'codex_unauthorized' },
    actions: [{ id: 'retry', channel: 'project-agent:retry', payload: { turnId: 'turn-auth' } }],
  },
  {
    cardId: 'card-runtime-timeout',
    kind: 'agent_unavailable',
    content: '代理暂时不可用：runtime_turn_timeout',
    meta: { errorCode: 'runtime_turn_timeout' },
    actions: [{ id: 'retry', channel: 'project-agent:retry', payload: { turnId: 'turn-timeout' } }],
  },
];

const traceTools = [
  {
    name: 'read_file',
    toolCallId: 'call-read-1',
    input: { path: 'crates/peer-core-rpc/src/project_bot_live.rs', startLine: 980, endLine: 1012 },
    result: { ok: true, status: 'success' },
    startedAtMs: started + 1100,
    endedAtMs: started + 1145,
    durationMs: 45,
    effectStatus: 'success',
    trace: { verb: 'read', status: 'done', targetSummary: 'crates/peer-core-rpc/src/project_bot_live.rs:980-1012' },
  },
  {
    name: 'grep_search',
    toolCallId: 'call-grep-2',
    input: { query: 'DEFINITE_PROJECT_INPUT_REJECTION_CODES' },
    result: { ok: true, status: 'success', matchCount: 3 },
    startedAtMs: started + 1600,
    endedAtMs: started + 1720,
    durationMs: 120,
    effectStatus: 'success',
    trace: { verb: 'grep', status: 'done', targetSummary: '"DEFINITE_PROJECT_INPUT_REJECTION_CODES"', matchCount: 3 },
  },
];

const traceTurn = {
  id: 'turn-331',
  kind: 'agent_turn',
  turnId: 'turn-331',
  role: 'assistant',
  content: '',
  createdAt: new Date(started + 4200).toISOString(),
  replyTo: [],
  sources: [],
  marks: [],
  dispositions: [],
  rounds: [{ text: '', toolCalls: traceTools }],
  proactive: false,
  cards: [],
  quoteRefs: [],
  separatorLabel: '',
  traceModelSpans: [
    { startedAtMs: started, endedAtMs: started + 1050, durationMs: 1050, text: '核对 RPC 错码透传与协议拒收集合' },
    { startedAtMs: started + 1800, endedAtMs: started + 4200, durationMs: 2400, text: '汇总五表面状态一致性结论' },
  ],
  meta: {
    diagnosticTiming: { startedAt: new Date(started).toISOString(), durationMs: 4200 },
    traceSummary: { steps: 2, failures: 0, totalDurationMs: 4200 },
    runtimeContextUsage: { used: 18400, size: 128000 },
  },
};

const traceReply = {
  id: 'reply-331',
  kind: 'agent_reply',
  turnId: 'turn-331',
  role: 'assistant',
  content: '已完成全链路错码透传与五表面一致性检查。',
  createdAt: new Date(started + 4200).toISOString(),
  replyTo: [],
  sources: [],
  marks: [],
  dispositions: [],
  rounds: [],
  proactive: false,
  cards: [],
  quoteRefs: [],
  separatorLabel: '',
  meta: {
    diagnosticTiming: { startedAt: new Date(started).toISOString(), durationMs: 4200 },
    traceSummary: { steps: 2, failures: 0, totalDurationMs: 4200 },
    runtimeContextUsage: { used: 18400, size: 128000 },
  },
};

class Boundary extends Component {
  constructor(props) { super(props); this.state = { error: '' }; }
  static getDerivedStateFromError(error) { return { error: String(error && error.stack || error) }; }
  render() { return this.state.error ? <pre id="boot-error">{this.state.error}</pre> : this.props.children; }
}

function App() {
  const params = new URLSearchParams(location.search);
  const scene = params.get('scene') || 'errors';
  const theme = params.get('theme') === 'dark' ? 'dark' : 'light';
  const [open, setOpen] = useState({});
  document.documentElement.dataset.theme = theme;
  document.documentElement.dataset.palette = 'frost';
  document.documentElement.lang = 'zh-CN';

  if (scene === 'trace') {
    const row = {
      type: 'message',
      message: traceReply,
      processTurn: traceTurn,
      processRounds: traceTurn.rounds,
    };
    return <div className="bot-shell" style={{ height: '100vh', display: 'flex', background: 'var(--chrome-canvas)' }}>
      <div style={{ flex: 1 }} />
      <aside className="bot-drawer-dock is-open" style={{ height: '100vh', width: 430, opacity: 1 }}>
        <div className="bot-drawer-body">
          <div className="bot-drawer-chrome"><header className="bot-drawer-head"><p>回复详情</p></header></div>
          <div className="bot-detail-content">
            <div className="bot-reply-details-slot">
              <Boundary>
                <ReplyDetails
                  row={row}
                  workspaceId="bot-331"
                  botName="peer-dev"
                  workspacePath="/repo"
                  workIndex={workIndex}
                  i18n={i18n}
                  disclosure={{ open, toggle: (key, next) => setOpen(current => ({ ...current, [key]: next })) }}
                  onOpenWork={() => {}}
                />
              </Boundary>
            </div>
          </div>
        </div>
      </aside>
    </div>;
  }

  return <div id="errors-stage" className="bot-convo" style={{
    minHeight: '100vh', padding: '28px 32px', background: 'var(--paper-base)',
    display: 'flex', flexDirection: 'column', gap: '18px', maxWidth: '760px', margin: '0 auto', boxSizing: 'border-box',
  }}>
    <Boundary>
      <BotInputDeliveryControl
        workspaceId="bot-331"
        actionsReady
        blocker={{
          stage: 'execution',
          errorCode: 'INPUT_EXECUTION_FAILED',
          pendingCount: 1,
          heldByOtherHost: false,
          suggestedActions: ['retry', 'open_diagnostics'],
        }}
        i18n={i18n}
        reload={() => {}}
      />
      <BotInputDeliveryControl
        workspaceId="bot-331"
        actionsReady
        blocker={{
          stage: 'model',
          errorCode: 'runtime_acp_transport_unavailable',
          pendingCount: 1,
          heldByOtherHost: false,
          suggestedActions: ['retry'],
        }}
        i18n={i18n}
        reload={() => {}}
      />
      <div className="bot-reply-cards" style={{ display: 'flex', flexDirection: 'column', gap: '12px' }}>
        <CardView
          actionsReady
          workspaceId="bot-331"
          cards={failureCards}
          i18n={i18n}
          onDone={() => {}}
        />
      </div>
    </Boundary>
  </div>;
}

document.documentElement.style.height = '100%';
document.body.style.height = '100%';
document.body.style.margin = '0';
window.addEventListener('error', event => { document.body.dataset.bootError = event.message; });
createRoot(document.getElementById('root')).render(<App />);
`;

const FORBIDDEN_RAW_CODES = [
  'INPUT_EXECUTION_FAILED',
  'codex_unauthorized',
  'INVALID_INPUT',
  'runtime_turn_timeout',
  'runtime_acp_transport_unavailable',
  '暂时无法完成这次回复',
];

function measureErrorsScene(forbiddenCodes) {
  const stage = document.getElementById('errors-stage');
  const text = stage?.innerText ?? '';
  const banners = Array.from(document.querySelectorAll('.bot-recovery-control')).map(el => ({
    text: el.textContent?.trim() ?? '',
    overflowX: el.scrollWidth > el.clientWidth + 1,
  }));
  const cards = Array.from(document.querySelectorAll('.bot-unavailable-reply')).map(el => ({
    text: el.textContent?.trim() ?? '',
    overflowX: el.scrollWidth > el.clientWidth + 1,
  }));
  const forbiddenFound = forbiddenCodes.filter(code => text.includes(code));
  return {
    theme: document.documentElement.dataset.theme,
    text,
    bannerCount: banners.length,
    cardCount: cards.length,
    banners,
    cards,
    forbiddenFound,
    stageOverflowX: stage ? stage.scrollWidth > stage.clientWidth + 1 : true,
  };
}

function measureTraceScene(forbiddenCodes) {
  const round = v => Math.round(v * 100) / 100;
  const root = document.querySelector('.bot-detail-content');
  const text = root?.innerText ?? '';
  const heading = root?.querySelector('.bot-trace-heading');
  const meta = root?.querySelector('.bot-trace-heading-meta');
  const expand = root?.querySelector('.bot-trace-expand');
  const headingBox = heading?.getBoundingClientRect() ?? null;
  const metaBox = meta?.getBoundingClientRect() ?? null;
  const expandBox = expand?.getBoundingClientRect() ?? null;
  const rows = Array.from(root?.querySelectorAll('.bot-trace-row') ?? []).map((entry, index) => {
    const line = entry.querySelector('.bot-trace-line');
    const duration = entry.querySelector('.bot-trace-duration');
    const lineBox = line?.getBoundingClientRect() ?? null;
    const durationBox = duration?.getBoundingClientRect() ?? null;
    return {
      index,
      lineRight: lineBox ? round(lineBox.right) : null,
      durationLeft: durationBox ? round(durationBox.left) : null,
      overlaps: Boolean(lineBox && durationBox && lineBox.right > durationBox.left + 0.5),
    };
  });
  const forbiddenFound = forbiddenCodes.filter(code => text.includes(code));
  return {
    theme: document.documentElement.dataset.theme,
    text,
    metaText: meta?.textContent?.trim() ?? '',
    hasContextUsage: text.includes('上下文 18.4k / 128k'),
    hasTiming: text.includes('4s') && !text.includes('无记录'),
    metaVisible: Boolean(metaBox && metaBox.width > 0 && metaBox.height > 0),
    headerOverlap: Boolean(headingBox && expandBox && headingBox.right > expandBox.left + 0.5),
    metaOverflow: Boolean(meta && meta.scrollWidth > meta.clientWidth + 1),
    rowOverlaps: rows.filter(row => row.overlaps).length,
    rows,
    forbiddenFound,
    rootOverflowX: root ? root.scrollWidth > root.clientWidth + 1 : true,
  };
}

async function buildFixture(output) {
  const id = '\0peer-item-331-fixture.tsx';
  await build({
    root: desktop,
    configFile: path.join(desktop, 'vite.config.ts'),
    logLevel: 'error',
    plugins: [{
      name: 'peer-item-331-fixture',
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
    .filter(name => name.endsWith('.css'))
    .map(name => `<link rel="stylesheet" href="./assets/${name}">`)
    .join('');
  const preloadApi = `<script>
    const __off = () => () => {};
    window.peerAgent = new Proxy({
      getSettings: async () => ({}),
      getShortcutStatus: async () => ({ bindings: {}, sendMessage: 'enter' }),
      projectAgentRecovery: async () => ({ ok: true, view: null }),
      projectAgentRetry: async () => ({ ok: true }),
    }, {
      get(target, prop) {
        if (Object.prototype.hasOwnProperty.call(target, prop)) return target[prop];
        if (typeof prop === 'string' && prop.startsWith('on')) return __off;
        return async () => ({ ok: true });
      },
    });
  </script>`;
  await writeFile(
    path.join(output, 'index.html'),
    `<!doctype html><html><meta charset="utf-8">${links}${preloadApi}<body><div id="root"></div><script type="module" src="./fixture.js"></script></body></html>`,
  );
}

const built = await mkdtemp(path.join(tmpdir(), 'item331-'));
const pageErrors = [];
const consoleErrors = [];
try {
  await buildFixture(built);
  const launcher = path.join(built, 'main.cjs');
  await writeFile(launcher, `const {app,BrowserWindow}=require('electron');
    const createWindow=require(${JSON.stringify(electronTestWindowPath)}).setupElectronFixtureWindows(app,BrowserWindow);
    app.setPath('userData',${JSON.stringify(path.join(built, 'profile'))});
    app.whenReady().then(() => createWindow({ width: 1080, height: 860, webPreferences: { sandbox: true, contextIsolation: true } })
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

    const openScene = async (theme, scene, selector) => {
      const url = pathToFileURL(path.join(built, 'index.html'));
      url.search = new URLSearchParams({ theme, scene }).toString();
      await page.goto(url.href);
      try {
        await page.locator(selector).first().waitFor();
      } catch (error) {
        const debug = await page.evaluate(() => ({
          bootError: document.body.dataset.bootError ?? '',
          text: document.body.innerText,
          html: document.body.innerHTML.slice(0, 1600),
        }));
        throw new Error(`${String(error)} ${JSON.stringify(debug)}`);
      }
      await page.evaluate(() => document.fonts.ready);
      await page.waitForTimeout(160);
    };

    await openScene('light', 'errors', '#errors-stage .bot-unavailable-reply');
    const errorsPaper = await page.evaluate(measureErrorsScene, FORBIDDEN_RAW_CODES);
    await page.locator('#errors-stage').screenshot({
      path: path.join(outputDir, '01-external-failure-and-banner-paper.png'),
      animations: 'disabled',
    });

    await openScene('dark', 'errors', '#errors-stage .bot-unavailable-reply');
    const errorsObsidian = await page.evaluate(measureErrorsScene, FORBIDDEN_RAW_CODES);
    await page.locator('#errors-stage').screenshot({
      path: path.join(outputDir, '02-external-failure-and-banner-obsidian.png'),
      animations: 'disabled',
    });

    await openScene('light', 'trace', '.bot-trace-panel');
    const tracePaper = await page.evaluate(measureTraceScene, FORBIDDEN_RAW_CODES);
    await page.locator('.bot-drawer-dock').screenshot({
      path: path.join(outputDir, '03-reply-details-context-usage-paper.png'),
      animations: 'disabled',
    });

    await openScene('dark', 'trace', '.bot-trace-panel');
    const traceObsidian = await page.evaluate(measureTraceScene, FORBIDDEN_RAW_CODES);
    await page.locator('.bot-drawer-dock').screenshot({
      path: path.join(outputDir, '04-reply-details-context-usage-obsidian.png'),
      animations: 'disabled',
    });

    const windowState = await app.evaluate(({ BrowserWindow }) => {
      const win = BrowserWindow.getAllWindows()[0];
      return { windowVisible: win.isVisible(), windowFocused: win.isFocused() };
    });

    const report = {
      ...windowState,
      pageErrors,
      consoleErrors,
      errorsPaper,
      errorsObsidian,
      tracePaper,
      traceObsidian,
    };
    await writeFile(path.join(outputDir, 'report.json'), JSON.stringify(report, null, 2));

    const problems = [];
    if (windowState.windowVisible !== false) problems.push('windowVisible was not false');
    if (windowState.windowFocused !== false) problems.push('windowFocused was not false');
    if (pageErrors.length) problems.push(`pageErrors: ${pageErrors.join('; ')}`);
    if (consoleErrors.length) problems.push(`consoleErrors: ${consoleErrors.join('; ')}`);

    for (const [name, sample] of [['errorsPaper', errorsPaper], ['errorsObsidian', errorsObsidian]]) {
      if (sample.bannerCount !== 2) problems.push(`${name}: expected 2 banners, got ${sample.bannerCount}`);
      if (sample.cardCount !== 2) problems.push(`${name}: expected 2 failure cards, got ${sample.cardCount}`);
      if (sample.forbiddenFound.length) problems.push(`${name}: raw error codes found: ${sample.forbiddenFound.join(', ')}`);
      if (!sample.text.includes('外部引擎尚未完成登录')) problems.push(`${name}: missing auth copy`);
      if (!sample.text.includes('外部引擎执行超时')) problems.push(`${name}: missing timeout copy`);
      if (!sample.text.includes('上一条消息执行时遇到问题')) problems.push(`${name}: missing execution blocker copy`);
      if (!sample.text.includes('与本机引擎的连接已中断')) problems.push(`${name}: missing transport blocker copy`);
      if (sample.stageOverflowX) problems.push(`${name}: horizontal overflow`);
    }

    for (const [name, sample] of [['tracePaper', tracePaper], ['traceObsidian', traceObsidian]]) {
      if (!sample.hasContextUsage) problems.push(`${name}: missing 上下文 18.4k / 128k`);
      if (!sample.hasTiming) problems.push(`${name}: missing timing`);
      if (!sample.metaVisible) problems.push(`${name}: meta not visible`);
      if (sample.headerOverlap) problems.push(`${name}: header overlap`);
      if (sample.metaOverflow) problems.push(`${name}: meta overflow`);
      if (sample.rowOverlaps > 0) problems.push(`${name}: ${sample.rowOverlaps} row overlaps`);
      if (sample.rootOverflowX) problems.push(`${name}: drawer horizontal overflow`);
      if (sample.forbiddenFound.length) problems.push(`${name}: raw error codes found: ${sample.forbiddenFound.join(', ')}`);
    }

    if (problems.length) {
      throw new Error(`Item #331 PR C capture assertions failed:\n- ${problems.join('\n- ')}`);
    }
    console.log(`Captured 4 screenshots and report.json in ${outputDir}`);
  } finally {
    await app.close();
  }
} finally {
  await rm(built, { recursive: true, force: true });
}
