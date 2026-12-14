import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import path from 'node:path';
import test from 'node:test';
import { openCraftFixture } from './craft-electron-fixture.mjs';

const photoFiles = [
  'model-add-2layer-light.png', 'mcp-detail-light.png', 'routines-frost-list-light.png',
  'group-header-light.png', 'model-add-2layer-dark.png', 'mcp-detail-dark.png', 'group-header-editor-light.png',
];
function installApi() {
  window.calls = [];
  window.peerAgent = {
    onProjectAgentChanged: () => () => {}, onProjectAgentConversationChanged: () => () => {},
    projectAgentListApprovals: async () => ({ ok: true, directCards: [] }),
    projectAgentVerifySession: async () => new Promise(resolve => {
      window.finishVerification = () => { window.passed = true; resolve({ ok: true }); };
    }),
    projectAgentCancelSession: async request => {
      window.calls.push(request);
      return { ok: true };
    },
    projectAgentReadEvidence: async request => request.evidenceRef === 'proof-gallery' ? {
      ok: true, deliveryStatus: 'available', deliveries: [
        { kind: 'image', artifactRef: 'saved-photo', label: '编辑群聊.jpeg', savedPreview: { kind: 'image', dataUrl: window.photos[6] } },
      ],
    } : { ok: true, items: [] },
    projectMatter: async request => {
      if (request.method !== 'resolve_deliverable') return { ok: false };
      window.calls.push(request);
      if (request.deliverableId.startsWith('shot-')) {
        const index = Number(request.deliverableId.slice(5));
        return { ok: true, dataUrl: window.photos[index] };
      }
      return request.deliverableId === 'pull' ? { ok: true, url: 'https://github.com/ly-ccx/Peer-Agent/pull/496' }
        : { ok: true, text: '本轮静默启动回归已完成。' };
    },
  };
}

