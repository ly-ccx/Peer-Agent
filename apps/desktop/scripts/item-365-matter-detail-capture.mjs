// Hidden, unfocused real-Electron dual-theme capture & geometric verification for Item #365 (Matter Detail Frost v2).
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
const outputDir = process.env.PEER_CAPTURE_OUT || path.join(tmpdir(), 'item-365-matter-detail');

const peerAgentBootstrapScript = `
(() => {
  const SPEC_MD = [
    '### 派单规格说明',
    '',
    '针对多仓父目录 \`peer-dev\` 下的 \`Peer-Agent\` 子仓创建独立受管 worktree，依次验证：',
    '',
    '- 真实受管工作树路径分配与 40 位基线 SHA 落盘；',
    '- \`matter_read\` 字节分页与事件流完整回显；',
    '- 取消任务书并启用 \`force\` 清理工作树后的目录回收与幂等重放。',
  ].join('\\n');

  const REPORT_MD = [
    '### 验证结论：全部 4 步闭环通过',
    '',
    '已在独立托管工作树 \`Peer-Agent\` 完成真实派单、产物续读与强清验证，主工作区零脏文件残留。',
    '',
    '- \`matter_dispatch\` 命中 \`Peer-Agent\` 冻结基线 \`447ce088\`',
    '- \`matter_read\` 完整回显报告摘要与阻塞诊断字段',
    '- \`matter_cancel(cleanupWorktree: true, force: true)\` 成功移除脏工作树',
  ].join('\\n');

  const DIFF_JSON = JSON.stringify({
    diffStatus: 'ready',
    truncated: false,
    files: [
      {
        path: 'crates/peer-project-agent/src/worktree.rs',
        status: 'M',
        insertions: 93,
        deletions: 1,
        patch: [
          '@@ -1220,6 +1226,9 @@ pub(crate) fn admit_matter_dispatch',
          '+    return Err(reject("TARGET_REPO_REQUIRED", "select repo"));',
          '-    let worktree = workspace.display().to_string();',
        ].join('\\n'),
      },
      {
        path: 'crates/peer-project-agent/src/matter/primitives.rs',
        status: 'M',
        insertions: 64,
        deletions: 22,
        patch: [
          '@@ -410,4 +410,6 @@ pub(crate) fn read_matter_artifact',
          '+    let page = read_byte_slice(&full_path, offset, max_bytes)?;',
        ].join('\\n'),
      },
    ],
  });

  const now = Date.now();
  const hoursAgo = h => new Date(now - h * 3600_000).toISOString();
  const minsAgo = m => new Date(now - m * 60_000).toISOString();
  const bytes = text => new TextEncoder().encode(text).byteLength;

  const stalledEvents = [
    {
      seq: 1,
      eventId: 'ev-stalled-start',
      kind: 'run_started',
      authorRole: 'parent_bot',
      body: '已在 Peer-Agent 创建独立 worktree 并写入 spec.md。',
      artifactPath: 'spec.md',
      createdAt: hoursAgo(8),
    },
  ];

  const deliveredEvents = [
    {
      seq: 1,
      eventId: 'ev-deliv-start',
      kind: 'run_started',
      authorRole: 'parent_bot',
      body: '在 Peer-Agent 创建独立 worktree 并发布 spec.md。',
      artifactPath: 'spec.md',
      createdAt: minsAgo(2),
    },
    {
      seq: 2,
      eventId: 'ev-deliv-sub',
      kind: 'submission',
      authorRole: 'worker',
      body: '写入 report.md 与 2 个文件改动记录。',
      artifactPath: 'report.md',
      createdAt: minsAgo(1),
    },
    {
      seq: 3,
      eventId: 'ev-deliv-res',
      kind: 'resolution',
      authorRole: 'parent_bot',
      body: '已完成交付报告核验并清理临时 worktree。',
      createdAt: minsAgo(0),
    },
  ];

  const params = new URLSearchParams(location.search);
  const scene = params.get('scene') === 'delivered' ? 'delivered' : 'stalled';

  window.__item365Docs = { SPEC_MD, REPORT_MD, DIFF_JSON, bytes };
  window.peerAgent = {
    onProjectAgentChanged: () => () => {},
    onProjectAgentConversationChanged: () => () => {},
    onProjectMatterChanged: () => () => {},
    onRuntimeEvent: () => () => {},
    onWorkspacesChanged: () => () => {},
    projectAgentListApprovals: async () => ({ ok: true, directCards: [] }),
    runtimeDirectoryList: async () => ({ ok: true, entries: [] }),
    projectMatter: async request => {
      if (request.method === 'events') {
        const list = scene === 'delivered' ? deliveredEvents : stalledEvents;
        const filtered = list.filter(item => item.seq > (request.afterSeq || 0));
        return {
          ok: true,
          version: 1,
          matterId: request.matterId,
          latestSeq: list.at(-1)?.seq ?? 0,
          events: filtered,
        };
      }
      if (request.method === 'read_artifact') {
        const map = scene === 'delivered'
          ? { 'spec.md': SPEC_MD, 'report.md': REPORT_MD, 'diff.json': DIFF_JSON }
          : { 'spec.md': SPEC_MD };
        const text = map[request.relativePath];
        if (text === undefined) return { ok: false, code: 'NOT_FOUND' };
        return {
          ok: true,
          version: 1,
          matterId: request.matterId,
          relativePath: request.relativePath,
          offset: 0,
          totalBytes: bytes(text),
          sha256: 'sha-' + request.relativePath,
          text,
          truncated: false,
        };
      }
      return { ok: true, version: 1 };
    },
  };
})();
`;

