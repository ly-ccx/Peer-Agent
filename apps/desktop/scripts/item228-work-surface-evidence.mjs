// Hidden Electron evidence for Item #228. Production renderer components, isolated profile, no desktop popup.
import { createHash } from 'node:crypto';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { createRequire } from 'node:module';
import { build, transformWithEsbuild } from 'vite';
import { electronTestWindowPath, launchElectronTest } from './electron-test-launch.mjs';

const desktop = fileURLToPath(new URL('..', import.meta.url));
const require = createRequire(new URL('../package.json', import.meta.url));
const outputDir = process.env.ITEM228_OUT
  ?? '/Users/yinliang/.gemini/antigravity-cli/brain/71d2dce5-5321-4860-b86b-b7cf7bbdfbf8/scratch/screenshots-item228';

const fixture = `
import { useState } from 'react';
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { BotWorkPanel } from './renderer/src/project-agent/conversation/BotWorkPanel.tsx';
import { ReplyDetails } from './renderer/src/project-agent/conversation/ReplyDetails.tsx';
import { indexBotWork } from './renderer/src/project-agent/state/botWorkState.ts';
import { replyDetailsFromPage } from './renderer/src/project-agent/state/botActivityState.ts';
import './renderer/src/styles.css';
import './renderer/src/project-agent/styles/bot-list.css';
import './renderer/src/project-agent/styles/bot-conversation.css';
import './renderer/src/project-agent/styles/persistent-workspace.css';

const i18n = createI18n('zh-CN');
const workIndex = indexBotWork([], true);
const start = Date.parse('2026-12-07T00:00:00Z');
function history(id, turnId, started, outcome, previousTurnId) {
  return [
    { id: turnId, kind: 'agent_turn', turnId, createdAt: new Date(started + 8000).toISOString(),
      meta: {
        diagnosticTiming: { startedAt: new Date(started).toISOString(), durationMs: 8000, ...(outcome ? { outcome } : {}) },
        ...(previousTurnId ? { workTrace: { startedAt: new Date(started).toISOString(), summary: { steps: 4, failures: 0, totalDurationMs: 8000 }, previousTurnId } } : {}),
      },
      rounds: [{ toolCalls: ['read_file', 'grep_search', 'bash', 'read_file'].map((name, index) => ({
        name, toolCallId: name + '-' + index, input: name === 'bash' ? { command: 'git status -sb' } : { path: '/repo/src/file-' + index + '.ts' },
        result: { ok: true }, startedAtMs: started + 1000 * (index + 1), endedAtMs: started + 1000 * (index + 1) + 200,
      })) }] },
    { id, kind: 'agent_reply', turnId, content: '已续上。', role: 'assistant', createdAt: new Date(started + 8000).toISOString() },
  ];
}
function segment(id, turnId, started, outcome, previousTurnId) {
  const row = replyDetailsFromPage(id, { ok: true, messages: history(id, turnId, started, outcome, previousTurnId) });
  if (!row || row.type !== 'message') throw new Error('missing segment');
  return row;
}
const first = segment('reply-1', 'turn-1', start, 'yielded');
const second = segment('reply-2', 'turn-2', start + 12000, undefined, 'turn-1');
const disclosure = { open: { main: true }, toggle() {} };

function Plan({ open }) {
  const [slot, setSlot] = useState(null);
  return <div className="bot-shell" style={{ height: '100vh' }}>
    <main className="bot-main">
      <header className="bot-main-head">
        <strong style={{ fontSize: 13 }}>Peer</strong>
        <div ref={setSlot} className="bot-work-panel-header-slot" style={{ marginInlineStart: 'auto' }} />
      </header>
      {slot ? <BotWorkPanel workspaceId="bot" viewing workIndex={workIndex} messages={[]} headerTarget={slot} i18n={i18n}
        selectedMatterId={null} archiveTotal={178} widePreference={open} onWidePreference={() => {}}
        onOpenMatter={() => {}} onOpenAutomations={() => {}} onRefreshWork={async () => {}} obligationGrants={[]}
        onOpenTask={() => {}} onOpenBlocker={() => {}} onOpenCard={() => {}} onOpenGrant={() => {}} onOpenBot={() => {}}>
        <div className="bot-convo">
          <div style={{ flex: 1 }} />
          <form className="bot-composer" onSubmit={event => event.preventDefault()}>
            <textarea rows={1} aria-label="给 Peer 发消息" placeholder="给 Peer 发消息" />
          </form>
        </div>
      </BotWorkPanel> : null}
    </main>
  </div>;
}

function Trace() {
  return <div style={{ minHeight: '100vh', background: 'var(--paper-base)', padding: 24 }}>
    <ReplyDetails row={second} segments={[first, second]} workspaceId="bot" botName="Peer" workIndex={workIndex} i18n={i18n}
      disclosure={disclosure} onOpenEvidence={() => {}} onOpenWork={() => {}} />
  </div>;
}

const params = new URLSearchParams(location.search);
if (params.get('theme') === 'dark') document.documentElement.dataset.theme = 'dark';
else delete document.documentElement.dataset.theme;
const view = params.get('view') === 'trace' ? 'trace' : 'plan';
createRoot(document.getElementById('root')).render(view === 'trace' ? <Trace /> : <Plan open={params.get('open') === '1'} />);
`;

