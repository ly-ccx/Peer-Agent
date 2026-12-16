import assert from 'node:assert/strict';
import test from 'node:test';
import { openCraftFixture } from './craft-electron-fixture.mjs';

const fixture = `
import React from 'react';
import { createRoot } from 'react-dom/client';
import { ProjectionContext } from './renderer/src/project-agent/state/useBotProjection.ts';
import { ProjectionBar, Receipt } from './renderer/src/project-agent/conversation/ProjectionSurfaces.tsx';
import './renderer/src/styles.css';
import './renderer/src/project-agent/styles/bot-matter.css';
import './renderer/src/project-agent/styles/bot-conversation.css';

const params = new URLSearchParams(location.search);
document.documentElement.dataset.theme = params.get('theme') || 'light';
const phase = params.get('view');
const done = phase === 'awaiting_confirmation';
const display = zh => ({zh, en:zh});
const failed = phase==='review_failed';
const status = {reviewing:'主 Bot 验收中',awaiting_confirmation:'已验收完成',awaiting_review:'已排队等待验收',review_failed:'收尾暂不可用'}[phase];
const matter = {number:56,matterId:'m56',resultId:'r56',display:display(status),actionIds:['review'],
  timeline:done?{status:'acked',messageId:'reply56'}:{status:'none'},finalization:{summary:'请确认是否结案。'}};
const gate = {number:57,matterId:'m57',actionIds:['gate'],display:display('核对任务')};
const actions = phase==='empty'?[]: [
  ...(!failed?[{actionId:'gate',kind:'decision_gate',display:display('请确认下一步')}]:[]),
  ...(done||failed?[{actionId:'review',kind:failed?'retry_finalization':'candidate_review',display:display(failed?'重试收尾':'确认结案')}]:[])];
const snapshot={generation:1,snapshotSeq:1,items:[matter,gate],actions};
const open = target => window.opened = target;
createRoot(document.getElementById('root')).render(
  <ProjectionContext.Provider value={{snapshot,locale:'zh',active:true,actions}}>
    <main style={{height:'100vh',background:'var(--paper-raised)',color:'var(--graphite-base)',padding:16,boxSizing:'border-box'}}>
      {phase!=='empty' && <Receipt item={matter} open={open}/>}
      <ProjectionBar open={open}/>
    </main>
  </ProjectionContext.Provider>
);
`;

function metrics() {
  const all = selector => [...document.querySelectorAll(selector)];
  const channels = color => color.match(/[\d.]+/g).map(Number);
  function background(el) {
    if (!el) return [255,255,255];
    const [r,g,b,a=1] = channels(getComputedStyle(el).backgroundColor);
    return a === 1 ? [r,g,b] : background(el.parentElement).map((x,i) => x*(1-a)+[r,g,b][i]*a);
  }
  function luminance(rgb) {
    return rgb.slice(0,3).reduce((sum,v,i) => {
      const s = v/255;
      return sum + [.2126,.7152,.0722][i]*(s<=.04045 ? s/12.92 : ((s+.055)/1.055)**2.4);
    },0);
  }
  function contrast(el) {
    const a = luminance(channels(getComputedStyle(el).color)), b = luminance(background(el));
    return (Math.max(a,b)+.05)/(Math.min(a,b)+.05);
  }
  const text = all('main *').filter(el => el instanceof HTMLElement && [...el.childNodes].some(n=>n.nodeType===3 && n.textContent.trim()));
  return {
    minimum:Math.min(...text.map(contrast)),
    pill:Math.min(...all('.needs-you-bar b').map(contrast)),
    overflow:Math.max(0,...all('html,main,main *').filter(el=>el.clientWidth).map(el=>el.scrollWidth-el.clientWidth)),
    frames:all('main *').filter(el=>parseFloat(getComputedStyle(el).borderLeftWidth) && el.querySelector(':scope *') &&
      [...el.querySelectorAll('*')].some(child=>parseFloat(getComputedStyle(child).borderLeftWidth))).length,
    blue:all('button').filter(el=>{
      el.focus();
      const [r,g,b] = channels(getComputedStyle(el).outlineColor);
      return b-r>20;
    }).length,
  };
}

test('主会话验收与需要你，双主题隐藏窗口', {timeout:120000}, async t => {
  process.env.PEER_ELECTRON_SHOW_WINDOW='0';
  const {app,page,open,capture} = await openCraftFixture(t,fixture,()=>{},{
    width:680,height:524,focusable:false,useContentSize:true,
  });
  assert.deepEqual(await app.evaluate(({BrowserWindow})=>{
    const w=BrowserWindow.getAllWindows()[0];
    return [w.isVisible(),w.isFocused(),w.isFocusable()];
  }),[false,false,false]);
  for (const theme of ['light','dark']) {
    for (const phase of ['reviewing','awaiting_confirmation']) {
      await open(phase,theme);
      const done = phase === 'awaiting_confirmation';
      const body = await page.locator('main').innerText();
      assert.doesNotMatch(body,/验收唤醒异常|review_failed|awaiting_confirmation|reviewing|model_timeout/);
      assert.match(body,done ? /已验收完成/ : /主 Bot 验收中/);
      assert.equal(await page.locator('.projection-card').count(),1);
      assert.equal(await page.locator('.needs-you-bar').count(),1);
      const name = 'item514-'+(done?'completed-needs-you':'reviewing')+'-'+(theme==='dark'?'obsidian':'paper');
      await capture(name+'.png');
      const m = await page.evaluate(metrics);
      console.log(name,m);
      assert.ok(m.minimum>=4.5 && m.pill>=(theme==='dark'?7:6));
      assert.equal(m.overflow+m.frames+m.blue,0);
      await page.locator('.projection-card header button').click();
      const target = await page.evaluate(()=>window.opened);
      assert.equal(target.matterId,'m56');
      if (done) assert.equal(target.replyTarget.id,'reply56');
      await page.locator('.needs-you-bar button').first().click();
      assert.deepEqual(await page.evaluate(()=>[window.opened.matterId,window.opened.focusDecision]),['m57',true]);
    }
  }
  await open('awaiting_review');
  assert.match(await page.locator('.projection-card').innerText(),/已排队等待验收/);
  assert.equal(await page.locator('.matter-review-pulse').count(),0);
  await open('review_failed');
  assert.match(await page.locator('.needs-you-bar').last().innerText(),/重试收尾/);
  await page.locator('.needs-you-bar button').last().click();
  assert.deepEqual(await page.evaluate(()=>[window.opened.matterId,window.opened.focusDecision]),['m56',false]);
  await open('empty');
  await page.locator('main').waitFor();
  assert.equal(await page.locator('.needs-you-bar,.projection-card').count(),0);
});
