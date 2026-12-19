import assert from 'node:assert/strict';
import test from 'node:test';
import {writeFile} from 'node:fs/promises';
import {openCraftFixture} from './craft-electron-fixture.mjs';
import {installBotLayout} from './bot-layout-fixture.mjs';

async function retina({page,app},width=1360,height=850) {
  assert.equal(await app.evaluate(({BrowserWindow}) => BrowserWindow.getAllWindows().some(w=>w.isVisible()||w.isFocused())),false);
  const session=await page.context().newCDPSession(page);
  await session.send('Emulation.setDeviceMetricsOverride',{width,height,deviceScaleFactor:2,mobile:false});
  await page.emulateMedia({reducedMotion:'reduce'});
}

async function capture({page,app},name) {
  await page.evaluate(()=>document.fonts.ready);
  await page.waitForFunction(()=>!document.getAnimations().some(a=>a.effect?.getTiming().iterations!==Infinity && a.playState==='running'));
  const metrics=await page.evaluate(()=>{
    const all=s=>Array.from(document.querySelectorAll(s)).filter(el=>el.getClientRects().length);
    const cards=all('.projection-card');
    const focus=getComputedStyle(document.activeElement);
    const rgb=focus.outlineColor.match(/[\d.]+/g)?.map(Number)??[];
    return {width:innerWidth,height:innerHeight,dpr:devicePixelRatio,theme:document.documentElement.dataset.theme,
      overflow:Math.max(document.documentElement.scrollWidth-innerWidth,...all('.projection-card,.projection-footer,.projection-rail,.projection-history,.chat-thread').map(n=>n.scrollWidth-n.clientWidth)),
      borders:cards.filter(n=>parseFloat(getComputedStyle(n).borderTopWidth)>0||n.querySelector('.projection-card')).length,
      focus:focus.outlineColor,blue:focus.outlineStyle!=='none'&&rgb[2]>rgb[0]+12,
      bare:all('.projection-entry .bot-message-author').filter(el=>!el.nextElementSibling?.innerText.trim()).length,
      icons:all('button,summary').filter(el=>/[▸▾‹›×⋯↑✓○→🛡⎇◫]/u.test(el.innerText)).length,
      raw:/peer · completed|verification_failed|\brunning\b|\beffect_unknown\b/.test(document.body.innerText),
      revisions:[...new Set(all('[data-snapshot]').map(el=>el.dataset.snapshot))],
      cardWidths:cards.map(n=>n.getBoundingClientRect().width)};
  });
  console.log(name,metrics);
  assert.equal(await app.evaluate(({BrowserWindow})=>BrowserWindow.getAllWindows().some(w=>w.isVisible()||w.isFocused())),false);
  assert.equal(metrics.dpr,2);
  assert.equal(metrics.overflow+metrics.borders+metrics.bare+metrics.icons,0);
  assert.ok(!metrics.blue&&!metrics.raw&&metrics.revisions.length<=1);
  const path=process.env.PEER_CRAFT_SCREENSHOTS+'/'+name;
  const bytes=await page.screenshot({path:path+'.png',scale:'device'});
  assert.equal(bytes.readUInt32BE(16),metrics.width*2);
  await writeFile(path+'.json',JSON.stringify(metrics,null,2));
}