function installFixtureApi() {
  const unsubscribe = () => {};
  const matters = [3, 2, 1].map(number => ({
    matterId: 'matter-' + number,
    number,
    title: number === 3 ? '整理发布说明' : number === 2 ? '核对工作现场' : '补齐连续过程',
    status: 'in_progress',
    needsYou: false,
    revision: 1,
    briefRevision: 1,
    waitReason: null,
    cancelReason: null,
    cancelSettling: false,
    lastEffectiveChangeAt: '2026-12-07T0' + number + ':00:00Z',
  }));
  window.peerAgent = {
    async projectMatter(request) {
      if (request?.method === 'list') {
        return {
          ok: true,
          needsYou: [],
          active: matters,
          delivered: [],
          cancelled: [],
          needsYouCursor: null,
          activeCursor: null,
          deliveredCursor: null,
          cancelledCursor: null,
          activeCount: 3,
          cancelledCount: 0,
        };
      }
      return { ok: false, code: 'unused' };
    },
    async getShortcutStatus() {
      return { bindings: { toggleDrawer: { accelerator: 'CommandOrControl+Shift+P', isDefault: true } }, sendMessage: 'enter' };
    },
    onProjectMatterChanged: () => unsubscribe,
    onProjectAgentChanged: () => unsubscribe,
    onProjectAgentConversationChanged: () => unsubscribe,
    onShortcutsChanged: () => unsubscribe,
    onShortcutAction: () => unsubscribe,
  };
}

