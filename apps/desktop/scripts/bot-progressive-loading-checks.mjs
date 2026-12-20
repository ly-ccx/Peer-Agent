import assert from 'node:assert/strict';
import {readFileSync,writeFileSync,renameSync} from 'node:fs';
import path from 'node:path';
import { selectBotByName, wheelBotConversation } from './bot-reply-details-checks.mjs';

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
  const refreshFeedback = page.locator('.bot-thread-feedback').filter({
    has: page.getByText('新消息暂未刷新，已保留当前对话。', { exact: true }),
  });
  const initialFailure = page.getByText('对话没有加载出来', { exact: true });
  mode('all');
  await refreshFeedback.waitFor();
  assert.ok(await stillMounted(), `failed refresh must keep visible message ${id}`);
  assert.ok((await ids()).length>0);
  await anchor.dispose();
  await page.screenshot({path:path.join(captureDirectory,'conversation-refresh-failed-dark.png')});
  await selectBotByName(page, 'project-001');
  await selectBotByName(page, 'project-000');
  await refreshFeedback.waitFor();
  assert.ok((await ids()).includes(id), `a failed read after a warm switch must restore message ${id}`);
  assert.equal(await refreshFeedback.getByRole('button', { name: '重试', exact: true }).isVisible(), true);
  assert.equal(await initialFailure.count(), 0);

  // Start a fresh renderer with the same Bot and the same fault. The warm
  // switch above keeps the prior view, while this visit has no cached timeline.
  await page.reload();
  await page.locator('.bot-row').filter({ has: page.getByText('project-000', { exact: true }) }).waitFor();
  await selectBotByName(page, 'project-000');
  await initialFailure.waitFor();
  assert.deepEqual(await ids(), [], 'a cold failed read has no previously rendered messages');
  assert.equal(await refreshFeedback.count(), 0);
  assert.equal(await page.getByText('任务状态暂不可用，已有对话仍可阅读。',{exact:true}).count(),0,'initial failure must not claim that prior messages are readable');
  await page.setViewportSize({width:760,height:780});await page.evaluate(()=>{document.documentElement.dataset.theme='light';});
  await page.locator('.bot-thread-failed button').evaluate(async button=>{
    getComputedStyle(button).color;
    await Promise.all(button.getAnimations().map(animation=>animation.finished.catch(()=>{})));
  });
  await page.screenshot({path:path.join(captureDirectory,'conversation-initial-failed-light.png')});
  // Restore the read service without notifying the renderer. Its immediate
  // retry must see the available service and the click must recover the view.
  mode('', true);
  await until(() => page.evaluate(workspaceId => window.peerAgent.projectAgentReadConversation({
    workspaceId, view: 'interactions', latest: true, limit: 1, presentationOnly: true,
  }), original.workspaceId), result => result?.ok === true);
  const retry = page.locator('.bot-thread-failed').getByRole('button', { name: '重试', exact: true });
  assert.equal(await page.locator('.bot-work-panel-toggle').getAttribute('aria-expanded'), 'false');
  assert.equal(await page.locator('.bot-work-panel-scrim[data-motion-open="true"]').count(), 0);
  await retry.click();
  await until(()=>page.locator('[id^="bot-msg-"]').count(),count=>count>0);
  await until(()=>page.locator('.bot-thread-error, .bot-thread-feedback').count(),count=>count===0);
  await page.screenshot({path:path.join(captureDirectory,'conversation-recovered-light.png')});
  // The next scenario needs normal task-change notifications again.
  mode('');
  report.progressiveLoading={cardsFailureKeepsMessages:true,refreshFailureKeepsMessages:true,warmSwitchFailureKeepsMessages:true,initialFailureIsExplicit:true,retryRestoresMessages:true};
  await page.setViewportSize({width:1280,height:780});await page.evaluate(()=>{document.documentElement.dataset.theme='dark';});
}