const fixture = `
import { Component } from 'react';
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { MatterDetailView } from './renderer/src/project-agent/matter/MatterDetailView.tsx';
import { PeerIcon } from './renderer/src/ui/icons/index.ts';
import './renderer/src/styles.css';
import './renderer/src/project-agent/styles/bot-work-panel.css';
import './renderer/src/project-agent/styles/bot-matter.css';

const params = new URLSearchParams(location.search);
const theme = params.get('theme') === 'dark' ? 'dark' : 'light';
const scene = params.get('scene') === 'delivered' ? 'delivered' : 'stalled';
document.documentElement.dataset.theme = theme;
document.documentElement.dataset.palette = 'frost';

const { SPEC_MD, REPORT_MD, DIFF_JSON, bytes } = window.__item365Docs;
const now = Date.now();
const hoursAgo = h => new Date(now - h * 3600_000).toISOString();
const minsAgo = m => new Date(now - m * 60_000).toISOString();

const i18n = createI18n('zh-CN');
const noop = () => {};

const baseRun = {
  sessionId: 'run-365-1',
  followUpEpoch: 0,
  role: 'worker',
  state: 'settled',
  hostStatus: scene === 'delivered' ? 'accepted' : 'failed',
  git: {
    repo: 'Peer-Agent',
    baseBranch: 'PeerAgent/rc-55-train',
    baseSha: '447ce088a9907940da3b32eb08768b236567d984',
    taskBranch: 'matter/4-smoke-worktree',
    isolation: 'worktree',
  },
  runtimeIdentity: {
    runRuntimeKind: 'peer',
    runtimeInstanceId: 'peer-builtin',
  },
};

const stalledMatter = {
  matterId: 'matter-365-stalled',
  number: 4,
  title: '[Smoke Test] 真实 worktree 派单与清理验证',
  goal: '验证真实 worktree 派单、读取、取消及清理闭环。',
  doneMeans: [
    { id: 'c1', text: '验证真实 worktree 派单、读取、取消及 worktree 清理闭环', status: 'open' },
  ],
  status: 'in_progress',
  needsYou: false,
  revision: 5,
  briefRevision: 1,
  cancelReason: null,
  cancelSettling: false,
  lastEffectiveChangeAt: hoursAgo(8),
  latestRunHostStatus: 'failed',
  runCount: 1,
  origin: { kind: 'bot_chat' },
  source: { originKind: 'bot_chat', messageId: 'msg-origin-1', validity: 'available' },
  specArtifact: { kind: 'spec', relativePath: 'spec.md', sha256: 'aaa', bytes: bytes(SPEC_MD), version: 1, createdAt: hoursAgo(8) },
  latestSeq: 1,
  deliveryHistory: [],
};

const deliveredMatter = {
  ...stalledMatter,
  matterId: 'matter-365-delivered',
  status: 'delivered',
  lifecycleState: 'done',
  latestRunHostStatus: 'accepted',
  lastEffectiveChangeAt: minsAgo(0),
  doneMeans: [
    { id: 'c1', text: '验证真实 worktree 派单、读取、取消及 worktree 清理闭环', status: 'met' },
  ],
  latestReportArtifact: { kind: 'report', relativePath: 'report.md', sha256: 'bbb', bytes: bytes(REPORT_MD), version: 1, createdAt: minsAgo(1) },
  latestDiffArtifact: { kind: 'diff', relativePath: 'diff.json', sha256: 'ccc', bytes: bytes(DIFF_JSON), version: 1, createdAt: minsAgo(1) },
  diffSummary: { diffStatus: 'ready', filesChanged: 2, insertions: 157, deletions: 23, truncated: false, diffPath: 'diff.json' },
  latestSeq: 3,
  delivery: {
    summary: '交付报告与代码改动已就绪，相关受管工作树已安全清理。',
    deliveredAt: minsAgo(0),
  },
};

const stalledActivities = [
  { activityId: 'act-1', seq: 1, kind: 'created', actorKind: 'user', body: '', payload: {}, createdAt: hoursAgo(8.1) },
  { activityId: 'act-2', seq: 2, kind: 'status_changed', actorKind: 'host', body: '', payload: {}, createdAt: hoursAgo(7.9) },
  { activityId: 'act-3', seq: 3, kind: 'status_changed', actorKind: 'host', body: '', payload: {}, createdAt: hoursAgo(7.85) },
  { activityId: 'act-4', seq: 4, kind: 'status_changed', actorKind: 'host', body: '', payload: {}, createdAt: hoursAgo(7.8) },
  { activityId: 'act-5', seq: 5, kind: 'status_changed', actorKind: 'host', body: '', payload: {}, createdAt: hoursAgo(7.75) },
];

const deliveredActivities = [
  { activityId: 'act-d1', seq: 1, kind: 'created', actorKind: 'user', body: '', payload: {}, createdAt: minsAgo(3) },
];

const matter = scene === 'delivered' ? deliveredMatter : stalledMatter;
const activities = scene === 'delivered' ? deliveredActivities : stalledActivities;

const workIndex = {
  byId: new Map([[baseRun.sessionId, {
    sessionId: baseRun.sessionId,
    followUpEpoch: 0,
    title: 'worktree 派单验证',
    status: scene === 'delivered' ? 'accepted' : 'failed',
    cancelable: false,
    startedAt: hoursAgo(8),
    updatedAt: hoursAgo(7.8),
  }]]),
  groups: [],
  total: 1,
  running: 0,
  attention: 0,
};

const read = {
  value: {
    matter,
    activities,
    runs: [baseRun],
    nextActivitySeq: null,
    nextRunOffset: null,
  },
  messages: [],
  threadError: null,
  error: null,
  reload: async () => {},
  loadActivities: async () => {},
  loadRuns: async () => {},
};

class Boundary extends Component {
  constructor(props) { super(props); this.state = { error: '' }; }
  static getDerivedStateFromError(error) { return { error: String(error && error.stack || error) }; }
  render() { return this.state.error ? <pre id="boot-error">{this.state.error}</pre> : this.props.children; }
}

function Frame() {
  return <div
    className="bot-work-layout"
    data-work-panel-open="true"
    data-matter-phase="detail"
    style={{ height: '100vh', width: '100vw', background: 'var(--chrome-canvas)', position: 'relative' }}
  >
    <aside
      className="bot-work-panel"
      data-motion-open="true"
      style={{
        position: 'relative',
        top: 0,
        right: 0,
        bottom: 0,
        margin: '12px auto',
        width: 424,
        height: 'calc(100vh - 24px)',
        opacity: 1,
        transform: 'none',
      }}
    >
      <div className="matter-detail-layer">
        <header className="ws-actions matter-ledger-bar">
          <nav aria-label="任务书位置">
            <button type="button"><PeerIcon name="chevronLeft" size={13} /><span>工作现场</span></button>
            <PeerIcon name="chevronRight" size={11} />
            <span style={{ fontFamily: 'var(--font-mono)', fontWeight: 600, color: 'var(--graphite-base)' }}>#{matter.number}</span>
          </nav>
          <div className="matter-ledger-tools">
            <button type="button" aria-label="展开宽视图"><PeerIcon name="maximize" size={14} /></button>
            <button type="button" aria-label="更多操作"><PeerIcon name="ellipsis" size={14} /></button>
            <button type="button" aria-label="关闭面板"><PeerIcon name="close" size={14} /></button>
          </div>
        </header>
        <Boundary>
          <MatterDetailView
            workspaceId="ws-peer-dev"
            matterId={matter.matterId}
            hidden={false}
            read={read}
            workIndex={workIndex}
            i18n={i18n}
            isZh={true}
            botName="peer-dev"
            onOrigin={noop}
            onRun={noop}
            onEvidence={noop}
          />
        </Boundary>
      </div>
    </aside>
  </div>;
}

document.documentElement.style.height = '100%';
document.body.style.height = '100%';
document.body.style.margin = '0';
window.addEventListener('error', event => { document.body.dataset.bootError = event.message; });
createRoot(document.getElementById('root')).render(<Frame />);
`;

