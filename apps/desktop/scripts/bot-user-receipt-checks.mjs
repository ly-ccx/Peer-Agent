import assert from 'node:assert/strict';
import path from 'node:path';
import { readFileSync, writeFileSync, renameSync } from 'node:fs';
import { createConversationStore } from '@peer-agent/conversation-store';
import { openReplyDetails, closeReplyDetails, openBotListSearch, selectBotByName, scrollToBotMessage } from './bot-reply-details-checks.mjs';

/** One canonical reply referencing three tasks must remain one input acknowledgement. */
export async function checkBotUserReceipt({ page, until, report, captureDirectory, home, bot, commandFile }) {
  const search = await openBotListSearch(page);
  const previousSearch = await search.inputValue();
  await search.press('Escape');
  await selectBotByName(page, 'project-000');
  await page.locator('.bot-thread[aria-busy="false"]').waitFor();
  await page.locator('.bot-thread').focus();
  await page.keyboard.press('Home');
  const latest = page.locator('.bot-thread-latest');
  await latest.waitFor();
  assert.deepEqual(await latest.evaluate(button => {
    const shell = button.closest('.bot-thread-shell');
    const thread = shell.querySelector('.bot-thread');
    const composer = button.closest('.bot-convo')?.querySelector('.bot-composer');
    const buttonRect = button.getBoundingClientRect();
    const shellRect = shell.getBoundingClientRect();
    const threadRect = thread.getBoundingClientRect();
    const composerRect = composer?.getBoundingClientRect();
    return {
      position: getComputedStyle(button).position,
      shellMatchesThreadBottom: Math.abs(threadRect.bottom - shellRect.bottom) <= 1,
      insideShellHorizontally: buttonRect.left >= shellRect.left && buttonRect.right <= shellRect.right,
      insideThreadBottom: buttonRect.top >= threadRect.top && buttonRect.bottom <= threadRect.bottom,
      aboveComposer: !composerRect || buttonRect.bottom <= composerRect.top,
    };
  }), {
    position: 'absolute',
    shellMatchesThreadBottom: true,
    insideShellHorizontally: true,
    insideThreadBottom: true,
    aboveComposer: true,
  }, 'the return-to-latest button floats inside the thread shell without reserving a strip below the viewport');
  const initial = JSON.parse(readFileSync(commandFile, 'utf8'));
  const titles = ['入口样式收尾', '中断原因核查收尾', '设置按钮记录核对'];
  const sessions = titles.map((title, index) => ({ ...initial.sessions[0], sessionId: `receipt-task-${index}`,
    title, status: index === 2 ? 'completed' : 'cancelled', statusLabel: index === 2 ? '已完成' : '已取消',
    report: { summary: `${title}的记录已保留。` } }));
  const store = createConversationStore({ storeDir: path.join(home, 'conversations') });
  // A visible native reply may precede its durable stop. Each seed write must acquire its own fence.
  const appendWhenIdle = message => until(() => {
    try {
      store.appendMessage(bot.conversationId, message);
      return true;
    } catch (error) {
      if (error.message !== 'conversation_execution_busy') throw error;
      return false;
    }
  }, Boolean);
  await appendWhenIdle({ id: 'receipt-input', inputId: 'receipt-input', kind: 'user_input', role: 'user',
    content: '一并收尾：这两项也不再追验收，能关就关' });
  await appendWhenIdle({ id: 'receipt-reply', kind: 'agent_reply', role: 'assistant',
    replyTo: ['receipt-input'], sources: sessions.map(session => session.sessionId),
    content: '收尾结果已经整理。三个关联任务的处理记录保留在回复详情中。' });
  const change = state => { writeFileSync(commandFile + '.next', JSON.stringify(state)); renameSync(commandFile + '.next', commandFile); };
  change({ ...initial, seq: initial.seq + 1, sessions });
  // The fixture writes outside the running host, so it emits no conversation
  // update event. A real navigation must reload it even if this Bot is already selected.
  await (await openBotListSearch(page)).fill('project-001');
  await page.locator('.bot-row').filter({ has: page.locator('.bot-row-name', { hasText: 'project-001' }) }).click();
  await until(() => page.locator('.bot-composer textarea').getAttribute('placeholder'), text => text?.includes('project-001'));
  await page.locator('.bot-search').fill('project-000');
  await page.locator('.bot-row').filter({ has: page.locator('.bot-row-name', { hasText: 'project-000' }) }).click();
  await until(() => page.evaluate(workspaceId => window.peerAgent.projectAgentListSessions({ workspaceId }), bot.workspaceId),
    result => result.sessions?.some(session => session.sessionId === sessions[0].sessionId));
  await until(() => page.evaluate(workspaceId => window.peerAgent.projectAgentReadConversation({ workspaceId, latest: true }), bot.workspaceId),
    result => result.messages?.some(message => message.id === 'receipt-reply'));
  const user = page.locator('#bot-msg-receipt-input');
  const reply = page.locator('#bot-msg-receipt-reply');
  // A warm Bot visit can already be at the tail. If it restores an older
  // reading position, choose latest to mount the newly appended virtual rows.
  await until(async () => await latest.isVisible() || await reply.isVisible(), Boolean);
  if (await latest.isVisible()) await latest.click();
  const cases = [];
  for (const [width, appearance] of [[1280, 'dark'], [760, 'light']]) {
    await page.setViewportSize({ width, height: 860 });
    await page.evaluate(theme => { document.documentElement.dataset.theme = theme; }, appearance);
    await scrollToBotMessage(page, reply);
    await until(() => user.locator('.bot-user-marks').innerText(), text => text === '已回复');
    assert.equal(await user.locator('.bot-user-marks > span').count(), 1);
    assert.equal(await user.locator('.bot-user-marks > button').count(), 0);
    assert.equal(await user.evaluate(node => node.scrollWidth <= node.clientWidth + 1), true);
    await page.mouse.move(1, 1); await page.locator('.bot-composer textarea').focus();
    await page.screenshot({ path: path.join(captureDirectory, `user-receipt-${width}-${appearance}.png`), animations: 'disabled' });
    await openReplyDetails(page, reply);
    const work = page.locator('.bot-reply-details .bot-work-row');
    assert.equal(await work.count(), 3);
    for (const title of titles) assert.ok((await work.allTextContents()).some(text => text.includes(title)));
    // Reply disclosures survive closing the drawer and changing viewport width.
    // Open only a collapsed row; toggling an already-open row hides its action.
    if (!await work.first().evaluate(node => node.open)) {
      const summary = work.first().locator(':scope > summary');
      await summary.focus(); await summary.press('Enter');

    }
    assert.equal(await work.first().evaluate(node => node.open), true);
    const action = work.first().getByRole('button', { name: '查看任务详情', exact: true });
    await action.waitFor({ state: 'visible' });
    await action.focus(); await action.press('Enter');
    const detail = page.locator('.bot-task-workspace');
    const heading = page.locator('.bot-main-head').getByRole('heading', { name: titles[0], exact: true });
    await heading.waitFor();
    await until(() => heading.evaluate(node => node === document.activeElement), Boolean);
    if (width === 760) assert.equal(await page.locator('.bot-resource-layout').getAttribute('data-resource-focus'), 'primary');
    const parent = page.locator('.bot-crumb-parent');
    await parent.focus(); await parent.press('Enter');
    await detail.waitFor({ state: 'hidden' });
    await openReplyDetails(page, reply);
    assert.equal(await page.locator('.bot-reply-details .bot-work-row').first().evaluate(node => node.open), true,
      'reopening reply details preserves the task disclosure state');
    await closeReplyDetails(page);
    cases.push({ width, appearance, singleReceipt: true, sourcesRetained: true, keyboard: true, fits: true });
  }
  const savedReply = store.getPersistedConversationHistory(bot.conversationId).messages.find(message => message.id === 'receipt-reply');
  assert.deepEqual(savedReply.sources, sessions.map(session => session.sessionId));
  change({ ...initial, seq: initial.seq + 2 });
  await (await openBotListSearch(page)).fill(previousSearch);
  report.userReceipt = { singleReceipt: true, noTaskDuplicates: true, sourcesRetained: true, keyboard: true, cases };
}
