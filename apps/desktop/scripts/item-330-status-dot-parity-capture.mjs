// Hidden, unfocused dual-theme verification capture for Item #330:
// verifies left sidebar (.bot-subtask-glyph) and right work panel (.bot-work-status-dot)
// share identical semantic RGB colors across Paper and Obsidian themes for:
//   #4 verification_failed (--state-danger),
//   #5 review (--state-warning),
//   #6 running (--state-success).
import { mkdir, mkdtemp, readdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { createRequire } from 'node:module';
import { build, transformWithEsbuild } from 'vite';
import { electronTestWindowPath, launchElectronTest } from './electron-test-launch.mjs';

const desktop = fileURLToPath(new URL('..', import.meta.url));
const require = createRequire(new URL('../package.json', import.meta.url));
const outputDir = process.env.PEER_CAPTURE_OUT || path.join(tmpdir(), 'item-330-status-dot-parity');

const fixture = `
import { Component, useMemo, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { BOT_AVATAR_COLORS } from '@peer-agent/protocol';
import { I18nContext } from './renderer/src/app/I18nContext.ts';
import { BotList } from './renderer/src/project-agent/BotList.tsx';
import { BotAvatar } from './renderer/src/project-agent/BotAvatar.tsx';
import { MatterWorkList } from './renderer/src/project-agent/matter/MatterWorkList.tsx';
import { readDrawerSession } from './renderer/src/project-agent/state/drawerState.ts';
import { indexBotWork } from './renderer/src/project-agent/state/botWorkState.ts';
import { workPanelGroups } from './renderer/src/project-agent/state/botWorkPanelState.ts';
import { PeerIcon } from './renderer/src/ui/icons/index.ts';
import './renderer/src/styles.css';
import './renderer/src/project-agent/styles/bot-list.css';
import './renderer/src/project-agent/styles/persistent-workspace.css';
import './renderer/src/project-agent/styles/sidebar-subtasks.css';
import './renderer/src/project-agent/styles/bot-work-panel.css';
import './renderer/src/project-agent/styles/bot-matter.css';

const params = new URLSearchParams(location.search);
const theme = params.get('theme') === 'dark' ? 'dark' : 'light';
const lang = params.get('lang') || 'zh-CN';
const i18n = createI18n(lang);
const noop = () => {};

document.documentElement.dataset.theme = theme;
document.documentElement.dataset.palette = 'frost';
document.documentElement.lang = lang;

const baseMs = Date.parse('2026-12-10T06:00:00.000Z');
const iso = minutesAgo => new Date(baseMs - minutesAgo * 60_000).toISOString();

const rawSessions = [
  {
    sessionId: 'sess-4',
    matterId: 'matter-4',
    title: '#4 独立核验失败状态点回写',
    status: 'result_ready',
    startedAt: iso(14),
    endedAt: iso(4),
    updatedAt: iso(4),
    followUp: { owner: 'bot', inCurrentList: true, reason: 'verification_failed' },
  },
  {
    sessionId: 'sess-5',
    matterId: 'matter-5',
    title: '#5 工作树索引热更新验收',
    status: 'result_ready',
    startedAt: iso(10),
    endedAt: iso(2),
    updatedAt: iso(2),
    followUp: { owner: 'bot', inCurrentList: true, reason: 'awaiting_acceptance_technical' },
  },
  {
    sessionId: 'sess-6',
    matterId: 'matter-6',
    title: '#6 双主题状态点语义对齐',
    status: 'running',
    startedAt: iso(5),
    updatedAt: iso(0),
    followUp: { owner: 'bot', inCurrentList: true, reason: 'live_execution' },
  },
];

const drawerSessions = rawSessions.map(item => readDrawerSession(item)).filter(Boolean);
const workIndex = indexBotWork(drawerSessions, true);

const matterList = {
  needsYou: [],
  active: [
    {
      matterId: 'matter-4',
      number: 4,
      title: '独立核验失败状态点回写',
      revision: 5,
      briefRevision: 1,
      status: 'pending',
      needsYou: false,
      lastEffectiveChangeAt: iso(4),
      runCount: 5,
      latestRunHostStatus: 'verification_failed',
      lifecycleState: 'in_review',
    },
    {
      matterId: 'matter-5',
      number: 5,
      title: '工作树索引热更新验收',
      revision: 3,
      briefRevision: 1,
      status: 'pending',
      needsYou: false,
      lastEffectiveChangeAt: iso(2),
      runCount: 2,
      latestRunHostStatus: 'result_ready',
      lifecycleState: 'in_review',
    },
    {
      matterId: 'matter-6',
      number: 6,
      title: '双主题状态点语义对齐',
      revision: 2,
      briefRevision: 1,
      status: 'in_progress',
      needsYou: false,
      lastEffectiveChangeAt: iso(0),
      runCount: 1,
      latestRunHostStatus: 'running',
      lifecycleState: 'working',
    },
  ],
  delivered: [],
  cancelled: [],
  needsYouCursor: null,
  activeCursor: null,
  deliveredCursor: null,
  cancelledCursor: null,
};

const [indigo, , , , purple, , teal] = BOT_AVATAR_COLORS;
const bots = [
  {
    workspaceId: 'peer-dev',
    profile: { displayName: 'peer-dev', avatar: { kind: 'generated', shape: 'square', color: teal, variant: 0, neck: 'sweater' } },
    state: { needsYou: 0, running: 1, unread: 0 },
    preview: '任务书 #4 独立核验未通过，#5 待主 Bot 验收，#6 执行中',
    lastActiveAt: iso(0),
    activeSessions: drawerSessions,
  },
  {
    workspaceId: 'peer-agent',
    profile: { displayName: 'Peer-Agent', avatar: { kind: 'generated', shape: 'star', color: indigo, variant: 0, neck: 'none' } },
    state: { needsYou: 0, running: 0, unread: 0 },
    preview: 'v0.1.0-rc.55 验收中',
    lastActiveAt: iso(35),
    activeSessions: [],
  },
  {
    workspaceId: 'qa',
    profile: { displayName: 'QA 验收', avatar: { kind: 'generated', shape: 'hex', color: purple, variant: 0, neck: 'none' } },
    state: { needsYou: 0, running: 0, unread: 0 },
    preview: '状态点语义双主题一致性核验',
    lastActiveAt: iso(70),
    activeSessions: [],
  },
];

const directory = {
  chats: { data: [] },
  teams: [{ id: 'core', title: 'Peer 核心研发', memberBotIds: ['peer-dev', 'peer-agent', 'qa'] }],
  states: new Map(bots.map(item => ['bot:' + item.workspaceId, {
    state: item.state.running ? 'working' : 'idle',
    pendingApprovalCount: 0,
    activeRunCount: item.state.running,
  }])),
};

localStorage.setItem('peer.desktop.sidebar.pins.v1', JSON.stringify([]));

class Boundary extends Component {
  constructor(props) { super(props); this.state = { error: '' }; }
  static getDerivedStateFromError(error) { return { error: String(error && error.stack || error) }; }
  render() { return this.state.error ? <pre id="boot-error">{this.state.error}</pre> : this.props.children; }
}

function ParityScene() {
  const [expanded, setExpanded] = useState({ 'peer-dev': true });
  const groups = useMemo(() => workPanelGroups(matterList, workIndex), []);
  const matters = useMemo(() => [...groups.needsYou, ...groups.doing].filter(row => row.matterNumber !== undefined), [groups]);
  const current = useMemo(() => [...groups.needsYou, ...groups.doing].filter(row => row.matterNumber === undefined), [groups]);

  return <I18nContext.Provider value={i18n}>
    <Boundary>
      <div className="bot-shell" style={{ '--peer-bot-list-width': '280px', height: '100vh' }}>
        <aside className="bot-column">
          <header className="bot-sidebar-utilbar">
            <span />
            <div className="bot-util-nav">
              <button type="button" className="bot-util-btn" aria-label="Search"><PeerIcon name="search" size={16} /></button>
              <button type="button" className="bot-util-btn" aria-label="New bot"><PeerIcon name="plus" size={16} /></button>
            </div>
          </header>
          <BotList
            roster={{ directory, catalog: bots, groupId: null, onGroup: noop, onCreateGroup: noop }}
            items={bots}
            openedId="peer-dev"
            highlightedId="peer-dev"
            activeSessionId={null}
            expandedBots={expanded}
            onToggleExpand={id => setExpanded(prev => ({ ...prev, [id]: !prev[id] }))}
            onOpenTask={noop}
            onOpen={noop}
            onHighlight={noop}
            emptyLabel=""
            i18n={i18n}
          />
        </aside>
        <main className="bot-main" style={{ display: 'flex', flexDirection: 'column', minWidth: 0, flex: 1 }}>
          <header className="bot-main-head">
            <BotAvatar avatar={bots[0].profile.avatar} label="peer-dev" workspaceId="peer-dev" />
            <strong>peer-dev</strong>
          </header>
          <div className="bot-work-layout" data-work-panel-open="true" data-work-panel-wide="true" style={{ '--work-panel-width': '392px' }}>
            <div className="bot-work-primary" style={{ padding: '24px 28px', color: 'var(--graphite-soft)', fontSize: 13 }}>
              <div style={{ maxWidth: 420 }}>
                <div style={{ color: 'var(--graphite-base)', fontWeight: 600, fontSize: 14, marginBottom: 8 }}>Item #330 状态点一致性对照</div>
                <p style={{ margin: '0 0 10px', lineHeight: 1.6 }}>左侧栏子任务行与右侧「工作现场」任务书卡共享同一语义颜色表：</p>
                <ul style={{ margin: 0, paddingLeft: 18, lineHeight: 1.8 }}>
                  <li>#4 核对未通过：暗红 (--state-danger)</li>
                  <li>#5 主 Bot 验收中：温润琥珀 (--state-warning)</li>
                  <li>#6 后台执行中：青绿 (--state-success)</li>
                </ul>
              </div>
            </div>
            <aside className="bot-work-panel" data-motion-open="true" data-warm-entry="true" aria-label={i18n.t('projectAgent.workPanel.title')}>
              <header className="bot-work-panel-head">
                <div className="bot-work-panel-heading">
                  <h2>{i18n.t('projectAgent.workPanel.title')}</h2>
                  <span className="bot-work-panel-count">{i18n.t('projectAgent.workPanel.activeMatters', { count: matters.length })}</span>
                </div>
              </header>
              <div className="bot-work-panel-scroll">
                <MatterWorkList
                  matters={matters}
                  count={matters.length}
                  current={current}
                  loading={false}
                  available={true}
                  active={true}
                  selectedId={null}
                  unread={new Set()}
                  i18n={i18n}
                  onOpen={noop}
                />
              </div>
            </aside>
          </div>
        </main>
      </div>
    </Boundary>
  </I18nContext.Provider>;
}

document.documentElement.style.height = '100%';
document.body.style.height = '100%';
document.body.style.margin = '0';
window.addEventListener('error', event => { document.body.dataset.bootError = event.message; });
createRoot(document.getElementById('root')).render(<ParityScene />);
`;

function measureParity() {
  const pairs = [
    { key: 'matter-4', sessionId: 'sess-4', expectedStatus: 'verification_failed' },
    { key: 'matter-5', sessionId: 'sess-5', expectedStatus: 'review' },
    { key: 'matter-6', sessionId: 'sess-6', expectedStatus: 'running' },
  ];
  const rootStyle = getComputedStyle(document.documentElement);
  const tokens = {
    danger: rootStyle.getPropertyValue('--state-danger').trim(),
    warning: rootStyle.getPropertyValue('--state-warning').trim(),
    success: rootStyle.getPropertyValue('--state-success').trim(),
  };
  const items = pairs.map(({ key, sessionId, expectedStatus }) => {
    const leftRow = document.querySelector(`.bot-sidebar-task[data-session-id="${sessionId}"]`);
    const leftDot = leftRow?.querySelector('.bot-subtask-glyph');
    const rightRow = document.querySelector(`[data-matter-row="${key}"]`);
    const rightDot = rightRow?.querySelector('.bot-work-status-dot');
    const rightLabel = rightRow?.querySelector('.bot-work-matter-status')?.textContent?.trim() ?? '';
    return {
      key,
      sessionId,
      expectedStatus,
      leftTone: leftRow?.getAttribute('data-task-tone') ?? null,
      leftColor: leftDot ? getComputedStyle(leftDot).backgroundColor : null,
      rightStatus: rightDot?.getAttribute('data-status') ?? null,
      rightColor: rightDot ? getComputedStyle(rightDot).backgroundColor : null,
      rightLabel,
    };
  });
  return {
    theme: document.documentElement.dataset.theme ?? '',
    tokens,
    items,
  };
}

async function buildFixture(output) {
  const id = '\0peer-item-330-fixture.tsx';
  await build({
    root: desktop,
    configFile: path.join(desktop, 'vite.config.ts'),
    logLevel: 'error',
    plugins: [{
      name: 'peer-item-330-fixture',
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

const built = await mkdtemp(path.join(tmpdir(), 'item330-'));
const pageErrors = [];
const consoleErrors = [];
try {
  await buildFixture(built);
  const launcher = path.join(built, 'main.cjs');
  await writeFile(launcher, `const {app,BrowserWindow}=require('electron');
    const createWindow=require(${JSON.stringify(electronTestWindowPath)}).setupElectronFixtureWindows(app,BrowserWindow);
    app.setPath('userData',${JSON.stringify(path.join(built, 'profile'))});
    app.whenReady().then(() => createWindow({ width: 1120, height: 640, webPreferences: { sandbox: true, contextIsolation: true } })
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
      await page.locator('.bot-sidebar-task[data-session-id="sess-4"] .bot-subtask-glyph').waitFor();
      await page.locator('[data-matter-row="matter-4"] .bot-work-status-dot').waitFor();
      await page.evaluate(async () => {
        void getComputedStyle(document.body).backgroundColor;
        await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      });
      const measured = await page.evaluate(measureParity);
      await page.screenshot({ path: path.join(outputDir, filename), animations: 'disabled' });
      return measured;
    };

    const paper = await captureTheme('light', '01-status-dot-parity-paper.png');
    const obsidian = await captureTheme('dark', '02-status-dot-parity-obsidian.png');
    const windowState = await app.evaluate(({ BrowserWindow }) => {
      const win = BrowserWindow.getAllWindows()[0];
      return { windowVisible: win.isVisible(), windowFocused: win.isFocused() };
    });

    const report = { paper, obsidian, ...windowState, pageErrors, consoleErrors };
    await writeFile(path.join(outputDir, 'report.json'), JSON.stringify(report, null, 2));

    const problems = [];
    for (const [label, sample] of [['paper', paper], ['obsidian', obsidian]]) {
      const byKey = new Map(sample.items.map(item => [item.key, item]));
      for (const item of sample.items) {
        if (!item.leftColor || !item.rightColor) {
          problems.push(`${label} ${item.key} missing rendered color (${item.leftColor} vs ${item.rightColor})`);
        } else if (item.leftColor !== item.rightColor) {
          problems.push(`${label} ${item.key} color mismatch: left=${item.leftColor} right=${item.rightColor}`);
        }
        if (item.rightStatus !== item.expectedStatus) {
          problems.push(`${label} ${item.key} status=${item.rightStatus}, expected ${item.expectedStatus}`);
        }
      }
      const m4 = byKey.get('matter-4');
      const m5 = byKey.get('matter-5');
      const m6 = byKey.get('matter-6');
      if (!m4?.rightLabel.includes('核对未通过')) problems.push(`${label} matter-4 label=${m4?.rightLabel}`);
      if (!m5?.rightLabel.includes('主 Bot 验收中')) problems.push(`${label} matter-5 label=${m5?.rightLabel}`);
      if (new Set([m4?.leftColor, m5?.leftColor, m6?.leftColor]).size !== 3) {
        problems.push(`${label} colors not distinct: #4=${m4?.leftColor}, #5=${m5?.leftColor}, #6=${m6?.leftColor}`);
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
