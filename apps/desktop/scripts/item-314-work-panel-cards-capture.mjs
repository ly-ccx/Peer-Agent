// Hidden, unfocused Electron capture for the work-panel Frost v2 paper cards.
// Production BotWorkPanel. No desktop popup. Output directory comes from PEER_CAPTURE_OUT.
import { mkdir, mkdtemp, readdir, rm, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { createRequire } from 'node:module';
import { build, transformWithEsbuild } from 'vite';
import { electronTestWindowPath, launchElectronTest } from './electron-test-launch.mjs';

const desktop = fileURLToPath(new URL('..', import.meta.url));
const require = createRequire(new URL('../package.json', import.meta.url));
const outputDir = process.env.PEER_CAPTURE_OUT || path.join(os.tmpdir(), 'item-314-work-panel-cards');

function installApi() {
  const scene = () => new URLSearchParams(location.search).get('scene') || 'single';
  document.documentElement.dataset.theme = new URLSearchParams(location.search).get('theme') === 'dark' ? 'dark' : 'light';
  const matter = (matterId, number, title, status, extra) => ({
    matterId, number, title, status, needsYou: false, revision: 1, briefRevision: 1,
    waitReason: null, cancelReason: null, cancelSettling: false, pendingDecision: false, runCount: 1, ...extra,
  });
  const review = matter('m4', 4, '设置页 A 纸面卡片方案铺满全部页面', 'pending', {
    lastEffectiveChangeAt: '2026-12-09T11:49:00.000Z', latestRunHostStatus: 'result_ready', lifecycleState: 'in_review', waitingOn: 'parent_bot',
  });
  const running = matter('m5', 5, '核验三端 L2 CI 回归与签名回执', 'in_progress', {
    lastEffectiveChangeAt: '2026-12-09T11:20:00.000Z', latestRunHostStatus: 'running', lifecycleState: 'working',
  });
  const decision = matter('m6', 6, '审查 ACP 引擎默认探测超时策略', 'pending', {
    lastEffectiveChangeAt: '2026-12-09T10:40:00.000Z', needsYou: true, runCount: 0, latestRunHostStatus: null,
    lifecycleState: 'waiting_input', waitingOn: 'owner',
  });
  const done = matter('m3', 3, '清理 PR #592 主 CI 6 个回归桶', 'delivered', {
    lastEffectiveChangeAt: '2026-12-09T09:49:00.000Z', lifecycleState: 'done', latestRunHostStatus: 'accepted',
  });
  const cancelled = matter('m2', 2, 'OpenAI gpt-6.2-sol 400 诊断与路由', 'cancelled', {
    lastEffectiveChangeAt: '2026-12-09T08:05:00.000Z', lifecycleState: 'cancelled', latestRunHostStatus: null,
  });
  window.__matterList = () => {
    const name = scene();
    const active = name === 'empty' ? [] : name === 'multi' ? [review, running] : [review];
    const needsYou = name === 'multi' ? [decision] : [];
    const delivered = name === 'multi' ? [done] : [];
    const cancelledRows = name === 'multi' ? [cancelled] : [];
    return {
      ok: true, needsYou, active, delivered, cancelled: cancelledRows,
      activeCount: active.length + needsYou.length, cancelledCount: cancelledRows.length,
      needsYouCursor: null, activeCursor: null, deliveredCursor: name === 'multi' ? 'more' : null, cancelledCursor: null,
    };
  };
  window.peerAgent = new Proxy({}, {
    get(_target, prop) {
      if (prop === 'projectMatter') return request => request?.method === 'list' ? Promise.resolve(window.__matterList()) : Promise.resolve({ ok: true });
      if (prop === 'getShortcutStatus') return async () => { throw new Error('fixture shortcuts'); };
      if (typeof prop === 'string' && prop.startsWith('on')) return () => () => {};
      return async () => ({ ok: true });
    },
  });
}

const fixture = `
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { BotWorkPanel } from './renderer/src/project-agent/conversation/BotWorkPanel.tsx';
import { indexBotWork } from './renderer/src/project-agent/state/botWorkState.ts';
import './renderer/src/styles.css';
import './renderer/src/project-agent/styles/bot-list.css';

const i18n = createI18n('zh-CN');
const workIndex = indexBotWork([], true);
document.documentElement.dataset.theme = new URLSearchParams(location.search).get('theme') === 'dark' ? 'dark' : 'light';
document.documentElement.style.height = '100%';
document.body.style.height = '100%';
document.body.style.margin = '0';

function Panel() {
  return <div className="bot-shell">
    <main className="bot-main">
      <header className="bot-main-head"><h1 style={{ margin: 0, fontSize: 13, fontWeight: 620 }}>Peer</h1></header>
      <BotWorkPanel workspaceId="desktop" viewing widePreference archiveTotal={179} workIndex={workIndex} messages={[]}
        headerTarget={null} i18n={i18n} selectedMatterId={null} obligationGrants={[]}
        onOpenMatter={() => {}} onOpenDocuments={() => {}} onOpenAutomations={() => {}} onRefreshWork={async () => {}}
        onOpenTask={() => {}} onOpenBlocker={() => {}} onOpenCard={() => {}} onOpenGrant={() => {}} onOpenBot={() => {}}>
        <div className="bot-convo" />
      </BotWorkPanel>
    </main>
  </div>;
}

createRoot(document.getElementById('root')).render(<Panel />);
`;

function measureWorkPanel() {
  const panel = document.querySelector('.bot-work-panel');
  const head = panel.querySelector('.bot-work-panel-head');
  const scroll = panel.querySelector('.bot-work-panel-scroll');
  const cards = {
    matters: panel.querySelector('[data-work-matters]'),
    workbench: panel.querySelector('.bot-work-panel-foundation'),
    archive: panel.querySelector('.bot-work-panel-archive'),
  };
  const paint = value => {
    const probe = document.createElement('div');
    probe.style.cssText = 'position:absolute;left:-9999px;background:' + value;
    document.body.append(probe);
    const color = getComputedStyle(probe).backgroundColor;
    probe.remove();
    return color;
  };
  const sides = node => {
    const style = getComputedStyle(node);
    return ['Top', 'Right', 'Bottom', 'Left'].filter(side => {
      const width = Number.parseFloat(style['border' + side + 'Width']);
      const color = style['border' + side + 'Color'];
      return width > 0 && color !== 'transparent' && color !== 'rgba(0, 0, 0, 0)';
    });
  };
  const cardFacts = Object.fromEntries(Object.entries(cards).map(([name, node]) => {
    const style = getComputedStyle(node);
    return [name, {
      background: style.backgroundColor,
      borderTopWidth: style.borderTopWidth,
      borderRightWidth: style.borderRightWidth,
      borderBottomWidth: style.borderBottomWidth,
      borderLeftWidth: style.borderLeftWidth,
    }];
  }));
  const cardNodes = new Set(Object.values(cards));
  const inner = [...scroll.querySelectorAll('*')].filter(node => !cardNodes.has(node) && sides(node).length >= 2);
  const archive = cards.archive;
  const archiveItems = [...archive.querySelectorAll('.bot-work-panel-row')];
  const overflows = [document.documentElement, panel, scroll].map(node => node.scrollWidth - node.clientWidth);
  return {
    panelHeaderHeight: Math.round(head.getBoundingClientRect().height),
    horizontalOverflow: Math.max(...overflows),
    panelBackground: getComputedStyle(panel).backgroundColor,
    sheet: paint('var(--paper-sheet)'),
    raised: paint('var(--paper-raised)'),
    cards: cardFacts,
    innerRowBorderCount: inner.length,
    innerRowSamples: inner.slice(0, 6).map(node => ({ className: node.className, sides: sides(node) })),
    hasRawUnicodeArrows: /[>→‹›]/.test(panel.innerText),
    archiveOpen: archive.open,
    archiveItemCount: archiveItems.length,
    archiveItemsInsideCard: archiveItems.every(node => node.closest('.bot-work-panel-archive') === archive),
  };
}

function sceneProblems(sample, expanded) {
  const problems = [];
  if (sample.panelHeaderHeight !== 48) problems.push('header ' + sample.panelHeaderHeight);
  if (sample.horizontalOverflow !== 0) problems.push('overflow ' + sample.horizontalOverflow);
  if (sample.panelBackground !== sample.sheet) problems.push('panel background ' + sample.panelBackground);
  if (sample.sheet === sample.raised) problems.push('sheet equals raised');
  for (const [name, card] of Object.entries(sample.cards)) {
    if (!card) { problems.push(name + ' missing'); continue; }
    if (card.background !== sample.raised || card.background === sample.sheet) problems.push(name + ' fill ' + card.background);
    for (const side of ['borderTopWidth', 'borderRightWidth', 'borderBottomWidth', 'borderLeftWidth']) {
      if (card[side] !== '1px') problems.push(name + ' ' + side + ' ' + card[side]);
    }
  }
  if (sample.innerRowBorderCount !== 0) problems.push('inner borders ' + JSON.stringify(sample.innerRowSamples));
  if (sample.hasRawUnicodeArrows) problems.push('raw arrows');
  if (expanded) {
    if (!sample.archiveOpen || sample.archiveItemCount < 1 || !sample.archiveItemsInsideCard) problems.push('archive expand ' + JSON.stringify({
      archiveOpen: sample.archiveOpen, archiveItemCount: sample.archiveItemCount, archiveItemsInsideCard: sample.archiveItemsInsideCard,
    }));
  } else if (sample.archiveOpen) problems.push('archive opened early');
  return problems;
}

async function buildFixture(output) {
  const id = '\0peer-item-314-fixture.tsx';
  await build({
    root: desktop, configFile: path.join(desktop, 'vite.config.ts'), logLevel: 'error',
    plugins: [{ name: 'peer-item-314-fixture', enforce: 'pre',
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
    <style>html,body,#root,.bot-shell,.bot-main{height:100%;width:100%;margin:0}</style>
    <body><div id="root"></div><script>(${installApi.toString()})();</script><script type="module" src="./fixture.js"></script></body></html>`);
}

const built = await mkdtemp(path.join(os.tmpdir(), 'item314-'));
const pageErrors = [];
const consoleErrors = [];
const scenes = {};
try {
  await buildFixture(built);
  const launcher = path.join(built, 'main.cjs');
  await writeFile(launcher, `const {app,BrowserWindow}=require('electron');
    const createWindow=require(${JSON.stringify(electronTestWindowPath)}).setupElectronFixtureWindows(app,BrowserWindow);
    app.setPath('userData',${JSON.stringify(path.join(built, 'profile'))});
    app.whenReady().then(() => createWindow({ width: 1280, height: 900, webPreferences: { sandbox: true, contextIsolation: true } })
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
      await page.locator('.bot-work-panel').waitFor();
      await page.locator('.bot-work-panel').getByRole('heading', { name: '任务书', exact: true }).waitFor();
      await page.waitForFunction(() => getComputedStyle(document.querySelector('.bot-work-panel')).opacity === '1');
      if (scene === 'empty') await page.getByText('当前没有活跃任务书').waitFor();
      else await page.locator('[data-work-matters] .bot-work-panel-row').first().waitFor();
      await page.evaluate(() => document.fonts.ready);
    };
    const shoot = async (name, theme, scene, expanded = false) => {
      await open(theme, scene);
      if (expanded) {
        await page.locator('.bot-work-panel-archive > summary').click();
        await page.locator('.bot-work-panel-archive[open] .bot-work-panel-row').first().waitFor();
        await page.locator('.bot-work-panel-heading').hover();
      }
      const sample = await page.evaluate(measureWorkPanel);
      scenes[name] = sample;
      await page.locator('.bot-work-panel').screenshot({ path: path.join(outputDir, name), animations: 'disabled' });
      return sceneProblems(sample, expanded);
    };
    const problems = [
      ...await shoot('01-work-panel-obsidian.png', 'dark', 'single'),
      ...await shoot('02-work-panel-paper.png', 'light', 'single'),
      ...await shoot('03-work-panel-archive-expanded-obsidian.png', 'dark', 'multi', true),
      ...await shoot('04-work-panel-empty-paper.png', 'light', 'empty'),
    ];
    const windowState = await app.evaluate(({ BrowserWindow }) => {
      const win = BrowserWindow.getAllWindows()[0];
      return { windowVisible: win.isVisible(), windowFocused: win.isFocused() };
    });
    const lead = scenes['01-work-panel-obsidian.png'];
    const report = {
      windowVisible: windowState.windowVisible,
      windowFocused: windowState.windowFocused,
      pageErrors,
      consoleErrors,
      panelHeaderHeight: lead.panelHeaderHeight,
      horizontalOverflow: lead.horizontalOverflow,
      innerRowBorderCount: lead.innerRowBorderCount,
      hasRawUnicodeArrows: lead.hasRawUnicodeArrows,
      cardsUseRaisedPaper: Object.values(lead.cards).every(card => card.background === lead.raised && card.background !== lead.sheet
        && card.borderTopWidth === '1px' && card.borderBottomWidth === '1px'),
      archiveExpandedItemsInsideCard: scenes['03-work-panel-archive-expanded-obsidian.png'].archiveOpen
        && scenes['03-work-panel-archive-expanded-obsidian.png'].archiveItemsInsideCard,
      scenes,
    };
    await writeFile(path.join(outputDir, 'report.json'), JSON.stringify(report, null, 2));
    if (windowState.windowVisible !== false || windowState.windowFocused !== false) problems.push('window visible or focused');
    if (pageErrors.length || consoleErrors.length) problems.push('errors ' + JSON.stringify({ pageErrors, consoleErrors }));
    if (!report.cardsUseRaisedPaper || !report.archiveExpandedItemsInsideCard) problems.push('card contract');
    if (problems.length) throw new Error(problems.join('; '));
    console.log(JSON.stringify({ outputDir, windowVisible: report.windowVisible, windowFocused: report.windowFocused, panelHeaderHeight: report.panelHeaderHeight, horizontalOverflow: report.horizontalOverflow }, null, 2));
  } finally {
    await app.close();
  }
} finally {
  await rm(built, { recursive: true, force: true });
}