for(const [theme,key] of [['dark','obsidian'],['light','paper']]) test('ADR 163 hidden '+key,async t=>{
  const host=await openCraftFixture(t,"import './renderer/src/main.tsx';",installBotLayout,{width:1360,height:850,focusable:false,useContentSize:true});
  const {page,open}=host;
  page.on('pageerror',e=>console.error('pageerror',e.message));
  const chat=page.locator('.bot-thread');
  const start=async(view,theme,width=1360,lang='zh-CN')=>{
    await retina(host,width);
    await open('v10-'+view,theme,lang);
    await page.locator('.brand-startup-loader').waitFor({state:'detached'});
    await page.getByText('peer-dev',{exact:true}).first().evaluate(b=>b.click());
    await page.locator('.projection-footer[data-snapshot]').waitFor({state:'attached'});
    await page.locator('.bot-composer textarea').waitFor();
  };
  try {
    {
      await start('failure',theme);
      const failure=chat.locator('.is-failure');
      await failure.locator('[aria-expanded]').click();
      await capture(host,'e01-failure-'+key+'-wide');
      await failure.locator('.projection-primary').evaluate(b=>{b.click();b.click();});
      assert.equal(await page.evaluate(()=>window.commands.length),1);
      await failure.filter({hasText:'正在重试'}).waitFor();
      await failure.filter({hasText:'未能读取模型配置，消息已保留'}).waitFor();
      assert.equal(await failure.count(),1);
      await page.locator('.bot-composer textarea').fill('保留这条尚未发送的草稿');
      await failure.locator('.projection-primary').click();
      await page.locator('.projection-note').filter({hasText:'状态已变化'}).waitFor();
      assert.equal(await page.locator('.bot-composer textarea').inputValue(),'保留这条尚未发送的草稿');
      await page.locator('.bot-composer textarea').fill('');
      // Wait for the real draft guard to finish flushing before navigating.
      await page.waitForFunction(()=>window.dispatchEvent(new Event('beforeunload',{cancelable:true})));
      await start('failure',theme,960);
      await failure.locator('[aria-expanded]').click();
      if(theme==='dark')await capture(host,'e01-failure-obsidian-narrow');
      await start('silent',theme);
      await chat.locator('.projection-rail').filter({hasText:'无需回复'}).waitFor();
      assert.equal(await chat.locator('.projection-entry').count(),0);
      await start('preack',theme);
      if(await page.locator('[data-work-panel-open="false"]').count())await page.locator('.bot-work-panel-toggle').click();
      await page.locator('.bot-work-panel .projection-card').first().waitFor();
      await page.locator('.needs-you-bar button').focus();
      await page.keyboard.press('Shift+Tab'); await page.keyboard.press('Tab');
      if(theme==='dark')await capture(host,'e02-projection-preack-obsidian');
      await chat.locator('.projection-primary').click();
      await chat.locator('.projection-card p').waitFor();
      assert.equal(await chat.locator('.projection-card').count(),1);
      assert.equal(await chat.locator('.projection-rail [data-result]').count(),0);
      await chat.locator('.projection-rail button').click();
      assert.equal(await chat.locator('.projection-rail [data-result]').count(),1);
      await capture(host,'e02-projection-acked-'+key);
      await start('history',theme);
      await chat.locator('.projection-card header button').click();
      const archive=page.locator('aside.projection-history');
      await page.locator('.matter-ledger-tools .projection-history button').click();
      await archive.getByText('查看更多').click();
      await archive.getByText('原始核对记录已归档。').waitFor();
      assert.equal(await archive.locator('textarea,input,[contenteditable]').count(),0);
      await capture(host,'e02-archive-and-sibling-'+key);
      for(const source of ['a','b']){
        if(source==='b'){
          await start('history',theme);
          await page.evaluate(()=>{window.source='b';});
          await chat.locator('.projection-card header button').click();
        }
        await page.getByText('定位原消息').first().click();
        await page.locator('#bot-msg-anchor-'+source+'.is-anchored').waitFor();
        assert.deepEqual(await page.evaluate(()=>window.commands.map(q=>[q.sourceConversationId,q.messageId])),[[source,'same']]);
      }
      await start('preack',theme,1360,'en-US');
      await page.getByText('Needs you',{exact:true}).first().waitFor();
      assert.match(await chat.innerText(),/Run finished, finalization unavailable/);
      await start('quarantine',theme);
      await page.locator('.projection-note').waitFor();
      const send=page.locator('.bot-composer button[type=submit]');
      await page.locator('.bot-composer textarea').fill('核对历史记录');
      assert.ok(await send.isDisabled());
      assert.equal(await page.locator('.needs-you-bar,.projection-primary').count(),0);
      await capture(host,'quarantine-readonly-'+key);
      await page.evaluate(()=>{window.allowed=true;});
      await page.locator('.projection-note button').click();
      await chat.locator('.projection-primary').click();
      await page.locator('.projection-note').filter({hasText:'结果仍待核验'}).waitFor();
      assert.deepEqual(await page.evaluate(()=>window.commands.map(q=>[q.actionId,q.expectedVersion])),[['check',4]]);
      assert.ok(await send.isDisabled());
      await page.locator('.bot-composer textarea').fill('');
      await page.getByText('今日安排',{exact:true}).first().click();
      await page.locator('.projection-note').waitFor({state:'detached'});
      await page.locator('.projection-footer[data-snapshot]').waitFor({state:'attached'});
      await page.locator('.bot-composer textarea:enabled').fill('核对历史记录');
      await page.waitForFunction(()=>!document.querySelector('.bot-composer button[type=submit]')?.disabled);
      await page.locator('.bot-composer textarea').fill('');
    }
  }catch(e){console.error(e);console.log((await page.locator('body').innerText()).slice(0,1200));throw e;} finally {await host.app.evaluate(({BrowserWindow})=>BrowserWindow.getAllWindows().forEach(w=>w.destroy()));}
});

