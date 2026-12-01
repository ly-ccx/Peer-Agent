import assert from 'node:assert/strict';
import {readFileSync,writeFileSync,renameSync} from 'node:fs';
import path from 'node:path';
import { wheelBotConversation } from './bot-reply-details-checks.mjs';

export async function checkBotProgressiveLoading({page,until,report,captureDirectory,commandFile}) {
  const original=JSON.parse(readFileSync(commandFile,'utf8'));let seq=original.seq;
  const mode=(interactionReadMode,silent=false)=>{writeFileSync(commandFile+'.next',JSON.stringify({...original,seq:++seq,interactionReadMode,silent}));renameSync(commandFile+'.next',commandFile);};
  const ids=()=>page.locator('[id^="bot-msg-"]').evaluateAll(nodes=>nodes.map(n=>n.id));
  // Keep the canonical visible text and DOM identity when optional task facts fail.
  await page.locator('.bot-thread[aria-busy="false"]').waitFor();
  await wheelBotConversation(page, -1);
  const anchor = await page.waitForFunction(() => {
    const thread = document.querySelector('.bot-thread[aria-busy="false"]');
    if (!thread) return null;
    const viewport = thread.getBoundingClientRect();
    return [...thread.querySelectorAll('[id^="bot-msg-"]')].find(node => {
      const box = node.getBoundingClientRect();
      return box.height > 0 && box.top >= viewport.top && box.bottom <= viewport.bottom;
    });
  });
  const id = await anchor.evaluate(node => node.id);
  const stillMounted = () => anchor.evaluate(node => node.isConnected && document.getElementById(node.id) === node);
  mode('cards');await page.getByText('任务状态暂不可用，已有对话仍可阅读。',{exact:true}).waitFor();
  assert.ok(await stillMounted(), `optional facts must keep visible message ${id}`);
  assert.equal(await page.getByText('对话没有加载出来',{exact:true}).count(),0);
  await page.screenshot({path:path.join(captureDirectory,'conversation-cards-failed-dark.png')});
  mode('all');await page.getByText('新消息暂未刷新，已保留当前对话。',{exact:true}).waitFor();
  assert.ok(await stillMounted(), `failed refresh must keep visible message ${id}`);
  assert.ok((await ids()).length>0);
  await anchor.dispose();
  await page.screenshot({path:path.join(captureDirectory,'conversation-refresh-failed-dark.png')});
  await page.locator('.bot-row').filter({has:page.locator('.bot-row-name',{hasText:'project-001'})}).click();
  await page.locator('.bot-row').filter({has:page.locator('.bot-row-name',{hasText:'project-000'})}).click();
  await page.getByText('对话没有加载出来',{exact:true}).waitFor();
  assert.equal(await page.getByText('任务状态暂不可用，已有对话仍可阅读。',{exact:true}).count(),0,'initial failure must not claim that prior messages are readable');
  await page.setViewportSize({width:760,height:780});await page.evaluate(()=>{document.documentElement.dataset.theme='light';});
  await page.locator('.bot-thread-failed button').evaluate(async button=>{
    getComputedStyle(button).color;
    await Promise.all(button.getAnimations().map(animation=>animation.finished.catch(()=>{})));
  });
  await page.screenshot({path:path.join(captureDirectory,'conversation-initial-failed-light.png')});
  // Simulate the read service becoming available when the user retries. Until
  // the real click, background refreshes still see the same controlled fault.
  let retrySelected = false;
  await page.exposeBinding('rcRestoreConversationReads', () => {
    mode('', true);
    retrySelected = true;
  });
  const retry = page.locator('.bot-thread-failed').getByRole('button', { name: '重试', exact: true });
  await retry.evaluate(button => button.addEventListener('click', event => {
    if (event.isTrusted) void window.rcRestoreConversationReads();
  }, { capture: true, once: true }));
  await retry.click();
  await until(() => retrySelected, Boolean);
  await until(()=>page.locator('[id^="bot-msg-"]').count(),count=>count>0);
  await until(()=>page.locator('.bot-thread-error, .bot-thread-feedback').count(),count=>count===0);
  await page.screenshot({path:path.join(captureDirectory,'conversation-recovered-light.png')});
  // The next scenario needs normal task-change notifications again.
  mode('');
  report.progressiveLoading={cardsFailureKeepsMessages:true,refreshFailureKeepsMessages:true,initialFailureIsExplicit:true,retryRestoresMessages:true};
  await page.setViewportSize({width:1280,height:780});await page.evaluate(()=>{document.documentElement.dataset.theme='dark';});
}