async function buildFixture(output) {
  const id = '\0item228-fixture.tsx';
  await build({
    root: desktop,
    configFile: path.join(desktop, 'vite.config.ts'),
    logLevel: 'error',
    plugins: [{
      name: 'item228-fixture',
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
  const assets = path.join(output, 'assets');
  const { readdir } = await import('node:fs/promises');
  const css = (await readdir(assets)).filter(name => name.endsWith('.css'))
    .map(name => `<link rel="stylesheet" href="./assets/${name}">`).join('');
  await writeFile(path.join(output, 'index.html'), `<!doctype html><html><head><meta charset="utf-8">${css}</head>
    <body style="margin:0"><div id="root"></div>
    <script>(${installFixtureApi.toString()})();</script>
    <script type="module" src="./fixture.js"></script></body></html>`);
}

function sha256(bytes) {
  return createHash('sha256').update(bytes).digest('hex');
}

async function measurePlan(page, expanded) {
  await page.waitForFunction(() => document.querySelector('.bot-work-panel-toggle'), null, { timeout: 15000 });
  if (expanded) {
    await page.waitForFunction(() => {
      const panel = document.querySelector('.bot-work-panel');
      return panel && panel.getAttribute('aria-hidden') === 'false' && panel.innerText.includes('任务书') && panel.innerText.includes('历史与归档');
    }, null, { timeout: 15000 });
  } else {
    await page.waitForFunction(() => document.querySelector('[data-work-badge]')?.textContent === '3', null, { timeout: 15000 });
  }
  return page.evaluate(isExpanded => {
    const capsules = document.querySelectorAll('.ws-matter-capsules').length;
    const touchBars = document.querySelectorAll('.bot-touchbar-summary, .bot-touchbar-strip').length;
    const badge = document.querySelector('[data-work-badge]');
    const badgeStyle = badge ? getComputedStyle(badge) : null;
    const header = document.querySelector('.bot-main-head');
    const panel = document.querySelector('.bot-work-panel');
    const archive = panel?.querySelector('.bot-work-panel-archive');
    const matters = panel?.querySelector('[data-work-matters]');
    const keycap = getComputedStyle(document.documentElement).getPropertyValue('--chrome-keycap-bg').trim();
    const sheet = getComputedStyle(document.documentElement).getPropertyValue('--paper-sheet').trim();
    const overflow = panel ? panel.scrollWidth - panel.clientWidth : 0;
    const color = badgeStyle?.backgroundColor ?? '';
    const channels = color.match(/rgba?\((\d+),\s*(\d+),\s*(\d+)/);
    const red = Number(channels?.[1] ?? 0);
    const green = Number(channels?.[2] ?? 0);
    const blue = Number(channels?.[3] ?? 0);
    const alarm = red > 180 && green < 80 && blue < 80 || blue > 140 && red < 80 && green < 120;
    return {
      capsules,
      touchBars,
      badgeText: badge?.textContent ?? '',
      badgeVisible: Boolean(badge && badge.getClientRects().length),
      badgeBackground: color,
      badgeColor: badgeStyle?.color ?? '',
      badgeMinWidth: badgeStyle?.minWidth ?? '',
      badgeHeight: badgeStyle?.height ?? '',
      badgeRadius: badgeStyle?.borderRadius ?? '',
      badgeWeight: badgeStyle?.fontWeight ?? '',
      badgeFontSize: badgeStyle?.fontSize ?? '',
      badgeBorder: badgeStyle ? `${badgeStyle.borderTopWidth} ${badgeStyle.borderTopStyle} ${badgeStyle.borderTopColor}` : '',
      badgeShadow: badgeStyle?.boxShadow ?? '',
      keycap,
      sheet,
      alarm,
      headerHeight: header ? getComputedStyle(header).height : '',
      toggleLabel: document.querySelector('.bot-work-panel-toggle')?.getAttribute('aria-label') ?? '',
      mattersText: matters?.innerText ?? '',
      archiveText: archive?.querySelector('summary')?.innerText ?? '',
      archiveVisible: Boolean(archive && archive.getClientRects().length),
      mattersVisible: Boolean(matters && matters.getClientRects().length),
      panelHidden: panel?.getAttribute('aria-hidden') ?? 'missing',
      overflow,
      expanded: isExpanded,
    };
  }, expanded);
}

async function measureTrace(page) {
  await page.waitForFunction(() => document.body.innerText.includes('自动续跑 · 第 2 段') && document.body.innerText.includes('全部事件'), null, { timeout: 15000 });
  return page.evaluate(() => {
    const text = document.body.innerText;
    return {
      textHasPart: text.includes('自动续跑 · 第 2 段'),
      textHasAllEvents: text.includes('全部事件'),
      textHasDsh: text.includes('DSH'),
      textHasOther: text.includes('这次回复的其他过程'),
      textHasJump: text.includes('查看过程 1'),
      partCount: document.querySelectorAll('[data-trace-part]').length,
    };
  });
}

const shots = [
  { file: '01-plan-b-expanded-paper.png', view: 'plan', theme: 'light', open: '1' },
  { file: '02-plan-b-expanded-obsidian.png', view: 'plan', theme: 'dark', open: '1' },
  { file: '03-plan-b-collapsed-paper.png', view: 'plan', theme: 'light', open: '0' },
  { file: '04-plan-b-collapsed-obsidian.png', view: 'plan', theme: 'dark', open: '0' },
  { file: '05-continuous-trace-paper.png', view: 'trace', theme: 'light', open: '0' },
  { file: '06-continuous-trace-obsidian.png', view: 'trace', theme: 'dark', open: '0' },
];

const built = await mkdtemp(path.join(tmpdir(), 'item228-'));
try {
  await buildFixture(built);
  const launcher = path.join(built, 'main.cjs');
  await writeFile(launcher, `const {app,BrowserWindow}=require('electron');
    const createWindow=require(${JSON.stringify(electronTestWindowPath)}).setupElectronFixtureWindows(app,BrowserWindow);
    app.setPath('userData',${JSON.stringify(path.join(built, 'profile'))});
    app.whenReady().then(() => createWindow({ width: 1440, height: 900, webPreferences: { sandbox: true, contextIsolation: true } })
      .loadFile(${JSON.stringify(path.join(built, 'index.html'))}));`);
  const app = await launchElectronTest({ args: [launcher], executablePath: require('electron') }, 'hidden');
  try {
    const page = await app.firstWindow();
    page.setDefaultTimeout(20000);
    await mkdir(outputDir, { recursive: true });
    const measured = [];
    for (const shot of shots) {
      const url = pathToFileURL(path.join(built, 'index.html'));
      url.search = new URLSearchParams({ view: shot.view, theme: shot.theme, open: shot.open }).toString();
      await page.goto(url.href);
      const facts = shot.view === 'trace' ? await measureTrace(page) : await measurePlan(page, shot.open === '1');
      const imagePath = path.join(outputDir, shot.file);
      await page.screenshot({ path: imagePath, animations: 'disabled' });
      const bytes = await readFile(imagePath);
      measured.push({ ...shot, facts, sha256: sha256(bytes), bytes: bytes.length });
      const problems = [];
      if (shot.view === 'plan') {
        if (facts.capsules !== 0) problems.push('matter capsules ' + facts.capsules);
        if (facts.touchBars !== 0) problems.push('touch bars ' + facts.touchBars);
        if (shot.open === '1') {
          if (facts.badgeVisible) problems.push('badge visible while expanded');
          if (!facts.mattersVisible || !facts.archiveVisible) problems.push('ledger sections hidden');
          if (facts.overflow > 1) problems.push('panel overflow ' + facts.overflow);
          if (!facts.archiveText.includes('178')) problems.push('archive count ' + facts.archiveText);
        } else {
          if (!facts.badgeVisible || facts.badgeText !== '3') problems.push('badge ' + facts.badgeText);
          if (facts.alarm) problems.push('alarm color ' + facts.badgeBackground);
          if (facts.badgeFontSize !== '9.5px' || facts.badgeMinWidth !== '15px' || facts.badgeHeight !== '15px') {
            problems.push('badge metrics ' + [facts.badgeFontSize, facts.badgeMinWidth, facts.badgeHeight].join(' '));
          }
          const keycap = facts.keycap.replace('#', '');
          const value = Number.parseInt(keycap, 16);
          const expected = `rgb(${(value >> 16) & 255}, ${(value >> 8) & 255}, ${value & 255})`;
          if (facts.badgeBackground !== expected) problems.push('badge background ' + facts.badgeBackground + ' expected ' + expected);
          if (!String(facts.badgeShadow).includes('1.5px')) problems.push('badge ring ' + facts.badgeShadow);
          if (facts.panelHidden !== 'true') problems.push('panel not collapsed');
        }
      } else if (!facts.textHasPart || !facts.textHasAllEvents || facts.textHasDsh || facts.textHasOther || facts.textHasJump) {
        problems.push(JSON.stringify(facts));
      }
      if (problems.length) throw new Error(shot.file + ': ' + problems.join('; ') + ' ' + JSON.stringify(facts));
    }
    const lines = [
      '# Item #228 visual evidence',
      '',
      'Captured from production renderer components in a hidden, unfocused Electron window. The profile is a temporary directory, so this does not touch the owner’s live app data. The work panel and reply-process views are the real components, mounted with a three-matter list and a two-slice yielded reply.',
      '',
      '## DOM assertions',
      '',
    ];
    for (const row of measured) {
      lines.push(`### ${row.file}`, '', `- SHA-256: \`${row.sha256}\``, `- bytes: ${row.bytes}`, '```json', JSON.stringify(row.facts, null, 2), '```', '');
    }
    await writeFile(path.join(outputDir, 'evidence.md'), lines.join('\n'));
    console.log(path.join(outputDir, 'evidence.md'));
  } finally {
    await app.close();
  }
} finally {
  await rm(built, { recursive: true, force: true });
}