function installWorker() {
  const handlers={};
  window.emit=(name,event)=>handlers[name](event);
  window.peerAgent=new Proxy({
    conversationsGet:async()=>({messages:[]}),
    chatStreamReattach:async()=>window.restore,
  },{get:(o,key)=>key in o ? o[key] : String(key).startsWith('on') ? fn=>{handlers[key]=fn;return ()=>{};} : async()=>({ok:false})});
}

const worker = `
import React from 'react';
import { createRoot } from 'react-dom/client';
import {createI18n} from '@peer-agent/i18n';
import {conversationStore as store} from './renderer/src/chat/state/conversationStore.ts';
import {useConversationStreamRouter} from './renderer/src/chat/hooks/useConversationStreamRouter.ts';
import {ReadOnlyConversationView} from './renderer/src/project-agent/drawer/ReadOnlyConversationView.tsx';
import {WorkerProgress} from './renderer/src/project-agent/matter/Finalization.tsx';
import './renderer/src/styles.css';
document.documentElement.dataset.theme='dark';
const i18n=createI18n('zh-CN');
window.store=store;
function Transcript(){
  useConversationStreamRouter({activeConversationId:null,onConversationUpdated:()=>{}});
  return <main style={{background:'var(--paper-base)',color:'var(--graphite-base)',height:'100vh',display:'flex',flexDirection:'column',padding:24}}>
    <ReadOnlyConversationView conversationId="w" showHeader title="核对任务 #58 的交付记录" isZh i18n={i18n}/>
    <WorkerProgress conversationId="w" zh value={{phase:'streaming',chars:35,elapsedMs:1200}}/>
  </main>
}
createRoot(document.getElementById('root')).render(<Transcript/>);`;

test('E03 worker delta replay through the production router and transcript',async t=>{
  const host=await openCraftFixture(t,worker,installWorker,{width:1060,height:680,focusable:false,useContentSize:true});
  const {page}=host;
  page.on('pageerror',e=>console.error(e.message));
  await retina(host,1060,680);
  await page.locator('.worker-progress').waitFor();
  const text=await page.evaluate(async()=>{
    const frame=()=>new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve)));
    const base={conversationId:'w',streamId:'worker-58'};
    const first='正在逐项核对交付记录。', second='已检查七份报告，发现两处缺失。📌 接下来核对原始引用。';
    let rev=0;
    const emit=(kind,payload)=>window.emit('onChatStream'+kind,{...base,streamRevision:++rev,...payload});
    for(const content of first){emit('Delta',{content});await frame();}
    emit('ToolCall',{toolCallId:'audit',tool:'read_file',displayName:'读取交付记录',args:{path:'report.md'}});
    emit('ToolResult',{toolCallId:'audit',result:'已读取七份报告'});
    await frame();
    const tail=window.store.getSnapshot('w').messages.at(-1);
    if(tail.content!==first||!tail.segments.some(s=>s.type==='tool-call'))throw Error(JSON.stringify(tail));
    window.store.setState('w',{isStreaming:false,streamId:null});
    window.restore={...base,isStreaming:true,streamRevision:rev,segments:tail.segments,accumulatedText:first,accumulatedThinking:''};
    await window.store.reattachWorker('w',()=>window.peerAgent.chatStreamReattach({conversationId:'w'}));
    window.emit('onChatStreamDelta',{...base,streamRevision:rev,content:'重复'});
    for(const content of second){emit('Delta',{content});await frame();}
    return {actual:window.store.getSnapshot('w').messages.at(-1).content,expected:first+second};
  });
  assert.equal(text.actual,text.expected);
  assert.equal(await page.locator('.worker-progress').count(),0);
  const body=await page.locator('.chat-thread').innerText();
  assert.match(body,/逐项核对交付记录/);assert.match(body,/📌 接下来核对原始引用/);
  assert.doesNotMatch(body,/重复|已接收/);
  await capture(host,'e03-worker-stream-reattach-obsidian');
});
