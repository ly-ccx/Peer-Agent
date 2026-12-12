import assert from 'node:assert/strict';
import test from 'node:test';
import { mkdir, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { openCraftFixture } from './craft-electron-fixture.mjs';

function install() {
  const observers = new Set();
  window.calls = [];
  window.peerAgent = {
    onProjectAgentChanged: () => () => {},
    onProjectAgentConversationChanged: () => () => {},
    onProjectMatterChanged: fn => { observers.add(fn); return () => observers.delete(fn); },
    projectAgentListApprovals: async () => ({ ok: true, directCards: [] }),
    projectMatter: async request => {
      if (request.method === 'get') return { ok: true, matter: window.matter };
      if (request.method !== 'answer_gate') throw Error(request.method);
      window.calls.push(request);
      const m = window.matter;
      const gate = m.openGate;
      if (window.reject) {
        window.reject = false;
        window.matter = { ...m, revision: 10, openGate: { ...gate, version: 2, expectedMatterVersion: 10 } };
        return { ok: false, code: 'VERSION_CONFLICT' };
      }
      await new Promise(resolve => { window.complete = resolve; });
      const answered = { ...gate, version: gate.version + 1, status: 'answered', answers: request.answers };
      window.matter = { ...m, needsYou: false, revision: m.revision + 1, openGate: undefined, lastGate: answered, attention: undefined };
      for (const notify of observers) notify(window.matter);
      return { ok: true, gate: answered };
    },
  };
}

const fixture = `
import React, { useState, useEffect } from 'react';
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { ChatGate } from './renderer/src/project-agent/matter/DecisionGateCard.tsx';
import { MatterDetailView } from './renderer/src/project-agent/matter/MatterDetailView.tsx';
import { ConfirmProvider } from './renderer/src/app/components/ConfirmProvider.tsx';
import { TaskCancellationProvider } from './renderer/src/project-agent/state/TaskCancellation.tsx';
import './renderer/src/styles.css';
import './renderer/src/project-agent/styles/bot-matter.css';
import './renderer/src/project-agent/styles/bot-conversation.css';
const params = new URLSearchParams(location.search);
document.documentElement.dataset.theme = params.get('theme') || 'light';
const zh = params.get('lang') !== 'en-US', noop = () => {};
const i18n = createI18n(zh ? 'zh-CN' : 'en-US');
const ref = { workspaceId: 'demo', matterId:'release', gateId:'decision' };
const at = '2026-12-12T04:30:00Z';
const gate = { ...ref, expectedMatterVersion:9, version:1, status:'open', createdAt:at, updatedAt:at,
  contextMd: zh ? '**回归测试已通过**，请确认发布范围和通知方式。' : '**Tests passed.** Choose a rollout and notification plan.',
  questions: [
    {questionId:'scope',prompt:zh?'先向哪些用户开放？':'Who gets access first?',options:[
      {id:'beta',label:zh?'先开放给内测用户':'Beta users',recommended:true},
      {id:'all',label:zh?'向所有用户开放':'All users'}]},
    {questionId:'notice',prompt:zh?'如何通知用户？':'How should we notify them?',options:[
      {id:'app',label:zh?'应用内通知':'In the app',recommended:true},
      {id:'mail',label:zh?'邮件通知':'By email'}]},
  ] };
if (params.get('view') === 'single') gate.questions.length = 1;
const conflict=params.get('view')==='conflict';
window.reject = conflict;
window.matter = {workspaceId:'demo',matterId:'release',number:406,title:zh?'发布桌面端更新':'Desktop rollout',
 goal:'Release',status:'in_progress',origin:{kind:'bot_chat'},revision:9,briefRevision:1,needsYou:true,
 doneMeans:zh?'确认发布范围并通知用户':'Confirm rollout and notify users',deliveryHistory:[],openGate:gate,
 attention:{reason:'orphan_unhandled',needsAttention:true},
 waitLinks:[{waitId:'pr',kind:'pr',state:'armed',label:'等待 PR #694 CI 完成',url:'https://github.com/ly-ccx/Peer-Agent/pull/694',version:1}]};
function Screen(){
  const [matter,set]=useState(window.matter);
  useEffect(()=>window.peerAgent.onProjectMatterChanged(set),[]);
  const read = {value:{matter,activities:[{activityId:'a',seq:1,kind:'decision_asked',actorKind:'main_bot',body:'',payload:{requestId:'old',gateId:'decision'},createdAt:at}],runs:[],nextRunOffset:null,nextActivitySeq:null},messages:[],reload:noop};
  return <ConfirmProvider><TaskCancellationProvider workspaceId="demo" onRefresh={noop}>
    <style>{'.scene{height:100vh;padding:12px;display:grid;grid-template-columns:15% minmax(0,1fr) 37%;gap:12px;background:var(--chrome-canvas);color:var(--graphite-base);font:13px var(--font-sans)}.scene>section,.scene>aside{display:flex;flex-direction:column;min-width:0;min-height:0;overflow:auto;background:var(--paper-sheet);border-radius:var(--ui-radius-sheet)}.scene>aside,.chat{padding:16px;gap:14px}.scene .crumb{font-size:12px;color:var(--graphite-soft)}.scene .active{background:var(--control-fill);padding:10px;border-radius:var(--ui-radius-chip)}.scene .lead{font-size:14px;font-weight:600}'}</style>
    <div className="scene">
      <aside><strong>Peer</strong><span className="crumb">{zh?'项目':'Projects'}</span><strong className="active">Desktop</strong></aside>
      <section className="chat"><span className="lead">{zh?'发布助手':'Release assistant'}</span>
      {conflict && <ChatGate workspaceId="demo" payload={{...ref,gateId:'previous'}} i18n={i18n} onOpen={noop}/>}
      <ChatGate workspaceId="demo" payload={ref} i18n={i18n} onOpen={target=>window.opened=target}/>
      </section>
      <section><MatterDetailView workspaceId="demo" matterId="release" hidden={false} read={read} workIndex={{byId:new Map()}}
        i18n={i18n} isZh={zh} onRun={noop} onEvidence={noop}/>
      </section>
    </div>
  </TaskCancellationProvider></ConfirmProvider>;
}
createRoot(document.getElementById('root')).render(<Screen/>);
`;

function metrics() {
  const all = query => [...document.querySelectorAll(query)];
  const cards = all('.decision-gate-card');
  const parts = all('.decision-gate-card, .decision-gate-card *, .matter-attention-strip, .matter-wait-link-row');
  const rgba = value => value.match(/[\d.]+/g).map(Number);
  function background(el) {
    if (!el) return [255,255,255];
    const [r,g,b,a = 1] = rgba(getComputedStyle(el).backgroundColor);
    if (a === 1) return [r,g,b];
    return background(el.parentElement).map((x,i) => x*(1-a) + [r,g,b][i]*a);
  }
  function luminance(rgb) {
    return rgb.slice(0,3).reduce((n,v,i) => {
      const s=v/255;
      return n+[.2126,.7152,.0722][i]*(s<=.04045 ? s/12.92 : ((s+.055)/1.055)**2.4);
    },0);
  }
  const contrast = el => {
    const a=luminance(rgba(getComputedStyle(el).color)), b=luminance(background(el));
    return (Math.max(a,b)+.05)/(Math.min(a,b)+.05);
  };
  const text = parts.filter(el => el instanceof HTMLElement && (el.value || [...el.childNodes].some(n=>n.nodeType===3 && n.textContent.trim())));
  const ids = cards.map(el=>el.dataset.gateId+':'+el.dataset.surface);
  const ring = getComputedStyle(document.activeElement);
  return {
    horizontalOverflowPx:Math.max(0,...[document.documentElement,...all('.scene,.scene>*,.matter-detail-scroll'),...parts]
      .filter(el=>el instanceof HTMLElement && el.clientWidth).map(el=>el.scrollWidth-el.clientWidth)),
    lowContrast:text.filter(el=>contrast(el)<4.5).map(el=>[el.className,contrast(el)]),
    minContrast: Math.min(...text.map(contrast)),
    secondaryContrast:Math.min(21,...all('.decision-gate-context,.decision-gate-link,.matter-attention-strip').map(contrast)),
    primaryContrast:Math.min(21,...all('.decision-gate-question h3').map(contrast)),
    blueFocusRings:all(':focus-visible').filter(el=>{ const [r,g,b]=rgba(getComputedStyle(el).outlineColor);return b-r>20; }).length,
    focus: [ring.outlineWidth,ring.outlineStyle,ring.outlineOffset,ring.outlineColor],
    unicodeIconCount:cards.reduce((n,c)=>n+(c.innerText.match(/[✓○→↗⏱⚠×▾•]/gu)?.length||0),0),
    nestedCardBorders:all('.decision-gate-card *').filter(el=>parseFloat(getComputedStyle(el).borderTopWidth)>0).length,
    duplicateDecisionCards:ids.length-new Set(ids).size+all('.matter-decision').length,
    geometry:cards.map(el=>[el.dataset.surface,el.dataset.status,getComputedStyle(el).borderRadius,getComputedStyle(el).padding]),
    waits:all('.matter-detail-scroll .matter-wait-link-row[data-state="armed"]').length,
    waitTop:document.querySelector('.matter-wait-link-row').getBoundingClientRect().top,
    waitBottom:document.querySelector('.matter-wait-link-row').getBoundingClientRect().bottom,
    composerTop:document.querySelector('.matter-composer').getBoundingClientRect().top,
    resize:all('.decision-gate-card textarea').map(el=>getComputedStyle(el).resize),
    width:innerWidth,height:innerHeight,
  };
}

test('Decision Gate, hidden dual-theme Electron', {timeout:120000}, async t => {
  process.env.PEER_ELECTRON_SHOW_WINDOW='0';
  const dir=process.env.PEER_CAPTURE_OUT || path.join(tmpdir(),'item-406');
  await mkdir(dir,{recursive:true});
  const {app,page,open}=await openCraftFixture(t,fixture,install,{width:1200,height:850,focusable:false,useContentSize:true});
  const errors=[], logs=[], results={};
  page.on('pageerror',e=>{errors.push(e.message);console.error(e);});
  page.on('console',m=>{if(m.type()==='error'){logs.push(m.text());console.error(m.text());}});
  const chat=page.locator('.chat .decision-gate-card[data-gate-id="decision"]');
  const detail=page.locator('.matter-detail .decision-gate-card');
  async function capture(name) {
    const native=await app.evaluate(({BrowserWindow})=>{
      const w=BrowserWindow.getAllWindows()[0];
      return {windowVisible:w.isVisible(),windowFocused:w.isFocused(),focusable:w.isFocusable()};
    });
    await page.evaluate(async()=>{await document.fonts.ready; await Promise.all(document.getAnimations().filter(a=>a.effect.getComputedTiming().iterations===1).map(a=>a.finished.catch(()=>{})));});
    const state={...native,...await page.evaluate(metrics),consoleErrors:logs.length,pageErrors:errors.length};
    results[name]=state;
    await page.screenshot({path:path.join(dir,'item-406-decision-gate-'+name+'.png'),animations:'disabled'});
    console.log(name,JSON.stringify(state));
    for(const k of ['windowVisible','windowFocused','focusable']) assert.equal(state[k],false,k);
    for(const k of ['consoleErrors','pageErrors','horizontalOverflowPx','blueFocusRings','unicodeIconCount','nestedCardBorders','duplicateDecisionCards']) assert.equal(state[k],0,k);
    assert.ok(state.minContrast>=4.5 && state.secondaryContrast>=5.5 && state.primaryContrast>=7);
    assert.equal(state.waits,1);
    assert.ok(state.waitTop>=0 && state.waitBottom>state.waitTop && state.waitBottom<=state.composerTop);
    assert.deepEqual(state.resize,name==='answered-paper'?[]:['none','none']);
    if (name==='conflict-obsidian') assert.deepEqual([state.width,state.height],[960,720]);
    for (const [surface,,radius,padding] of state.geometry) {
      assert.equal(radius,surface==='chat'?'12px':'10px');
      assert.equal(padding,surface==='chat'?'14px 16px':'12px 14px');
    }
  }
  const draft='先发内测公告，明天汇总反馈。';
  async function fill(){
    await chat.locator('.decision-gate-option').first().click();
    await chat.locator('.decision-gate-question').last().locator('.decision-gate-link').click();
    await chat.locator('textarea').fill(draft);
    assert.equal(await detail.locator('textarea').inputValue(),draft);
    assert.equal(await detail.locator('[aria-pressed=true]').count(),1);
  }
  async function submit(){
    await page.evaluate(()=>document.querySelectorAll('.decision-gate-submit').forEach(b=>b.click()));
    await page.waitForFunction(()=>window.complete && document.querySelectorAll('[aria-busy=true].decision-gate-card').length===2);
    await page.evaluate(()=>window.complete());
    await page.waitForFunction(()=>document.querySelectorAll('.decision-gate-card[data-status=answered]').length===2);
    assert.equal(await page.locator('.decision-gate-option').count(),0);
  }
  for (const theme of ['light','dark']) {
    await open('chat',theme);
    await fill();
    await capture(theme==='light'?'chat-paper':'chat-obsidian');
  }
  await page.setViewportSize({width:960,height:720});
  await open('conflict','dark');
  await fill();
  await chat.locator('.decision-gate-submit').click();
  await chat.locator('.decision-gate-conflict').waitFor();
  assert.equal(await page.locator('[data-status=superseded] .decision-gate-option').count(),0);
  assert.equal(await page.locator('[data-status=superseded].decision-gate-card').count(),1);
  await capture('conflict-obsidian');
  await chat.locator('.decision-gate-conflict button').click();
  await chat.locator('.decision-gate-conflict').waitFor({state:'detached'});
  assert.equal(await chat.locator('textarea').inputValue(),draft);
  await submit();
  assert.deepEqual(await page.evaluate(()=>window.calls.map(c=>[c.expectedVersion,c.expectedMatterVersion])),[[1,9],[2,10]]);
  await open('chat','light');
  await fill();
  await submit();
  results.doubleSubmitRequests=await page.evaluate(()=>window.calls.length);
  assert.equal(results.doubleSubmitRequests,1);
  await page.evaluate(()=>document.activeElement.blur());
  await page.keyboard.press('Tab');
  for(let n=0;n<12 && !(await chat.locator(':focus-visible').count());n++) await page.keyboard.press('Tab');
  assert.equal(await chat.locator(':focus-visible').count(),1);
  await capture('answered-paper');
  assert.deepEqual(results['answered-paper'].focus,['2px','solid','2px','rgba(24, 24, 27, 0.34)']);
  await page.emulateMedia({reducedMotion:'reduce'});
  await open('single','dark','en-US');
  await chat.getByText('Needs your decision').waitFor();
  assert.equal(await chat.locator('button').first().evaluate(b=>getComputedStyle(b).transitionProperty),'none');
  await chat.locator('.decision-gate-question .decision-gate-link').click();
  await chat.locator('textarea').fill('Later');
  await detail.locator('.decision-gate-question .decision-gate-link').click();
  assert.equal(await chat.locator('textarea').count(),0);
  assert.equal(await page.evaluate(()=>window.calls.length),0);
  await chat.locator('.decision-gate-option').first().click();
  await page.waitForFunction(()=>window.complete);
  await page.evaluate(()=>window.complete());
  await page.waitForFunction(()=>document.querySelectorAll('.decision-gate-card[data-status=answered]').length===2);
  assert.deepEqual(await page.evaluate(()=>window.calls.map(c=>c.answers)),[[{questionId:'scope',optionId:'beta'}]]);
  assert.deepEqual([...logs,...errors],[]);
  Object.assign(results,{reducedMotion:true,singleClick:true,retainedConflictDraft:true});
  await writeFile(path.join(dir,'item-406-visual-report.json'),JSON.stringify(results,null,2)+'\n');
});
