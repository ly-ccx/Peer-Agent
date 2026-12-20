import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { mkdtemp, mkdir, readdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { build, transformWithEsbuild } from 'vite';
import { electronTestWindowPath, launchElectronTest } from './electron-test-launch.mjs';

const desktop = fileURLToPath(new URL('..', import.meta.url));
const require = createRequire(new URL('../package.json', import.meta.url));
const output = path.resolve(process.env.PEER_CAPTURE_OUT || path.join(tmpdir(), 'item-374-capture'));
const fixture = `
import { useState } from 'react';
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { BotMessageList } from './renderer/src/project-agent/conversation/BotMessageList.tsx';
import { MatterDetailView } from './renderer/src/project-agent/matter/MatterDetailView.tsx';
import { MatterFailureReceipt } from './renderer/src/project-agent/matter/MatterFailureReceipt.tsx';
import { normalizeBotMessage } from './renderer/src/project-agent/state/botConversationState.ts';
import './renderer/src/styles.css';
import './renderer/src/project-agent/styles/bot-work-panel.css';
import './renderer/src/project-agent/styles/bot-conversation.css';
import './renderer/src/project-agent/styles/bot-matter.css';

const params = new URLSearchParams(location.search);
const scene = params.get('scene');
document.documentElement.dataset.theme = params.get('theme') === 'obsidian' ? 'dark' : 'light';
document.documentElement.dataset.palette = 'frost';
const i18n = createI18n('zh-CN');
const at = '2026-12-11T05:56:55.251Z';
const noop = () => {};
const workIndex = { byId:new Map(), groups:[] };
const diagnostic = scene === 'unknown'
  ? { state:'unknown', hostStatus:'awaiting_outcome', failureStage:'outcome_unknown', failureCode:'execution_outcome_unknown' }
  : scene === 'legacy'
    ? { state:'settled', hostStatus:'failed' }
    : { state:'settled', hostStatus:'failed', failureStage:'preflight', failureCode:'runtime_checkout_unverified',
        failureReasonCode:'parent_conversation_owner_mismatch' };
const matter = {
  matterId:'item-374-fixture', number:10, title:'回复详情筛选行修复',
  goal:'修复无可用子筛选时的筛选行。',
  doneMeans:[{ id:'fixture', status:'open', text:'仅在至少一个子筛选可用时展示筛选行。' }],
  status:'pending', lifecycleState:'waiting_input', latestRunHostStatus:diagnostic.hostStatus,
  needsYou:false, revision:3, briefRevision:1, cancelSettling:false,
  lastEffectiveChangeAt:at, origin:{kind:'bot_chat'}, deliveryHistory:[], latestSeq:0,
  specArtifact:{ kind:'spec', relativePath:'spec.md', version:1, bytes:12, sha256:'fixture', createdAt:at },
};
const run = {
  ...diagnostic, sessionId:'fixture-run', role:'worker', followUpEpoch:0,
  engine:'antigravity_acp', git:{ isolation:'worktree' },
};
const read = { value:{ matter, activities:[], runs:[run], nextActivitySeq:null, nextRunOffset:null },
  messages:[], reload:async () => {}, loadActivities:async () => {}, loadRuns:async () => {} };
const message = normalizeBotMessage({ id:'fixture-receipt', kind:'system_card', role:'assistant', createdAt:at,
  cards:[{ ...diagnostic, cardId:'fixture-card', kind:'matter_run_failure', matterId:matter.matterId,
    number:matter.number, title:matter.title, transition:scene === 'unknown' ? 'outcome_unknown' : 'failed' }] });

function Frame() {
  const [target, setTarget] = useState(scene === 'preflight' ? null : matter);
  return <main data-capture-target={target?.matterId} style={{
    display:'grid', gridTemplateColumns:'minmax(0, 1fr) 444px', gap:20, padding:20,
    height:'100vh', background:'var(--chrome-canvas)', color:'var(--graphite-base)',
  }}>
    <section aria-label="peer-dev" style={{
      minWidth:0, background:'var(--paper-base)', padding:16, borderRadius:'var(--ui-radius-panel)',
    }}>
      <h2>peer-dev</h2><p>已派发到独立工作树。</p>
      {scene === 'readonly' ? <div className="bot-convo">
        <BotMessageList workspaceId="fixture" workIndex={workIndex}
          avatar={{kind:'generated', shape:'circle', color:'neutral'}} label="peer-dev" avatarMood="idle"
          rows={[{type:'message', message}]} ready locateMessage={async () => false}
          highlightedId={null} i18n={i18n} onJump={noop} onRetry={noop} onLocateSession={noop} />
      </div> : <MatterFailureReceipt receipt={message.cards[0].matterRunFailure} i18n={i18n} onOpen={setTarget} />}
    </section>
    {target && <aside style={{ display:'flex', minHeight:0, flexDirection:'column', borderRadius:'var(--ui-radius-panel)', overflow:'hidden' }}>
      <MatterDetailView workspaceId="fixture" matterId={target.matterId} read={read} hidden={false}
        workIndex={workIndex} i18n={i18n} isZh={true} botName="peer-dev"
        onRun={noop} onEvidence={noop} />
    </aside>}
  </main>;
}
createRoot(document.getElementById('root')).render(<Frame />);
`;

const temporary = await mkdtemp(path.join(tmpdir(), 'peer374-capture-'));
const pageErrors = [];
const consoleErrors = [];
let app;
try {
  const id = '\0peer-item-374.tsx';
  await build({
    root: desktop,
    configFile: path.join(desktop, 'vite.config.ts'),
    logLevel: 'error',
    plugins: [{
      name: 'peer-item-374-fixture',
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
      outDir: temporary,
      emptyOutDir: true,
      cssCodeSplit: false,
      rollupOptions: { input: id, output: { entryFileNames: 'fixture.js' } },
    },
  });
  const links = (await readdir(path.join(temporary, 'assets'))).filter(name => name.endsWith('.css'))
    .map(name => `<link rel="stylesheet" href="./assets/${name}">`).join('');
  await writeFile(path.join(temporary, 'bootstrap.js'), `
window.peerAgent = {
  projectMatter: async () => ({ ok:true, events:[], latestSeq:0 }),
  projectAgentListApprovals: async () => ({ok:true, directCards:[]}),
  onProjectAgentChanged: () => () => {}, onProjectAgentConversationChanged: () => () => {},
  onProjectMatterChanged: () => () => {}, onRuntimeEvent: () => () => {},
};`);
  await writeFile(path.join(temporary, 'index.html'), `<!doctype html><html lang="zh-CN"><meta charset="utf-8">${links}
    <body><div id="root"></div><script src="./bootstrap.js"></script><script type="module" src="./fixture.js"></script></body></html>`);
  const launcher = path.join(temporary, 'main.cjs');
  await writeFile(launcher, `const {app,BrowserWindow}=require('electron');
    const create = require(${JSON.stringify(electronTestWindowPath)}).setupElectronFixtureWindows(app,BrowserWindow);
    app.setPath('userData', ${JSON.stringify(path.join(temporary, 'profile'))});
    app.whenReady().then(() => create({
      width: 1024, height: 780, show: false, focusable: false,
      webPreferences: { sandbox: true, contextIsolation: true },
    }).loadFile(${JSON.stringify(path.join(temporary, 'index.html'))}, {query:{scene:'legacy'}}));`);
  app = await launchElectronTest({
    args: [launcher],
    executablePath: require('electron'),
    env: { ...process.env, PEER_ELECTRON_SHOW_WINDOW: '0', PEER_AGENT_HOME: path.join(temporary, 'data') },
  }, 'hidden');
  const page = await app.firstWindow();
  page.on('pageerror', error => pageErrors.push(String(error)));
  page.on('console', message => { if (message.type() === 'error') consoleErrors.push(message.text()); });
  await mkdir(output, { recursive: true });

  const snapshots = [];
  for (const [scene, theme] of [
    ['preflight', 'paper'], ['preflight', 'obsidian'], ['unknown', 'paper'], ['legacy', 'paper'], ['readonly', 'paper'],
  ]) {
    const url = new URL(page.url());
    url.search = new URLSearchParams({ scene, theme });
    await page.goto(url.href);
    const card = page.locator('.matter-failure-receipt');
    await card.waitFor();
    const button = card.getByRole('button', { name: /查看任务书 #10/ });
    let focusRing = null;
    let typography = null;
    if (scene === 'readonly') {
      assert.equal(await card.getByRole('button').count(), 0);
      assert.equal(await card.locator('.matter-callout-desc').last().innerText(), '#10 · 回复详情筛选行修复');
      assert.match(await card.innerText(), /执行启动失败.*派发会话归属校验未通过/s);
    } else {
      typography = await button.evaluate(element => ({
        buttonFontSize: parseFloat(getComputedStyle(element).fontSize),
        titleFontSize: parseFloat(getComputedStyle(element.closest('article').querySelector('strong')).fontSize),
      }));
      assert.ok(typography.buttonFontSize <= typography.titleFontSize, JSON.stringify(typography));
      assert.ok(typography.buttonFontSize <= 12.5, JSON.stringify(typography));
    }
    if (scene === 'preflight') {
      assert.equal(await page.locator('.matter-detail').count(), 0);
      await page.keyboard.press('Tab');
      focusRing = await button.evaluate(element => {
        const style = getComputedStyle(element);
        const tokenColor = document.createElement('span').style;
        tokenColor.color = style.getPropertyValue('--ui-focus-color');
        return {
          focusVisible: element.matches(':focus-visible'),
          outlineStyle: style.outlineStyle,
          outlineWidth: style.outlineWidth,
          outlineColor: style.outlineColor,
          outlineOffset: style.outlineOffset,
          radius: style.borderRadius,
          usesFocusColor: style.outlineColor === tokenColor.color,
        };
      });
      assert.equal(focusRing.focusVisible, true);
      assert.equal(focusRing.outlineStyle, 'solid');
      assert.equal(focusRing.outlineWidth, '2px');
      assert.equal(focusRing.outlineOffset, '2px');
      assert.equal(focusRing.radius, '3px');
      assert.equal(focusRing.usesFocusColor, true);
      await button.click();
      await page.mouse.move(2, 2);
      await button.blur();
      assert.equal(await button.evaluate(element => element.matches(':hover, :focus-visible')), false);
      assert.equal(await button.evaluate(element => getComputedStyle(element).textDecorationLine), 'none');
    }
    const alert = page.locator('.matter-detail .matter-callout-card.is-stalled');
    await alert.waitFor();
    const facts = await app.evaluate(({ BrowserWindow }) => ({
      windowVisible: BrowserWindow.getAllWindows().some(win => win.isVisible()),
      windowFocused: BrowserWindow.getAllWindows().some(win => win.isFocused()),
    }));
    assert.deepEqual(facts, { windowVisible: false, windowFocused: false });
    const title = await alert.locator('.matter-callout-title').innerText();
    const reason = await alert.locator('.matter-callout-desc').innerText();
    const link = await alert.getByRole('button', { name: /执行记录 #1.*查看现场/ }).count();
    assert.equal(link, 1);
    assert.equal(await page.locator('[data-capture-target]').getAttribute('data-capture-target'), 'item-374-fixture');
    if (scene === 'preflight' || scene === 'readonly') {
      assert.equal(title, '执行启动失败');
      assert.match(reason, /派发会话归属校验未通过.*runtime_checkout_unverified/);
      assert.match(await card.innerText(), /执行启动失败.*派发会话归属校验未通过/s);
      assert.doesNotMatch(await alert.innerText(), /上次执行在确认完成前中断/);
    } else if (scene === 'unknown') {
      assert.equal(title, '上次执行在确认完成前中断');
    } else {
      assert.equal(title, '上次执行失败');
      assert.doesNotMatch(reason, /undefined|\(\)/);
    }
    const name = scene === 'preflight' ? `item-374-preflight-failure-${theme}.png` : 'item-374-unknown-outcome-paper.png';
    const screenshot = scene === 'legacy' || scene === 'readonly' ? null : path.join(output, name);
    if (screenshot) await page.screenshot({ path: screenshot, animations: 'disabled' });
    snapshots.push({
      scene, theme, ...facts, title, reason, runLink: link === 1,
      receiptOpensMatter: scene === 'preflight', readOnlyReceipt: scene === 'readonly',
      ...typography, focusRing, screenshot,
    });
  }
  assert.deepEqual(pageErrors, []);
  assert.deepEqual(consoleErrors, []);
  await writeFile(path.join(output, 'item-374-visual-report.json'), JSON.stringify({
    candidateHead: execFileSync('git', ['rev-parse', 'HEAD'], { cwd: desktop, encoding: 'utf8' }).trim(),
    windowVisible: false, windowFocused: false, pageErrors, consoleErrors, snapshots,
  }, null, 2) + '\n');
} finally {
  await app?.close();
  await rm(temporary, { force: true, recursive: true });
}