const fixture = `
import React, { useState } from 'react';
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { CraftedObjectIcon, PeerIcon } from './renderer/src/ui/icons/index.ts';
import { MatterDetailView } from './renderer/src/project-agent/matter/MatterDetailView.tsx';
import { MatterBreadcrumb } from './renderer/src/project-agent/matter/MatterBreadcrumb.tsx';
import { TaskCancellationProvider } from './renderer/src/project-agent/state/TaskCancellation.tsx';
import { ConfirmProvider } from './renderer/src/app/components/ConfirmProvider.tsx';
import { BotList } from './renderer/src/project-agent/BotList.tsx';
import './renderer/src/styles.css';
import './renderer/src/project-agent/styles/bot-list.css';
import './renderer/src/project-agent/styles/persistent-workspace.css';
import './renderer/src/project-agent/styles/bot-matter.css';
import './renderer/src/project-agent/styles/bot-conversation.css';
const params = new URLSearchParams(location.search);
const theme = params.get('theme') || 'light', zh = params.get('lang') !== 'en-US';
document.documentElement.dataset.theme = theme;
const i18n = createI18n(zh ? 'zh-CN' : 'en-US'), noop = () => {};
const specs = [
  ['markdown','Markdown 与报告文档','交付物 · 文档库','fileText'],
  ['diff','代码与 Diff 变更','代码变更 · 工作现场','terminal'],
  ['terminal','终端命令与验证报告','命令记录 · 验证日志','terminal'],
  ['pr','Git PR 与分支交付','手册脉络带 · 交付卡','gitBranch'],
  ['screenshot','实拍截图与视觉证据','实拍画廊 · 附件','image'],
  ['canvas','HTML 画布与交互原型','HTML 画布 · 文档库','panelLeft'],
  ['matter','任务手册','手册标题 · 工作现场','fileText'],
  ['browser','浏览器与外部服务连接','浏览器授权 · 连接','globe'],
];
const notes = ['折角纸页与钴蓝 MD 标徽','双色差异条与嵌入式代码卡','顶栏微点、命令提示符与校验徽章','双轨合流曲线与终点节点','暖杏相框、双层山峦与太阳','天青微窗与三区排版','书签凸耳、双层封面与验收清单','经纬地球与弧面高光'];
const photoLabels = ['添加模型 · 渐进配置','MCP 服务状态与开关','自动任务列表','群聊与成员头像','深色模型配置','深色服务详情','编辑群聊'];
const names = ['Wave 3 收官大扫除','Wave 2 工作台焕新','Wave 1 核心底座','Wave 0 品牌与对比度','核心对话与卡片审计','设置与设计系统审计'];
const branches = ['feat-rc51-craft-wave3','feat-rc51-workbench','feat-rc51-core','feat-rc51-foundation','audit-conversation','audit-settings'];
const now = Date.now(), stamp = minutes => new Date(now - minutes * 60000).toISOString();
const sessions = names.map((title,i) => ({ title, sessionId:'run-'+i, followUpEpoch:0, status:i ? 'accepted' : 'running', cancelable:!i,
  startedAt:stamp(i ? i*10 + 32 : 18), endedAt:i ? stamp(i*6) : undefined, updatedAt:stamp(i*6) }));
const runs = sessions.map((s,i) => ({ sessionId:s.sessionId, planId:'plan-'+i, followUpEpoch:0, role:'worker', state:i ? 'settled' : 'running', hostStatus:s.status, git:{taskBranch:branches[i]} }));
const workIndex = { byId: new Map(sessions.map(s=>[s.sessionId,s])) };
const deliver = (deliverableId,kind,label,sourceRef,run) => ({ deliverableId,kind,label,sourceRef,validity:'available',candidateVersion:1,runRef:runs[run] });
const matter = { matterId:'release', number:172, title:'全产品界面质感审计与整体工艺重构', goal:'按双主题实拍逐项核对工作台、任务手册与对象图标。', status:'in_progress', origin:{kind:'bot_chat'},
  revision:8, briefRevision:1, doneMeans:['核心操作回归','工作台双主题实拍','交付预览与来源','最终验收'].map((text,i)=>({id:String(i),text,status:i===3?'open':'met'})),
  review:{ briefRevision:1, candidate:{ sessionId:'run-1', followUpEpoch:0, resultRevision:'frozen-review' },
    criteria:[{ criterionId:'0', status:'met', evidenceRefs:['proof-review'], summary:'核对原执行记录' }] },
  deliverables:[
    deliver('review','evidence','验收记录.md',{evidenceRef:'proof-review'},1),
    deliver('report','file','静默启动回归报告.md',{bytes:14541,evidenceRef:'proof-report'},1),
    deliver('patch','diff','craft-wave2-workbench.diff',{bytes:58240},1),
    deliver('log','file','desktop-full-verify.log',{bytes:8964},0),
    deliver('pull','pr','PR #496',{title:'发布合并列车',repository:'ly-ccx/Peer-Agent',observedState:'merged'},2),
    ...photoLabels.slice(0,6).map((name,i)=>deliver('shot-'+i,'screenshot',name+'.png',{},i%6)),
  ], deliveryHistory:[] };
const read = { value:{matter,activities:[{activityId:'photos',seq:1,kind:'comment',actorKind:'user',body:'已附上群聊编辑实拍。',payload:{evidenceRefs:['proof-gallery']},createdAt:stamp(0)}],runs,nextRunOffset:null,nextActivitySeq:null},messages:[],reload:noop };
const bot = { workspaceId:'desktop', profile:{displayName:'Peer-Agent',avatar:{kind:'generated',seed:'peer',color:'blue'}},
  state:{needsYou:0,running:1,unread:0},preview:'工作台视觉验收',lastActiveAt:stamp(0),activeSessions:[sessions[0]] };
const directory = { chats:{data:[]}, teams:[], states:new Map([['bot:desktop',{state:'working',activeRunCount:1,activeMatterCount:1}]]) };
localStorage.setItem('peer.desktop.sidebar.pins.v1',JSON.stringify(['bot:desktop']));
function IconSheet(){
  return <section className="sheet"><h2>精工对象图标</h2><div className="specs">{specs.map(([kind,name,usage,action],index)=>
    <article key={kind} className="spec"><header><strong>{name}</strong><small>{usage}</small></header>
      <div className="samples"><div><PeerIcon name={action} size={16}/><small>16 px 操作</small></div><PeerIcon name="arrowRight" size={13}/>
        <div><CraftedObjectIcon kind={kind}/><small>36 px 对象</small></div><PeerIcon name="zoomIn" size={13}/>
        <div><CraftedObjectIcon kind={kind} size={56}/><small>56 px 细节</small></div></div><small>{notes[index]}</small>
    </article>)}</div></section>;
}
function Fixture(){
  const icons = params.get('view')==='icons';
  const [stopped,setStopped] = useState(false);
  const [verified, setVerified] = useState(false);
  runs[1].deliveryValidity = 'valid';
  runs[1].hostStatus = verified ? 'result_ready' : 'verification_failed';
  runs[1].verificationV2 = { revision:'candidate', execution_status:'completed', delivery_validity:'valid',
    deterministic_gate:{state:'passed'}, semantic_verification:verified ? {state:'passed'} : {state:'infra_unavailable',retryable:true} };
  const activeRuns = stopped ? runs.map((r,i)=>i ? r : {...r,state:'settled',hostStatus:'cancelled'}) : runs;
  return <ConfirmProvider><TaskCancellationProvider workspaceId="desktop" onRefresh={async()=>setStopped(true)}>
    <style>{\`
      .inspection{height:100vh;display:flex;gap:9px;padding:9px;background:var(--chrome-canvas);color:var(--graphite-base);font:13px var(--font-sans)}
      .inspection aside{width:198px;padding:8px;display:flex;flex-direction:column;gap:12px}
      .inspection main.frame{flex:1;min-width:0;display:flex;flex-direction:column;overflow:hidden;border:1px solid var(--graphite-hairline);border-radius:14px;background:var(--paper-sheet)}
      .frame>.bot-main-head{padding:0 16px;display:flex;align-items:center;gap:8px;min-height:42px;border-bottom:1px solid var(--graphite-hairline)}
      .sheet{padding:12px 22px 18px;display:flex;flex-direction:column;flex:1;min-height:0}
      .sheet h2{font-size:16px;margin:0 0 12px}.specs{flex:1;display:grid;grid-template-columns:1fr 1fr;grid-template-rows:repeat(4,1fr);gap:12px}
      .spec{display:grid;grid-template-rows:auto 1fr auto;gap:8px;padding:12px 15px;border:1px solid var(--graphite-hairline);border-radius:13px;box-shadow:var(--matter-card-shadow)}
      .spec header{display:flex;justify-content:space-between;gap:8px}.spec small{font-size:11px;color:var(--graphite-soft)}
      .samples{display:flex;justify-content:space-around;align-items:center;background:var(--pf-card-subtle);border-radius:10px}
      .samples>svg{color:var(--graphite-soft)}.samples>div{display:grid;justify-items:center;gap:5px}
      @media(max-width:700px){.inspection aside{display:none}}
    \`}</style>
    <div className="inspection"><aside><BotList roster={{directory,catalog:[bot],groupId:null,onGroup:noop,onCreateGroup:noop}}
      items={[bot]} openedId="desktop" highlightedId="desktop" expandedBots={{desktop:true}} onToggleExpand={noop}
      onOpenTask={noop} onOpen={noop} onHighlight={noop} onAttention={noop} i18n={i18n}/></aside>
      <main className="frame"><header className="bot-main-head is-matter">{icons ? <strong>Peer · 对象图标检视</strong> : <MatterBreadcrumb workspaceId="desktop" botName="Peer-Agent" matter={matter} isZh={zh} titleId="crumb" onBot={noop} onMatter={noop}/>}</header>
      {icons ? <IconSheet/> : <MatterDetailView workspaceId="desktop" matterId="release" hidden={false} read={{...read,reload:async()=>setVerified(!!window.passed),value:{...read.value,runs:activeRuns}}} workIndex={workIndex} i18n={i18n} isZh={zh}
        onRun={run=>window.calls.push({openRun:run.sessionId,epoch:run.followUpEpoch})} onEvidence={(ref, _turnId, task)=>window.calls.push({openEvidence:ref, task})}/>}</main></div>
  </TaskCancellationProvider></ConfirmProvider>;
}
createRoot(document.getElementById('root')).render(<Fixture/>);
`;

