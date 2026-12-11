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
const output = path.resolve(process.env.PEER_CAPTURE_OUT || path.join(tmpdir(), 'item-376-capture'));
const at = '2026-12-11T07:45:33.653Z';
const brief = 'Continue from the stored Matter files.\n' + JSON.stringify({
  spec: { relativePath: 'spec.md', sha256: '0e5dcdff2030541b32838859c4a6a6716ed12529aa48ed3dbc7bbf8f798baa9f' },
  path: '/workspace/' + 'no-break-segment'.repeat(8) + '/report.md',
}) + '\nVerify the report. END';
const fixture = `
import { useState } from 'react';
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { BotRow } from './renderer/src/project-agent/BotRow.tsx';
import { TaskWorkspaceView } from './renderer/src/project-agent/task-workspace/TaskWorkspaceView.tsx';
import { readDrawerSession } from './renderer/src/project-agent/state/drawerState.ts';
import './renderer/src/styles.css';
import './renderer/src/project-agent/styles/bot-list.css';
import './renderer/src/project-agent/styles/bot-conversation.css';
import './renderer/src/project-agent/styles/bot-work-panel.css';
import './renderer/src/project-agent/styles/bot-matter.css';

const params = new URLSearchParams(location.search);
const scene = params.get('scene') || 'preflight';
const i18n = createI18n(params.get('locale') || 'zh-CN');
const isZh = i18n.locale.startsWith('zh');
document.documentElement.dataset.theme = params.get('theme') === 'obsidian' ? 'dark' : 'light';
document.documentElement.dataset.palette = 'frost';
const profile = { workspaceId: 'fixture', displayName: 'peer-dev', avatar: { kind: 'generated', shape: 'circle', color: 'neutral' } };
const diagnostic = scene === 'unknown'
  ? { failureStage:'outcome_unknown', failureCode:'execution_outcome_unknown' }
  : scene === 'legacy'
    ? { failureCode:'legacy_worker_failure' }
    : { failureStage:'preflight', failureReasonCode:'lease_changed', failureCode:'runtime_checkout_unverified' };
const state = scene === 'unknown' ? 'awaiting_outcome' : 'failed';
const run = { ...diagnostic, sessionId:'fixture-run', followUpEpoch:0, state:scene === 'unknown' ? 'unknown' : 'settled', hostStatus:state,
  executionMode:'write', role:'worker', git:{isolation:'worktree',repo:'Peer-Agent',baseBranch:'rc-55-train',baseSha:'fd7ac6029bbf2d236612b364ee4a2610903ee0c5',taskBranch:'task/reply-filter'} };
const title = isZh ? '回复详情筛选行修复' : 'Repair the reply detail filter';
const item = { workspaceId:'fixture', profile, state:{ needsYou:0, unread:1, running:0 }, lastActiveAt:${JSON.stringify(at)},
  preview:'Execution failed to start · #10', lastPreviewCard:{
    kind:'matter_run_failure', number:10, title, transition:scene === 'unknown' ? 'outcome_unknown' : 'failed', ...diagnostic,
  } };
const session = readDrawerSession({
  sessionId:'fixture-run', planId:'fixture-plan', followUpEpoch:0, title, status:state, conversationId:'fixture-worker',
  report:{ taskBrief:'Verify the report', failure:{ code: diagnostic.failureCode, ...(scene === 'legacy' ? { message:'Legacy host diagnostic' } : {}) } },
});
function Frame() {
  const [tab,setTab] = useState(null);
  return <main style={{display:'grid',gridTemplateColumns:'minmax(136px, 19%) minmax(0,1fr)', height:'100vh',background:'var(--paper-base)'}}>
    <aside className="bot-group" style={{background:'var(--paper-sheet)',padding:12,minWidth:0}}>
      <BotRow item={item} i18n={i18n} timeLabel="15:45" highlighted opened onOpen={() => {}}/>
    </aside>
    <TaskWorkspaceView workspaceId="fixture" workspacePath="/workspace" matterId="fixture-matter" sessionId={session.sessionId}
      title={title} titleId="fixture-title" session={session} matterRun={scene === 'legacy' ? undefined : run}
      profile={profile} models={[]} i18n={i18n} isZh={isZh} inspectorId="fixture-inspector" inspectorTab={tab}
      taskReport={{ detail:session, state:'ready', refresh:() => {} }} context={null}
      onOpenInspectorTab={setTab} onCloseInspector={() => setTab(null)} onRefreshSessions={async () => {}}/>
  </main>;
}
createRoot(document.getElementById('root')).render(<Frame />);
`;

