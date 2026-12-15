import assert from 'node:assert/strict';
import test from 'node:test';
import { openCraftFixture } from './craft-electron-fixture.mjs';

const fixture = `
import React from 'react';
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { summarizeMatters } from './renderer/src/project-agent/state/needsYouSummary.ts';
import { MainMatterContext, MainChatReviewStrip, NeedsYouActionStrip } from './renderer/src/project-agent/matter/MainChatReview.tsx';
import { MatterCandidateReviewCard } from './renderer/src/project-agent/matter/MatterCandidateReviewCard.tsx';
import { QuietContext, QuietEventRow } from './renderer/src/project-agent/conversation/QuietEventRow.tsx';
import './renderer/src/styles.css';
import './renderer/src/project-agent/styles/bot-matter.css';
import './renderer/src/project-agent/styles/bot-conversation.css';

const params = new URLSearchParams(location.search);
document.documentElement.dataset.theme = params.get('theme') || 'light';
const phase = params.get('view');
const done = phase === 'awaiting_confirmation';
const candidate = { runId: 'run', resultRevision:'rev', briefRevision:1, followUpEpoch:0 };
const matter = { number:56, matterId:'m56', title:'重新执行：统一 Peer 猫猫为菜单栏原版', revision:2,
  candidateReview:{phase,candidate} };
const gate = { number:57, matterId:'m57', revision:3, openGate:{ workspaceId:'demo',matterId:'m57',status:'open',
  questions:[{prompt:'批量复核未通过任务：当前基线无安全可修代码，保留报告结案还是切分支复跑？'}] } };
const item = {payload:{kind:'worker_delivery',reviewPhase:phase,replyMessageId:'reply56',matterId:'m56',matterNumber:56,targetTitle:matter.title},
  inspectTarget:{kind:'matter',matterId:'m56'}};
const receipt = {...matter,...candidate,disposition:'review_failed',reasonCode:'model_timeout',changedFileCount:2,reportBytes:30000};
const summary = summarizeMatters('demo',phase === 'empty' ? [] : [matter,gate,gate]);
const open = target => window.opened = target;
createRoot(document.getElementById('root')).render(
  <MainMatterContext.Provider value={{...summary,open}}>
    <main className="bot-convo" style={{height:'100vh',background:'var(--paper-raised)',color:'var(--graphite-base)'}}>
      <header style={{padding:'13px 18px',fontSize:14,fontWeight:600,borderBottom:'1px solid var(--chrome-hairline)'}}>peer-dev</header>
      <MainChatReviewStrip/>
      <div style={{padding:'18px 20px',flex:1,display:'flex',flexDirection:'column',gap:18}}>
        <MatterCandidateReviewCard receipt={receipt} matter={summary.byId.get('m56')} i18n={createI18n('zh-CN')} onOpen={open}/>
        <div style={{fontSize:13,fontWeight:600}}>peer-dev</div>
        <div style={{background:'var(--paper-sunken)',borderRadius:14,padding:'11px 14px',fontSize:13.5,lineHeight:1.6}}>
          {done ? '已完成 #56 收尾复核，原版菜单栏图标已复用，两处文件改动均已核对。请确认是否结案。' : '已重新接手 #56 收尾验收，正在对照交付报告与工作树改动核验结果。'}
        </div>
        {done && <QuietContext.Provider value={{state:{}}}><QuietEventRow item={item}/></QuietContext.Provider>}
      </div>
      <NeedsYouActionStrip/>
      <footer style={{margin:'12px 20px 16px',padding:14,height:82,background:'var(--paper-sunken)',borderRadius:14,fontSize:13}}>给 peer-dev 发消息</footer>
    </main>
  </MainMatterContext.Provider>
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
    pill:Math.min(...all('.needs-you-pill').map(contrast)),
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
      assert.equal(await page.locator('.main-review-live-bar').count(),done ? 0 : 1);
      assert.equal(await page.locator('.needs-you-row').count(),done ? 2 : 1);
      const name = 'item514-'+(done?'completed-needs-you':'reviewing')+'-'+(theme==='dark'?'obsidian':'paper');
      await capture(name+'.png');
      const m = await page.evaluate(metrics);
      console.log(name,m);
      assert.ok(m.minimum>=4.5 && m.pill>=(theme==='dark'?7:6));
      assert.equal(m.overflow+m.frames+m.blue,0);
      await page.locator(done ? '.review-done-row' : '.main-review-live-bar').click();
      const target = await page.evaluate(()=>window.opened);
      assert.equal(target.matterId,'m56');
      if (done) assert.equal(target.replyTarget.id,'reply56');
      if (done) {
        await page.locator('.needs-you-row button').last().click();
        assert.deepEqual(await page.evaluate(()=>[window.opened.matterId,window.opened.focusDecision]),['m56',true]);
      }
      await page.locator('.needs-you-row button').first().click();
      assert.deepEqual(await page.evaluate(()=>[window.opened.matterId,window.opened.focusDecision]),['m57',true]);
    }
  }
  await open('awaiting_review');
  assert.match(await page.locator('.main-review-live-bar').innerText(),/已排队等待验收/);
  assert.equal(await page.locator('.matter-review-pulse').count(),0);
  await open('review_failed');
  assert.match(await page.locator('.needs-you-row').last().innerText(),/重试收尾/);
  await page.locator('.needs-you-row button').last().click();
  assert.deepEqual(await page.evaluate(()=>[window.opened.matterId,window.opened.focusDecision]),['m56',true]);
  await open('empty');
  await page.locator('main').waitFor();
  assert.equal(await page.locator('.needs-you-stack,.main-review-live-bar').count(),0);
});