function measurePanel() {
  const round = value => Math.round(value * 100) / 100;
  const panel = document.querySelector('.bot-work-panel');
  const scroll = document.querySelector('.matter-detail-scroll');
  const composer = document.querySelector('.matter-composer');
  const tabs = Array.from(document.querySelectorAll('.matter-dossier-tabs [role="tab"]'));
  const tabWidths = tabs.map(tab => round(tab.getBoundingClientRect().width));
  const maxWidth = tabWidths.length ? Math.max(...tabWidths) : 0;
  const minWidth = tabWidths.length ? Math.min(...tabWidths) : 0;
  const sections = Array.from(document.querySelectorAll('.matter-ledger-section'));
  const sectionBorderTopCount = sections.filter(el => {
    const style = getComputedStyle(el);
    return style.display !== 'none' && parseFloat(style.borderTopWidth) > 0 && style.borderTopStyle !== 'none';
  }).length;
  const frostCards = Array.from(document.querySelectorAll('.matter-frost-card'));
  const milestoneHeadings = Array.from(document.querySelectorAll('h3')).filter(h => h.textContent?.trim() === '关键进展').length;
  const panelRect = panel.getBoundingClientRect();
  const scrollRect = scroll.getBoundingClientRect();
  const composerRect = composer.getBoundingClientRect();
  return {
    panelWidthPx: round(panelRect.width),
    tabCount: tabs.length,
    tabWidthsPx: tabWidths,
    tabWidthSpreadPx: round(maxWidth - minWidth),
    sourceSwitchCount: document.querySelectorAll('.matter-source-switch').length,
    duplicateMilestoneHeadingCount: milestoneHeadings,
    sectionBorderTopCount,
    frostCardCount: frostCards.length,
    calloutCount: document.querySelectorAll('.matter-callout-card').length,
    calloutSublinkInsideCallout: document.querySelectorAll('.matter-callout-card .matter-callout-sublink').length,
    orphanRunRowCount: document.querySelectorAll('.matter-run-row').length,
    scrollBottomPx: round(scrollRect.bottom),
    composerTopPx: round(composerRect.top),
    composerBottomPx: round(composerRect.bottom),
    panelBottomPx: round(panelRect.bottom),
    scrollComposerOverlapPx: round(scrollRect.bottom - composerRect.top),
    composerOverflowPx: round(composerRect.bottom - panelRect.bottom),
    activeTab: document.querySelector('.matter-dossier-tabs [aria-selected="true"]')?.getAttribute('data-dossier-tab') ?? null,
    textSnippet: panel.innerText.slice(0, 600),
  };
}

