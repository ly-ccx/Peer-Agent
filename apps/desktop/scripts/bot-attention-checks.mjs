import assert from 'node:assert/strict';
import path from 'node:path';
import { createConversationStore } from '@peer-agent/conversation-store';
import { openBotListSearch } from './bot-reply-details-checks.mjs';
import { closeCompactWorkPanel } from './bot-work-panel-checks.mjs';

/** Production directory, IPC, input queue and real renderer on the writable Bot history. */
export async function checkBotAttention({ page, attentionNative, until, report, captureDirectory, home, bots }) {
  await closeCompactWorkPanel(page);
  await (await openBotListSearch(page)).fill('');
  const store = createConversationStore({ storeDir: path.join(home, 'conversations') });
  const first = bots[0], other = bots[1];
  const largeHistoryMessages = store.getPersistedConversationHistory(first.conversationId).messages.length;
  const signal = () => attentionNative('signal', [first.workspaceId, other.workspaceId]);
  const appendQuestion = (bot, id, content) => store.appendMessage(bot.conversationId, {
    id, kind: 'agent_reply', role: 'assistant', content,
    question: { options: ['保留当前方案', '调整后继续'] },
  });
  const read = workspaceId => page.evaluate(workspaceId => window.peerAgent.projectAgentListAttention(workspaceId ? { workspaceId } : {}), workspaceId);
  const count = async workspaceId => (await read(workspaceId)).items.length;
  // Attention closes on durable enqueue. The input appears in history after the host consumes it.
  async function waitForCommittedAnswer(bot, questionId) {
    const answerTo = `card:question:reply:${questionId}`;
    const answers = await until(
      () => store.getPersistedConversationHistory(bot.conversationId).messages
        .filter(message => message.kind === 'user_input' && message.answerTo === answerTo),
      messages => messages.length > 0,
    );
    assert.equal(answers.length, 1, `Expected one committed answer for ${questionId}`);
    return answers[0];
  }
  appendQuestion(first, 'attention-old-1', '旧问题：是否再次核验报告？');
  appendQuestion(first, 'attention-old-2', '重复问题：是否再次核验报告？');
  appendQuestion(first, 'attention-current', '选择这次交付的处理方式；前面的旧问题已经收尾。');
  appendQuestion(other, 'attention-other', '另一台机器人的独立决定，不能被第一个机器人的回答关闭。');
  await signal();
  await until(async () => (await read(first.workspaceId)).items.filter(item => item.kind === 'question').length, n => n === 1);
  const firstTotal = await count(first.workspaceId);
  const firstRow = page.locator(`.bot-row[id="bot-row-${first.workspaceId}"]`);
  const firstBadge = firstRow.locator('.bot-badge');
  await until(() => firstBadge.allTextContents(), badges => badges.length === 1
    && Number.parseInt(badges[0], 10) === firstTotal);
  await firstBadge.focus(); await page.keyboard.press('Enter');
  const panel = page.getByRole('dialog', { name: '需要你处理', exact: true }); await panel.waitFor();
  await until(() => panel.locator('.bot-attention-item').count(), count => count === firstTotal);
  assert.match(await panel.innerText(), /这次交付的处理方式/);
  assert.doesNotMatch(await panel.innerText(), /旧问题：|重复问题：/);
  await page.setViewportSize({ width: 1280, height: 860 }); await page.evaluate(() => { document.documentElement.dataset.theme = 'dark'; });
  await page.screenshot({ path: path.join(captureDirectory, 'attention-1280-dark.png'), animations: 'disabled' });
  await page.keyboard.press('Escape'); await panel.waitFor({ state: 'detached' });
  assert.equal(await firstBadge.evaluate(node => document.activeElement === node), true);

  await firstRow.click({ button: 'right' });
  await page.getByRole('menuitem', { name: '置顶到顶部大头像区', exact: true }).click();
  const firstTile = page.locator(`.ws-pin[id="bot-row-${first.workspaceId}"]`);
  const pinnedBadge = firstTile.locator('.bot-badge');
  await pinnedBadge.waitFor({ state: 'visible' });
  assert.equal(Number(await pinnedBadge.textContent()), firstTotal);
  await pinnedBadge.focus();
  await page.keyboard.press('Enter');
  await panel.waitFor();
  await until(() => panel.locator('.bot-attention-item').count(), count => count === firstTotal);
  assert.match(await panel.innerText(), /这次交付的处理方式/);
  await page.keyboard.press('Escape');
  await panel.waitFor({ state: 'detached' });
  assert.equal(await pinnedBadge.evaluate(node => document.activeElement === node), true);
  await firstTile.click({ button: 'right' });
  await page.getByRole('menuitem', { name: '取消置顶', exact: true }).click();
  await attentionNative('failRead');
  const globalButton = page.locator('.bot-sidebar-attention').and(page.getByRole('button', { name: /^待你处理 \d+ 项$/ }));
  await globalButton.click(); await panel.waitFor();
  await panel.getByRole('alert').waitFor();
  // The sheet also refreshes 100ms after a host change. The entrance animation
  // keeps this button unstable until that refresh removes it, so click now.
  await panel.getByRole('button', { name: '重新读取', exact: true }).click({ force: true });
  await until(() => panel.locator('.bot-attention-group').count(), n => n === 2);
  assert.equal(await panel.locator('.bot-attention-group').count(), 2);
  await panel.locator('[data-attention-id="card:question:reply:attention-current"]').getByRole('button', { name: '查看原文并处理', exact: true }).click();
  await panel.waitFor({ state: 'detached' });
  const source = page.locator('#bot-msg-attention-current');
  await source.waitFor(); await source.locator('.bot-question button').first().waitFor({ state: 'visible' });
  assert.match(await source.innerText(), /这次交付的处理方式/);
  const notify = () => attentionNative('notify', { source: 'project-agent-notification', workspaceId: other.workspaceId,
    conversationId: other.conversationId, messageId: 'attention-other' });
  await notify();
  await page.locator('#bot-msg-attention-other.is-anchored').waitFor({ state: 'visible' });
  await firstBadge.click(); await panel.waitFor();
  await panel.locator('[data-attention-id="card:question:reply:attention-current"]').getByRole('button', { name: '查看原文并处理', exact: true }).click();
  await page.locator('#bot-msg-attention-current.is-anchored').waitFor({ state: 'visible' });
  await notify();
  await page.locator('#bot-msg-attention-other.is-anchored').waitFor({ state: 'visible' });
  await globalButton.click(); await panel.waitFor();

  const firstItem = panel.locator('[data-attention-id="card:question:reply:attention-current"]');
  await attentionNative('failInput');
  await firstItem.getByRole('button', { name: '保留当前方案', exact: true }).click();
  await firstItem.getByRole('alert').waitFor(); assert.equal(await count(first.workspaceId), firstTotal);
  await firstItem.getByRole('button', { name: '保留当前方案', exact: true }).click();
  await until(async () => (await read(first.workspaceId)).items.some(item => item.messageId === 'attention-current'), exists => !exists);
  assert.equal(await count(other.workspaceId), 1);
  await waitForCommittedAnswer(first, 'attention-current');
  const late = await page.evaluate(workspaceId => window.peerAgent.projectAgentSubmitInput({ workspaceId, inputId: 'attention-late',
    text: '过期旧选项', answerTo: 'card:question:reply:attention-old-1' }), first.workspaceId);
  assert.equal(late.code, 'QUESTION_CLOSED');
  // Other scenarios deliberately retain unrelated permission facts. Keep those facts; scope the next steps to the second bot.
  await page.keyboard.press('Escape'); await panel.waitFor({ state: 'detached' });
  const otherRow = page.locator('.bot-row').filter({ has: page.locator('.bot-row-name', { hasText: 'project-001' }) });
  await otherRow.locator('.bot-badge').click(); await panel.waitFor();

  // A new question arriving while the sheet is open replaces its predecessor in place.
  appendQuestion(other, 'attention-newer', '新的决定取代旧决定；这次只保留这一条。'); await signal();
  await until(() => panel.locator('[data-attention-id="card:question:reply:attention-newer"]').count(), n => n === 1);
  assert.equal(await panel.locator('[data-attention-id="card:question:reply:attention-other"]').count(), 0);
  await page.setViewportSize({ width: 760, height: 860 }); await page.evaluate(() => { document.documentElement.dataset.theme = 'light'; });
  assert.equal(await panel.evaluate(node => node.scrollWidth <= node.clientWidth + 1), true);
  await page.screenshot({ path: path.join(captureDirectory, 'attention-760-light.png'), animations: 'disabled' });
  await panel.getByRole('button', { name: '调整后继续', exact: true }).click();
  await until(() => count(other.workspaceId), n => n === 0);
  await panel.getByText('暂时没有需要你处理的事项', { exact: true }).waitFor();
  await page.screenshot({ path: path.join(captureDirectory, 'attention-empty-light.png'), animations: 'disabled' });
  const { id: answeredId } = await waitForCommittedAnswer(other, 'attention-newer');
  await until(() => store.getPersistedConversationHistory(other.conversationId).messages.some(m => m.kind === 'agent_reply'
    && (m.replyTo || m.meta?.replyTo || []).includes(answeredId)), Boolean);
  // The reply may be visible before the native turn commits its stop. The
  // isolated writer must respect that fence and start the expiry after it clears.
  await until(() => {
    try {
      store.appendMessage(other.conversationId, { id: 'attention-deadline', kind: 'agent_reply', role: 'assistant',
        content: '这项限时决定即将失效；过期后不能再提交旧选项。', question: { options: ['限时选择'], expiresAt: new Date(Date.now() + 1800).toISOString() } });
      return true;
    } catch (error) {
      if (error.message !== 'conversation_execution_busy') throw error;
      return false;
    }
  }, Boolean);
  await signal();
  await panel.locator('[data-attention-id="card:question:reply:attention-deadline"]').waitFor();
  await until(() => panel.locator('.bot-attention-item').count(), n => n === 0);
  await panel.getByText('暂时没有需要你处理的事项', { exact: true }).waitFor();
  const expired = await page.evaluate(workspaceId => window.peerAgent.projectAgentSubmitInput({ workspaceId, inputId: 'expired-answer',
    text: '限时选择', answerTo: 'card:question:reply:attention-deadline' }), other.workspaceId);
  assert.equal(expired.code, 'QUESTION_CLOSED');
  await page.screenshot({ path: path.join(captureDirectory, 'attention-expired-light.png'), animations: 'disabled' });

  await page.keyboard.press('Escape'); await panel.waitFor({ state: 'detached' });
  report.attention = { passed: true, realDirectory: true, realQueue: true, duplicateRetired: true, staleClickRejected: true,
    keyboard: true, notificationFocus: true, failureRecovery: true, crossBotIsolation: true, liveReplacement: true, countEqualsDetail: true, pinnedBadge: true, sourceLocated: true, expiresAutomatically: true, largeHistoryMessages };
}
