import assert from 'node:assert/strict';
import { mkdir, mkdtemp, readdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { createRequire } from 'node:module';
import { build, transformWithEsbuild } from 'vite';
import { electronTestWindowPath, launchElectronTest } from './electron-test-launch.mjs';

const output = process.env.PEER_CAPTURE_OUT;
assert.ok(output, 'PEER_CAPTURE_OUT is required');
const desktop = fileURLToPath(new URL('..', import.meta.url));
const require = createRequire(new URL('../package.json', import.meta.url));
const temporary = await mkdtemp(path.join(tmpdir(), 'peer-item-387-'));
const id = '\0peer-item-387.tsx';
const fixture = `
import { useState } from 'react';
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { MatterCandidateReviewCard } from './renderer/src/project-agent/matter/MatterCandidateReviewCard.tsx';
import { MatterDeliveryCard } from './renderer/src/project-agent/matter/MatterDeliveryCard.tsx';
import { MatterDetailView } from './renderer/src/project-agent/matter/MatterDetailView.tsx';
import './renderer/src/styles.css';
import './renderer/src/project-agent/styles/bot-conversation.css';
import './renderer/src/project-agent/styles/bot-work-panel.css';
import './renderer/src/project-agent/styles/bot-matter.css';
const params = new URLSearchParams(location.search);
const delivered = params.get('scene') === 'delivered';
const narrow = params.get('scene') === 'narrow';
const reviewing = params.get('scene') === 'reviewing';
document.documentElement.dataset.theme = params.get('theme') === 'paper' ? 'light' : 'dark';
document.documentElement.dataset.palette = 'frost';
const i18n = createI18n('zh-CN');
const at = '2026-12-11T14:53:43.149Z';
const matterId = 'item-387-matter';
const title = '回复详情：无子筛选分类时隐藏孤立的「全部」筛选行';
const leadSummary = '已核对四个文件改动与测试证据。请确认结案，或告诉我需要调整的地方。';
const report = { kind:'report',relativePath:'report.v1.md',sha256:'f'.repeat(64),bytes:5263,version:1,createdAt:at };
const matter = {
  matterId, title, number:11, goal:title, status:delivered?'delivered':'pending', lifecycleState:delivered?'done':'in_review',
  revision:delivered?85:84, briefRevision:1, needsYou:false, runCount:1, lastEffectiveChangeAt:at,
  latestRunHostStatus:delivered?'accepted':'result_ready', latestReportArtifact:report,
  diffSummary:{diffStatus:'ready',filesChanged:4,insertions:385,deletions:17,truncated:false}, latestSeq:6,
  origin:{kind:'explicit_user'},deliveryHistory:[],
  doneMeans:[{id:'matter',text:'没有可用子筛选时隐藏孤立的「全部」，保留有效筛选并验证回退。',status:delivered?'met':'open'}],
  candidateReview:{phase:delivered?'delivered':reviewing?'reviewing':'awaiting_confirmation',verification:'passed',leadSummary},
  ...(delivered ? {delivery:{summary:'已核对并接受候选，不涉及合并分支。', deliveredAt:at}} : {}),
};
const activities = delivered ? [{activityId:'closed',seq:1,kind:'delivered',actorKind:'main_bot',
  body:matter.delivery.summary,payload:{},createdAt:at}] : [];
const runs = [{sessionId:'item-387-run',followUpEpoch:0,role:'worker',state:'settled',hostStatus:matter.latestRunHostStatus}];
const read = {value:{matter,activities,runs,nextActivitySeq:null,nextRunOffset:null},
  messages:[],reload:async()=>{},loadActivities:async()=>{},loadRuns:async()=>{}};
window.__reviewDetail = read.value;
const noop=()=>{};
function Scene() {
  const [target,setTarget]=useState(narrow ? null : {matterId});
  return <div style={{height:'100vh', display:'grid', gridTemplateColumns:'minmax(0,1fr) minmax(360px, 36%)',background:'var(--paper-base)'}}>
    <main style={{minWidth:0,padding:24,background:'var(--paper-sheet)'}} aria-label="peer-dev 对话">
      <h1 style={{fontSize:16}}>peer-dev</h1>
      <p>已接手复测，当前候选包含 4 个文件的改动。</p>
      {delivered ? <MatterDeliveryCard workspaceId="item-387" anchor={{matterId,activityId:'closed'}} i18n={i18n} onOpen={setTarget}/>
        : <MatterCandidateReviewCard receipt={{matterId,number:11,title,disposition:'awaiting_confirmation',
            verification:'passed',changedFileCount:4,reportBytes:5263,leadSummary}} i18n={i18n} onOpen={setTarget}/>}
    </main>
    {target ? <aside className="bot-work-panel" data-motion-open="true" style={{
      position:'relative', width:'100%',height:'100%',inset:0,opacity:1,transform:'none',
    }}>
      <MatterDetailView workspaceId="item-387" matterId={target.matterId} dossier={target.dossier} hidden={false} read={read}
        i18n={i18n} isZh botName="peer-dev" workIndex={{byId:new Map(),groups:[],total:1,running:0,attention:0}} onRun={noop} onEvidence={noop}/>
    </aside> : null}
  </div>;
}
document.body.style.margin = '0';
createRoot(document.getElementById('root')).render(<Scene />);
`;

const bootstrap = `window.__reviewInputs = [];
window.peerAgent = {
  onProjectAgentChanged:()=>()=>{},onProjectMatterChanged:()=>()=>{},onProjectAgentConversationChanged:()=>()=>{},
  projectAgentListApprovals:async()=>({ok:true,directCards:[]}),
  projectAgentSubmitInput:request=>new Promise(resolve=>{
    window.__reviewInputs.push(request.inputId);
    window.__finishReview=()=>resolve({ok:true,input:{workspaceId:request.workspaceId,inputId:request.inputId}});
  }),
  projectMatter:async request=> request.method==='events' ? {ok:true,events:[],latestSeq:6}
    : request.method==='read_artifact' ? {ok:true,text:'## 候选核对记录',offset:0,totalBytes:22,truncated:false}
    : {ok:true,...window.__reviewDetail},
};
`;

let electron;
try {
  await build({
    root: desktop, configFile: path.join(desktop, 'vite.config.ts'), logLevel: 'error',
    plugins: [{
      name: 'item-387-fixture', enforce: 'pre',
      resolveId(specifier, importer) {
        if (specifier === id) return id;
        if (importer === id && specifier.startsWith('./')) return path.resolve(desktop, specifier);
      },
      load(specifier) {
        if (specifier === id) return transformWithEsbuild(fixture, id, { loader: 'tsx', jsx: 'automatic' });
      },
    }],
    build: { outDir: temporary, emptyOutDir: true, cssCodeSplit: false,
      rollupOptions: { input: id, output: { entryFileNames: 'fixture.js' } } },
  });
  const css = (await readdir(path.join(temporary, 'assets'))).filter(name => name.endsWith('.css'));
  await writeFile(path.join(temporary, 'bootstrap.js'), bootstrap);
  await writeFile(path.join(temporary, 'index.html'), `<!doctype html><html><meta charset="utf-8">${css.map(name => `<link rel="stylesheet" href="assets/${name}">`).join('')}
    <body><div id="root"></div><script src="./bootstrap.js"></script><script type="module" src="./fixture.js"></script></body></html>`);
  const launcher = path.join(temporary, 'main.cjs');
  await writeFile(launcher, `const { app, BrowserWindow }=require('electron');
    const createWindow=require(${JSON.stringify(electronTestWindowPath)}).setupElectronFixtureWindows(app,BrowserWindow);
    app.setPath('userData',${JSON.stringify(path.join(temporary, 'profile'))});
    app.whenReady().then(() => createWindow({show:false,focusable:false,width:1280,height:800,useContentSize:true,webPreferences:{sandbox:true,contextIsolation:true}})
      .loadFile(${JSON.stringify(path.join(temporary, 'index.html'))}));`);
  electron = await launchElectronTest({ args:[launcher], executablePath:require('electron'),
    env:{...process.env,PEER_ELECTRON_SHOW_WINDOW:'0'} }, 'hidden');
  const page = await electron.firstWindow();
  const pageErrors = [];
  const consoleErrors = [];
  page.on('pageerror', error => pageErrors.push(String(error)));
  page.on('console', message => { if (message.type() === 'error') consoleErrors.push(message.text()); });
  await mkdir(output,{recursive:true});
  const captures = {};
  let clickOpened = false;
  for (const [name, theme, scene, width, height] of [
    ['main-chat-receipt-obsidian','obsidian','pending',1280,800],
    ['main-chat-receipt-paper','paper','pending',1280,800],
    ['narrow-split-obsidian','obsidian','narrow',960,720],
    ['delivered-1of1-obsidian','obsidian','delivered',1280,800],
  ]) {
    const windowState = await electron.evaluate(({ BrowserWindow }, size) => {
      const window = BrowserWindow.getAllWindows()[0];
      window.setContentSize(...size);
      return { windowVisible:window.isVisible(), windowFocused:window.isFocused(), windowFocusable:window.isFocusable() };
    }, [width,height]);
    assert.deepEqual(windowState,{windowVisible:false,windowFocused:false,windowFocusable:false});
    const url = pathToFileURL(path.join(temporary,'index.html'));
    url.search = new URLSearchParams({theme,scene}).toString();
    await page.goto(url.href);
    if (scene === 'narrow') {
      assert.equal(await page.locator('.matter-detail').count(),0);
      await page.getByRole('button',{name:'查看报告与改动'}).click();
      clickOpened = await page.locator('.matter-detail').count() === 1;
      assert.ok(clickOpened);
    }
    await page.mouse.move(1, 1);
    const isDelivered = scene === 'delivered';
    try {
      await page.locator(isDelivered ? '[data-matter-delivery]' : '[data-matter-candidate-receipt]').waitFor({ timeout: 5000 });
    } catch (error) {
      throw new Error(JSON.stringify({name, pageErrors, consoleErrors, body: await page.locator('body').innerText()}), {cause:error});
    }
    const facts = await page.evaluate(() => {
      const card = document.querySelector('.matter-candidate-receipt');
      const foreground = card?.querySelector('.matter-candidate-receipt-facts');
      const hint = card?.querySelector('.matter-candidate-receipt-hint');
      const button = card?.querySelector('button');
      const rgb = value => value.match(/[\d.]+/g).slice(0,3).map(Number);
      const luminance = value => rgb(value).map(x => x/255).map(x => x <= 0.04045 ? x/12.92 : ((x+0.055)/1.055)**2.4)
        .reduce((v,x,i)=>v+x*[0.2126,0.7152,0.0722][i],0);
      const ratio = text => {
        const colors = [getComputedStyle(text).color,getComputedStyle(card).backgroundColor].map(luminance);
        return (Math.max(...colors)+0.05)/(Math.min(...colors)+0.05);
      };
      const actionGroup = document.querySelector('.matter-ledger-review-actions');
      const actions = [...(actionGroup?.querySelectorAll('button') ?? [])];
      const secondary = foreground && hint && button ? [foreground,hint,button] : [];
      const base = card && getComputedStyle(card.querySelector('strong')).color;
      const focusColor = card && getComputedStyle(button).getPropertyValue('--ui-focus-color').trim();
      let focusRgb;
      if (button && focusColor) {
        button.style.outlineColor = focusColor;
        focusRgb = rgb(getComputedStyle(button).outlineColor);
        button.style.outlineColor = '';
      }
      return {
        rootWidth:window.innerWidth, rootHeight:window.innerHeight,
        overflowX:Math.max(document.documentElement.scrollWidth-window.innerWidth,card?card.scrollWidth-card.clientWidth:0),
        receipts:document.querySelectorAll('.matter-candidate-receipt').length,
        deliveryCards:document.querySelectorAll('[data-matter-delivery]').length,
        checking:document.body.innerText.includes('正在审阅报告与代码改动'),
        criteria:document.querySelector('.matter-fold-summary')?.textContent?.trim(),
        contrast:secondary.length ? Math.min(...secondary.map(ratio)) : null,
        distinctSecondary:secondary.length ? secondary.every(element=>getComputedStyle(element).color !== base) : null,
        alignedActions:actions.length === 2 && Math.abs(actions[0].getBoundingClientRect().top-actions[1].getBoundingClientRect().top) <= 1,
        neutralFocus:focusRgb ? Math.max(...focusRgb)-Math.min(...focusRgb) < 45 : null,
      };
    });
    assert.equal(facts.rootWidth,width);
    assert.equal(facts.rootHeight,height);
    assert.equal(facts.overflowX,0);
    assert.equal(facts.checking,false);
    assert.equal(facts.receipts,isDelivered?0:1);
    assert.equal(facts.deliveryCards,isDelivered?1:0);
    assert.equal(facts.criteria,isDelivered?'1 / 1 已验':'0 / 1 已验');
    if (!isDelivered) {
      assert.ok(facts.contrast >= 4.5,JSON.stringify(facts));
      assert.ok(facts.distinctSecondary, JSON.stringify(facts));
      assert.ok(facts.neutralFocus,JSON.stringify(facts));
    }
    if (scene === 'narrow') assert.ok(facts.alignedActions, JSON.stringify(facts));
    await page.screenshot({scale:'css',path:path.join(output,`item-387-${name}.png`)});
    captures[name] = {...windowState,...facts};
  }
  const fixtureUrl = pathToFileURL(path.join(temporary,'index.html'));
  fixtureUrl.search = new URLSearchParams({theme:'obsidian',scene:'pending'}).toString();
  await page.goto(fixtureUrl.href);
  const confirm = page.getByRole('button',{name:'确认结案',exact:true});
  await confirm.waitFor();
  const acceptedClicks = await confirm.evaluate(button => {
    button.click();
    button.click();
    return window.__reviewInputs.length;
  });
  assert.equal(acceptedClicks,1);
  await page.waitForFunction(()=>document.querySelector('.matter-ledger-review-actions button').disabled);
  await page.evaluate(()=>window.__finishReview());
  await page.waitForFunction(()=>!document.querySelector('.matter-ledger-review-actions button').disabled);
  fixtureUrl.searchParams.set('scene','reviewing');
  await page.goto(fixtureUrl.href);
  await page.getByText(/无需你手动验收/).waitFor();
  assert.deepEqual(pageErrors,[]);
  assert.deepEqual(consoleErrors,[]);
  await writeFile(path.join(output,'item-387-visual-report.json'),JSON.stringify({captures,clickOpened,acceptedClicks,activeReviewDescription:true,pageErrors,consoleErrors},null,2)+'\n');
} finally {
  await electron?.close();
  await rm(temporary,{recursive:true,force:true});
}