async function buildFixture(output) {
  const id = '\0peer-item-365-fixture.tsx';
  await build({
    root: desktop,
    configFile: path.join(desktop, 'vite.config.ts'),
    logLevel: 'error',
    plugins: [{
      name: 'peer-item-365-fixture',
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

const built = await mkdtemp(path.join(tmpdir(), 'item365-'));
const pageErrors = [];
const consoleErrors = [];
try {
  await buildFixture(built);
  const launcher = path.join(built, 'main.cjs');
  await writeFile(launcher, `const {app,BrowserWindow}=require('electron');
    const createWindow=require(${JSON.stringify(electronTestWindowPath)}).setupElectronFixtureWindows(app,BrowserWindow);
    app.setPath('userData',${JSON.stringify(path.join(built, 'profile'))});
    app.whenReady().then(() => createWindow({ width: 520, height: 820, webPreferences: { sandbox: true, contextIsolation: true } })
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

    const openScene = async (theme, scene) => {
      const url = pathToFileURL(path.join(built, 'index.html'));
      url.search = new URLSearchParams({ theme, scene }).toString();
      await page.goto(url.href);
      try {
        await page.locator('.matter-dossier-tabs').waitFor({ timeout: 8000 });
      } catch (error) {
        const debug = await page.evaluate(() => ({
          bootError: document.body.dataset.bootError ?? '',
          text: document.body.innerText,
          html: document.body.innerHTML.slice(0, 2000),
        }));
        throw new Error(`${error} debug=${JSON.stringify(debug)} pageErrors=${JSON.stringify(pageErrors)} consoleErrors=${JSON.stringify(consoleErrors)}`);
      }
      if (scene === 'delivered') {
        await page.locator('[data-matter-report-doc]').getByText('验证结论：全部 4 步闭环通过').waitFor();
      } else {
        await page.locator('.matter-doc-empty-cta').waitFor();
      }
      // Wait for events count to stabilize (stalled: 3, delivered: 4)
      const expectedTimelineCount = scene === 'delivered' ? '4' : '3';
      await page.waitForFunction(expected => {
        const badge = document.querySelector('[data-dossier-tab="timeline"] .matter-seg-count');
        return badge?.textContent?.trim() === expected;
      }, expectedTimelineCount);
    };

    await assertHiddenUnfocused();
    const captures = {};

    const matrix = [
      ['stalled', 'light', 'item-365-matter-detail-stalled-paper.png'],
      ['stalled', 'dark', 'item-365-matter-detail-stalled-obsidian.png'],
      ['delivered', 'light', 'item-365-matter-detail-delivered-paper.png'],
      ['delivered', 'dark', 'item-365-matter-detail-delivered-obsidian.png'],
    ];

    for (const [scene, theme, fileName] of matrix) {
      await openScene(theme, scene);
      await assertHiddenUnfocused();
      const measured = await page.evaluate(measurePanel);
      await page.locator('.bot-work-panel').screenshot({
        path: path.join(outputDir, fileName),
        animations: 'disabled',
      });
      await assertHiddenUnfocused();
      assert.equal(measured.panelWidthPx, 424, `${fileName}: panel width must be 424px`);
      assert.equal(measured.tabCount, 4, `${fileName}: must have 4 single-layer tabs`);
      assert.ok(measured.tabWidthSpreadPx <= 1.5, `${fileName}: tab width spread ${measured.tabWidthSpreadPx}px > 1.5px`);
      assert.equal(measured.sourceSwitchCount, 0, `${fileName}: .matter-source-switch must be removed`);
      assert.equal(measured.duplicateMilestoneHeadingCount, 0, `${fileName}: duplicate 关键进展 heading must be removed`);
      assert.equal(measured.sectionBorderTopCount, 0, `${fileName}: zero full-width border-top lines`);
      assert.equal(measured.calloutSublinkInsideCallout, 1, `${fileName}: run sublink must live inside callout card`);
      assert.equal(measured.orphanRunRowCount, 0, `${fileName}: no orphan .matter-run-row`);
      assert.ok(measured.scrollComposerOverlapPx <= 0.5, `${fileName}: scroll area overlaps composer`);
      assert.ok(measured.composerOverflowPx <= 0.5, `${fileName}: composer overflows panel bottom`);
      captures[`${scene}_${theme}`] = { screenshot: fileName, measured };
    }

    // Interactive checks on stalled scene (Paper):
    // 1. Switch to timeline tab -> 4 consecutive blank status_changed fold into 1 item with foldedCount note
    await openScene('light', 'stalled');
    await page.locator('[data-dossier-tab="timeline"]').click();
    await page.locator('.matter-timeline-list').waitFor();
    const timelineCheck = await page.evaluate(() => {
      const items = Array.from(document.querySelectorAll('.matter-timeline-list > li'));
      const statusItems = items.filter(item => item.querySelector('.matter-tl-title')?.textContent?.trim() === '更新状态');
      const foldNote = document.querySelector('.matter-tl-fold-note')?.textContent?.trim() ?? '';
      return {
        totalItems: items.length,
        statusChangedRenderedCount: statusItems.length,
        foldNote,
      };
    });
    assert.equal(timelineCheck.totalItems, 3, 'stalled timeline should render 3 folded items');
    assert.equal(timelineCheck.statusChangedRenderedCount, 1, '4 consecutive blank status_changed must fold to 1 item');
    assert.equal(timelineCheck.foldNote, '已合并 3 条重复状态同步');

    // 2. Return to report tab -> click "查看任务规格" CTA -> switches to spec tab and renders spec.md
    await page.locator('[data-dossier-tab="report"]').click();
    await page.locator('.matter-doc-empty-cta').click();
    await page.locator('[data-matter-report-doc]').getByText('派单规格说明').waitFor();
    const specJumpCheck = await page.evaluate(() => ({
      activeTab: document.querySelector('.matter-dossier-tabs [aria-selected="true"]')?.getAttribute('data-dossier-tab') ?? null,
      docHeader: document.querySelector('.matter-doc-head code')?.textContent?.trim() ?? '',
      containsSpecCopy: document.querySelector('[data-matter-report-doc]')?.textContent?.includes('派单规格说明') ?? false,
    }));
    assert.equal(specJumpCheck.activeTab, 'spec');
    assert.equal(specJumpCheck.docHeader, 'spec.md');
    assert.equal(specJumpCheck.containsSpecCopy, true);

    const finalWindow = await assertHiddenUnfocused();
    assert.deepEqual(pageErrors, []);
    assert.deepEqual(consoleErrors, []);

    const report = {
      scenario: 'Item #365 Matter Detail Frost v2 paper-card redesign (424px right panel)',
      ...finalWindow,
      pageErrors,
      consoleErrors,
      captures,
      interactive: {
        timelineCheck,
        specJumpCheck,
      },
    };
    await writeFile(path.join(outputDir, 'item-365-matter-detail-report.json'), JSON.stringify(report, null, 2));
    console.log(JSON.stringify(report, null, 2));
  } finally {
    await app.close();
  }
} finally {
  await rm(built, { recursive: true, force: true });
}