test('Matter dossier dock, governed previews and image gallery in both Electron themes', { timeout: 100_000 }, async t => {
  const { app, page, open, capture } = await openCraftFixture(t, fixture, installApi, { width: 1200, height: 920, focusable: false, env: { PEER_ELECTRON_SHOW_WINDOW: '0' } });
  page.on("pageerror", e => t.diagnostic(e.stack));
  const cdp = await page.context().newCDPSession(page);
  const resize = (width, height) => cdp.send('Emulation.setDeviceMetricsOverride', { width, height, deviceScaleFactor: 2, mobile: false });
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  await resize(1200, 1060);
  await open('icons');
  await page.locator('.spec').first().waitFor();
  // A valid 1×1 PNG keeps gallery setup independent of hidden-window frame timing.
  const fallback = Buffer.from(
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=',
    'base64',
  );
  const photos = await Promise.all(photoFiles.map(async name => 'data:image/png;base64,' + (process.env.PEER_CRAFT_GALLERY_INPUT
    ? await readFile(path.join(process.env.PEER_CRAFT_GALLERY_INPUT, name)) : fallback).toString('base64')));
  await page.addInitScript(photos => { window.photos = photos; }, photos);
  const palettes = [];
  for (const theme of ['light', 'dark']) {
    await resize(1200, 1060);
    await open('icons', theme);
    await page.locator('.spec').last().waitFor();
    const drawings = await page.locator('.spec [data-crafted-kind]').evaluateAll(nodes => nodes.map(svg => ({
      kind: svg.dataset.craftedKind,
      ids: [...svg.querySelectorAll('linearGradient')].map(g => g.id),
      references: [...svg.querySelectorAll('[fill^="url("]')].map(el => el.getAttribute('fill').slice(5,-1)),
      color: getComputedStyle(svg.querySelector('stop')).stopColor,
    })));
    assert.equal(new Set(drawings.map(row => row.kind)).size, 8);
    const ids = drawings.flatMap(row => row.ids);
    assert.equal(new Set(ids).size, ids.length);
    for (const row of drawings) for (const ref of row.references) assert.ok(row.ids.includes(ref));
    palettes.push(drawings.map(row => row.color));
    await capture('crafted-icons-real-' + theme + '.png');
    await resize(1200, theme === 'light' ? 760 : 880);
    await open('matter', theme);
    const ledger = page.locator('details.matter-ledger-links');
    const summary = ledger.locator(':scope > summary');
    await summary.getByText('执行信息与外链', { exact: true }).waitFor();
    assert.equal(await ledger.getAttribute('open'), null);
    await summary.click();
    assert.equal(await ledger.evaluate(node => node.open), true);
    const gallery = page.locator('.matter-gallery');
    await gallery.getByRole('button').nth(3).waitFor();
    assert.equal(await gallery.locator('img').count(), 4);
    assert.equal(await gallery.evaluate(el => getComputedStyle(el).gridTemplateColumns.split(' ').length), 4);
    await page.waitForFunction(() => [...document.querySelectorAll('.matter-gallery img')].every(img => img.complete && img.naturalWidth));
    assert.equal(await page.locator('.matter-ledger-run [data-matter-run]').count(), 6);
    assert.equal(await page.locator('.matter-object-section .matter-object-grid .matter-evidence').count(), 5);
    if (theme === 'light') await capture('matter25-real-light.png');
    if (theme === 'dark') await capture('matter25-real-expanded-dark.png');
    const native = await app.evaluate(({ BrowserWindow }) => {
      const [win] = BrowserWindow.getAllWindows();
      return { windowVisible: win.isVisible(), windowFocused: win.isFocused() };
    });
    assert.deepEqual(native, { windowVisible: false, windowFocused: false });
    const suffix = theme === 'light' ? 'paper' : 'obsidian';
    const status = page.locator('.matter-verification');
    const retry = status.getByRole('button');
    await status.evaluate(el => el.scrollIntoView({block:'center'}));
    await page.emulateMedia({ reducedMotion: 'reduce' });
    await page.keyboard.press('Tab');
    await retry.focus();
    await status.evaluate(el => el.scrollIntoView({block:'center'}));
    const metrics = await status.evaluate(el => {
      const style = node => getComputedStyle(node);
      const rgb = value => value.match(/[0-9.]+/g).slice(0,3).map(Number);
      const luminance = value => rgb(value).map(n => n / 255).map(n => n <= .04045 ? n / 12.92 : ((n + .055) / 1.055) ** 2.4)
        .reduce((sum,n,i) => sum + n * [.2126,.7152,.0722][i],0);
      let parent = el;
      while (parent.parentElement && style(parent).backgroundColor === 'rgba(0, 0, 0, 0)') parent = parent.parentElement;
      const bg = luminance(style(parent).backgroundColor);
      const contrast = ['strong','small','button'].map(q => {
        const fg = luminance(style(el.querySelector(q)).color);
        return (Math.max(fg,bg)+.05)/(Math.min(fg,bg)+.05);
      });
      const button = el.querySelector('button');
      return { contrast, focus: button.matches(':focus-visible'), outline: style(button).outlineColor,
        radius: style(button).borderRadius, padding: style(button).paddingLeft, dot: getComputedStyle(el.querySelector("strong"),"::before").backgroundColor, height: button.offsetHeight, border: style(el).borderLeftWidth, motion: style(button).transitionDuration,
        top: el.getBoundingClientRect().top };
    });
    t.diagnostic(JSON.stringify({ theme, ...native, ...metrics }));
    assert.ok(Math.min(...metrics.contrast) >= 4.5);
    assert.equal(metrics.height,28);
    assert.equal(metrics.radius,"6px");
    assert.equal(metrics.padding,"10px");
    assert.equal(metrics.border,'0px');
    assert.ok(parseFloat(metrics.motion) <= .001);
    assert.ok(metrics.focus);
    const [r,g,b] = metrics.outline.match(/\d+/g).map(Number);
    assert.ok(Math.max(r,g,b)-Math.min(r,g,b) < 12);
    await status.getByText('核对未执行（系统异常）').waitFor();
    assert.equal(await retry.innerText(), '一键重验');
    await capture('infra-unavailable-' + suffix + '.png');
    if (theme === 'light') await retry.click();
    else await retry.press('Enter');
    await status.getByText('正在重验…').waitFor();
    assert.ok(await retry.isDisabled());
    await capture('reverifying-' + suffix + '.png');
    await page.evaluate(() => window.finishVerification());
    await status.getByText('核对通过').waitFor();
    assert.ok(await status.evaluate(el => document.activeElement === el));
    assert.ok(Math.abs(await status.evaluate(el => el.getBoundingClientRect().top) - metrics.top) < 2);
    const passed = await status.evaluate(el => ({
      row: getComputedStyle(el).outlineWidth, label: getComputedStyle(el.querySelector("strong")).outlineWidth,
      dot: getComputedStyle(el.querySelector("strong"),"::before").backgroundColor,
    }));
    t.diagnostic(JSON.stringify({theme,passed}));
    assert.equal(passed.row, '0px');
    assert.equal(passed.label, theme === 'light' ? '0px' : '1px');
    assert.notEqual(passed.dot, metrics.dot);
    await capture('verified-passed-' + suffix + '.png');
    await page.emulateMedia({ reducedMotion: 'no-preference' });
    const criteria = page.locator('.matter-ledger-criteria');
    assert.equal(await criteria.locator('li').count(), 4);
    assert.equal(await criteria.getByRole('button', { name: '证据', exact: true, includeHidden: true }).count(), 0);
    await page.locator('.matter-object-section .matter-evidence').filter({ hasText: '验收记录.md' }).click();
    assert.deepEqual(await page.evaluate(() => window.calls.at(-1)),
      { openEvidence: 'proof-review', task: { sessionId: 'run-1', planId: 'plan-1', followUpEpoch: 0 } });
    await page.locator('.matter-ledger-run [data-matter-run]').last().click();
    assert.equal(await page.evaluate(() => window.calls.at(-1).openRun), 'run-5');
    await page.locator('.matter-object-section .matter-evidence').filter({ hasText: 'PR #496' }).click();
    await page.getByRole('dialog').getByRole('link', { name: /pull\/496/ }).waitFor();
    await page.getByRole('dialog').getByRole('button', { name: '关闭', exact: true }).click();
    await page.getByRole('dialog').waitFor({ state:'detached' });
    await gallery.getByRole('button').nth(3).click();
    const lightbox = page.getByRole('dialog', { name: '图片预览' });
    await lightbox.getByRole('img', { name: '群聊与成员头像.png' }).waitFor();
    await lightbox.getByRole('button', { name: '下一张' }).click();
    await lightbox.getByRole('img', { name: '深色模型配置.png' }).waitFor();
    assert.ok(await page.evaluate(() => window.calls.some(call => call.deliverableId === 'shot-4')));
    await page.keyboard.press('ArrowLeft');
    await lightbox.getByRole('img', { name: '群聊与成员头像.png' }).waitFor();
    await page.keyboard.press('Escape');
    await lightbox.waitFor({ state:'detached' });
    await page.locator('.matter-ledger-run .bot-task-cancel button').click();
    assert.deepEqual(await page.evaluate(() => window.calls.at(-1)), { workspaceId:'desktop',sessionId:'run-0',reason:'user_cancelled' });
    assert.equal(await page.locator('.matter-ledger-run [data-status="running"]').count(), 4);
    assert.equal(await page.locator('.matter-ledger-run [data-status="review"]').count(), 1);
    for (const width of [600, 360]) {
      await resize(width, 820);
      assert.ok(await page.locator('.matter-detail-scroll').evaluate(el => el.scrollWidth <= el.clientWidth));
    }
  }
  assert.ok(palettes[0].every((color,i) => color !== palettes[1][i]));
  assert.deepEqual(errors, []);
});