const temporary = await mkdtemp(path.join(tmpdir(), 'peer376-capture-'));
const pageErrors = [];
const consoleErrors = [];
let app;
try {
  const id = '\0peer-item-376.tsx';
  await build({
    root: desktop, configFile: path.join(desktop, 'vite.config.ts'), logLevel: 'error',
    plugins: [{
      name: 'peer-item-376-fixture', enforce: 'pre',
      resolveId(specifier, importer) {
        if (specifier === id) return id;
        if (importer === id && specifier.startsWith('./')) return path.resolve(desktop, specifier);
      },
      load(specifier) {
        if (specifier === id) return transformWithEsbuild(fixture, id, { loader: 'tsx', jsx: 'automatic' });
      },
    }],
    build: { outDir: temporary, emptyOutDir: true, cssCodeSplit:false,
      rollupOptions:{ input:id, output:{ entryFileNames:'fixture.js' } } },
  });
  const links = (await readdir(path.join(temporary, 'assets'))).filter(name => name.endsWith('.css'))
    .map(name => `<link rel="stylesheet" href="./assets/${name}">`).join('');
  await writeFile(path.join(temporary, 'bootstrap.js'), `
window.peerAgent = {
  conversationsGet: async () => ({ meta:{mode:'chat'}, window:[
    {id:'long-worker-brief',role:'user',createdAt:${JSON.stringify(at)},content:${JSON.stringify(brief)}},
  ] }),
  projectAgentReadAccessPolicy: async () => ({ok:true, policy:{accessLevel:'full_local',revision:1,workspaceId:'fixture',conversationId:'fixture-worker'}}),
  projectAgentListApprovals: async () => ({ok:true, approvals:[]}),
  projectAgentReadCoordinationLog: async () => ({ok:true, events:[]}),
  onProjectAgentChanged: () => () => {}, onProjectAgentConversationChanged: () => () => {},
  onProjectMatterChanged: () => () => {}, onRuntimeEvent: () => () => {},
};`);
  await writeFile(path.join(temporary, 'index.html'), `<!doctype html><html><meta charset="utf-8">${links}
  <body><div id="root"></div><script src="./bootstrap.js"></script><script type="module" src="./fixture.js"></script></body></html>`);
  const launcher = path.join(temporary, 'main.cjs');
  await writeFile(launcher, `const {app,BrowserWindow}=require('electron');
    const create = require(${JSON.stringify(electronTestWindowPath)}).setupElectronFixtureWindows(app,BrowserWindow);
    app.setPath('userData', ${JSON.stringify(path.join(temporary, 'profile'))});
    app.whenReady().then(() => create({ width:1360, height:880, show:false, focusable:false,
      webPreferences:{ sandbox:true, contextIsolation:true },
    }).loadFile(${JSON.stringify(path.join(temporary, 'index.html'))}));`);
  app = await launchElectronTest({
    args:[launcher], executablePath:require('electron'),
    env:{...process.env, PEER_ELECTRON_SHOW_WINDOW:'0', PEER_AGENT_HOME:path.join(temporary,'data')},
  }, 'hidden');
  const page = await app.firstWindow();
  page.on('pageerror', error => pageErrors.push(String(error)));
  page.on('console', message => { if (message.type() === 'error') consoleErrors.push(message.text()); });
  await mkdir(output, { recursive:true });

  const snapshots = [];
  for (const theme of ['paper','obsidian']) {
    for (const [locale, scene, width] of [
      ['zh-CN','preflight',1360], ['en-US','preflight',630], ['zh-CN','unknown',630], ['en-US','legacy',1360],
    ]) {
      const url = new URL(page.url());
      url.search = new URLSearchParams({ theme, locale, scene });
      await page.setViewportSize({width,height:880});
      await page.goto(url.href);
      const message = page.locator('[data-msg-id="long-worker-brief"] .chat-msg-text');
      await message.waitFor();
      await page.evaluate(() => document.fonts.ready);
      const geometry = await message.evaluate(element => {
        const end = document.createRange();
        const last = element.lastChild;
        end.setStart(last, last.length - 1);
        end.setEnd(last, last.length);
        const final = end.getBoundingClientRect();
        const thread = element.closest('.chat-thread').getBoundingClientRect();
        const body = element.getBoundingClientRect();
        const selected = document.createRange();
        selected.selectNodeContents(element);
        const selection = window.getSelection();
        selection.removeAllRanges();
        selection.addRange(selected);
        // The read-only viewer uses native text selection. Round-trip the selected
        // payload through a local text field without touching the OS clipboard.
        const copy = document.createElement('textarea');
        copy.value = selection.toString();
        selection.removeAllRanges();
        return { scrollWidth:element.scrollWidth, clientWidth:element.clientWidth,
          lastCharacterVisible:final.right <= Math.min(thread.right, body.right) + 1 && final.left >= body.left
            && final.bottom <= thread.bottom + 1 && final.top >= thread.top,
          selectedText:copy.value, wrap:getComputedStyle(element).overflowWrap };
      });
      const { selectedText, ...dimensions } = geometry;
      assert.equal(selectedText, brief);
      assert.ok(geometry.scrollWidth <= geometry.clientWidth, JSON.stringify(dimensions));
      assert.ok(geometry.lastCharacterVisible, JSON.stringify(dimensions));
      const status = page.locator('.bot-task-notice[data-tone="danger"]');
      const banner = await status.innerText();
      const preview = await page.locator('.bot-row-preview').innerText();
      assert.match(preview, /#10/);
      assert.doesNotMatch(preview, /还没有消息|No messages yet/);
      assert.equal(await page.locator('.bot-row-time').innerText(), '15:45');
      assert.equal(await page.locator('.bot-unread').count(), 1);
      await status.locator('button').click();
      const details = page.locator('.bot-inspector-brief-text').first();
      await details.waitFor();
      const reason = await details.locator('..').innerText();
      assert.ok(await status.locator('.bot-task-notice-text').evaluate(el => el.scrollWidth <= el.clientWidth));
      await page.locator('#fixture-inspector details').first().locator('summary').click();
      for (const text of [banner,reason]) {
        if (scene === 'preflight') {
          assert.match(text, locale === 'zh-CN' ? /执行启动失败.*宿主执行租约已过期或发生变化/s
            : /Execution failed to start.*host execution lease expired or changed/is);
          assert.match(text, /runtime_checkout_unverified/);
          assert.doesNotMatch(text, /子任务在完成确认前中断/);
        } else if (scene === 'unknown') {
          assert.match(text, /执行效果尚未确认/);
        } else {
          assert.match(text, /Last run failed.*legacy_worker_failure/s);
        }
      }
      const window = await app.evaluate(({ BrowserWindow }) => ({
        windowVisible:BrowserWindow.getAllWindows().some(win => win.isVisible()),
        windowFocused:BrowserWindow.getAllWindows().some(win => win.isFocused()),
        focusable:BrowserWindow.getAllWindows().some(win => win.isFocusable()),
      }));
      assert.deepEqual(window,{ windowVisible:false,windowFocused:false,focusable:false });
      const screenshot = width === 1360 && scene === 'preflight'
        ? path.join(output,`item-376-workspace-and-sidebar-${theme}.png`) : null;
      if (screenshot) await page.screenshot({path:screenshot,animations:'disabled'});
      snapshots.push({theme,locale,scene,width,...window,preview,unread:1,lastActiveAt:at,banner,reason,screenshot,
        ...dimensions,copyRoundTrip:true});
    }
  }
  assert.deepEqual(pageErrors, []);
  assert.deepEqual(consoleErrors, []);
  await writeFile(path.join(output,'item-376-visual-report.json'), JSON.stringify({
    candidateHead:execFileSync('git',['rev-parse','HEAD'],{cwd:desktop,encoding:'utf8'}).trim(),
    windowVisible:false,windowFocused:false,pageErrors,consoleErrors,snapshots,
  },null,2)+'\n');
} finally {
  await app?.close();
  await rm(temporary, {force:true,recursive:true});
}
