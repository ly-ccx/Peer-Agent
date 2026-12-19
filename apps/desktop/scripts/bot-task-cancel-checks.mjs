import { closeCompactWorkPanel, workPanelSessionEntry, openWorkPanel, openWorkHistory, taskEntry } from './bot-work-panel-checks.mjs';
import assert from 'node:assert/strict';
import { readFileSync, writeFileSync, renameSync } from 'node:fs';
import path from 'node:path';
import { openReplyDetails, closeReplyDetails, scrollToBotMessage, selectBotByName } from './bot-reply-details-checks.mjs';

/** Controlled cancellation receipts at the existing application-service seam; production IPC/UI. */
export async function checkBotTaskCancellation({ page, until, report, captureDirectory, commandFile, openLiveBot = null }) {
  const originalViewport = page.viewportSize() ?? await page.evaluate(() => ({ width: innerWidth, height: innerHeight }));
  const originalTheme = await page.evaluate(() => document.documentElement.dataset.theme);
  await page.evaluate(() => { document.documentElement.dataset.theme = 'dark'; });
  const initial = JSON.parse(readFileSync(commandFile, 'utf8'));
  const first = { ...initial.sessions[0], status: 'waiting_user', statusLabel: '等待你的选择', report: { summary: '等待你的选择' } };
  const other = { ...first, sessionId: 'rc-unrelated-work', title: '另一件正在进行的工作', status: 'running', statusLabel: '正在执行',
    origin: { ...first.origin, anchorMessageId: 'rc-other-input' }, report: { summary: '正在执行另一件工作' } };
  const update = (patch, refreshFacts = true) => {
    const current = JSON.parse(readFileSync(commandFile, 'utf8'));
    writeFileSync(commandFile + '.next', JSON.stringify({ ...current, ...patch, seq: current.seq + Number(refreshFacts) }));
    renameSync(commandFile + '.next', commandFile);
  };
  const release = async (sequence, final = false) => {
    await until(() => JSON.parse(readFileSync(commandFile, 'utf8')).cancelCalls?.length ?? 0, count => count >= sequence);
    const current = JSON.parse(readFileSync(commandFile, 'utf8'));
    const key = final ? 'cancelFinalize' : 'cancelRelease';
    // Stage acknowledgements do not reseed task facts or rewind stopping to waiting.
    update({ [key]: [...(current[key] ?? []), sequence] }, false);
  };
  update({ sessions: [first, other], cancelMode: 'fail', cancelCalls: [], cancelHandshake: true, cancelRelease: [], cancelFinalize: [] });
  const firstRow = await workPanelSessionEntry(page, first);
  const otherRow = await workPanelSessionEntry(page, other);
  assert.match(await firstRow.getAttribute('aria-label'), /等待你的选择/);
  assert.match(await otherRow.innerText(), /另一件正在进行的工作/);
  assert.equal(await firstRow.evaluate(row => row.closest('[data-group]').dataset.group), 'needsYou');
  assert.equal(await otherRow.evaluate(row => row.closest('[data-group]').dataset.group), 'doing');
  await (await taskEntry(page, first, { source: 'active' })).click();
  const workspace = page.locator('.bot-task-workspace');
  const parent = page.locator('.bot-crumb-parent');
  const status = workspace.locator('.bot-tb-status-text');
  const cancelFromTask = workspace.getByRole('button', { name: /^(停止|正在停止…)$/ });
  await page.locator('.bot-main-head').getByRole('heading', { name: first.title, exact: true }).waitFor();
  assert.equal(await cancelFromTask.count(), 1);
  await cancelFromTask.focus(); await page.keyboard.press('Enter');
  await until(() => cancelFromTask.isDisabled(), Boolean);
  await parent.click();
  const reply = page.locator('#bot-msg-rc-message-9999');
  await scrollToBotMessage(page, reply);
  await openReplyDetails(page, reply);
  const historical = page.locator('.bot-reply-details .bot-work-row');
  if (await historical.getAttribute('open') === null) await historical.locator(':scope > summary').click();
  const cancel = historical.locator('.bot-task-cancel button');
  await until(() => cancel.isDisabled(), Boolean);
  await release(1);
  const failure = historical.getByRole('alert');
  await until(() => failure.innerText(), text => text.includes('取消未完成'));
  assert.equal(await historical.getAttribute('data-status'), 'waiting_user');
  assert.equal(await cancel.isEnabled(), true);
  // The alert can arrive mid-reveal. DOM visibility alone does not detect CSS clipping.
  await until(() => historical.evaluate(row => {
    const supportsMotion = CSS.supports('interpolate-size: allow-keywords') && CSS.supports('selector(details::details-content)');
    return !supportsMotion || getComputedStyle(row, '::details-content').overflowY === 'visible';
  }), Boolean, 3000);
  await until(() => failure.evaluate(node => {
    const row = node.closest('details');
    const detail = node.closest('.bot-work-detail');
    if (row.getBoundingClientRect().bottom < detail.getBoundingClientRect().bottom) return false;
    const text = document.createRange();
    text.selectNodeContents(node);
    const lines = [...text.getClientRects()];
    return lines.length > 0 && lines.every(line => {
      const x = (line.left + line.right) / 2;
      return [line.top + 1, line.bottom - 1].every(y => node.contains(document.elementFromPoint(x, y)));
    });
  }), Boolean, 3000);
  await page.screenshot({ path: path.join(captureDirectory, 'task-cancel-failed-dark.png'), animations: 'disabled' });
  update({ cancelMode: 'success' });
  await cancel.click();
  await until(() => cancel.isDisabled(), Boolean);
  assert.equal(await cancel.isDisabled(), true, 'both copies share pending state');
  await cancel.evaluate(button => { button.click(); button.click(); });
  await release(2);
  await until(() => historical.getAttribute('data-status'), value => value === 'cancelled');
  assert.match(await historical.innerText(), /已取消/);
  assert.doesNotMatch(await historical.innerText(), /等待你的选择|等待跟进|主对话中跟进/);
  assert.equal(await historical.locator('.bot-task-cancel button').count(), 0);
  const receipts = JSON.parse(readFileSync(commandFile, 'utf8')).cancelCalls;
  assert.equal(receipts.length, 2, 'failed attempt and one successful retry, no duplicate cancellation');
  assert.ok(receipts.every(call => call.sessionId === first.sessionId && call.workspaceId === initial.workspaceId));
  await page.screenshot({ path: path.join(captureDirectory, 'task-cancelled-dark.png'), animations: 'disabled' });
  await closeReplyDetails(page);
  const archive = await openWorkHistory(page);
  const cancelledRow = await workPanelSessionEntry(page, first, { source: 'history' });
  await until(() => cancelledRow.getAttribute('aria-label'), text => text.includes('已取消'));
  assert.match(await otherRow.textContent(), /另一件正在进行的工作/);
  assert.equal(await otherRow.evaluate(row => row.closest('[data-group]').dataset.group), 'doing');
  assert.equal(await firstRow.count(), 0);
  await archive.locator(':scope > summary').click();
  // A successful stop receipt may precede the final host fact/React commit.
  // Keep the production button mounted in stopping state across several frames.
  update({ sessions: [first, other], cancelMode: 'deferred-status' });
  await until(() => firstRow.getAttribute('aria-label'), text => text.includes('等待你的选择'));
  await (await taskEntry(page, first, { source: 'active' })).click();
  await page.locator('.bot-main-head').getByRole('heading', { name: first.title, exact: true }).waitFor();
  await page.setViewportSize({ width: 760, height: 860 });
  await page.evaluate(() => { document.documentElement.dataset.theme = 'light'; });
  await cancelFromTask.scrollIntoViewIfNeeded();
  assert.equal(await cancelFromTask.count(), 1);
  const fits = await cancelFromTask.evaluate(node => { const a=node.getBoundingClientRect(),b=node.closest('.bot-task-workspace').getBoundingClientRect(); return a.left>=b.left&&a.right<=b.right; });
  assert.equal(fits, true);
  await page.screenshot({ path: path.join(captureDirectory, 'task-cancel-detail-760-light.png'), animations: 'disabled' });
  await cancelFromTask.focus(); await page.keyboard.press('Enter');
  await until(() => cancelFromTask.isDisabled(), Boolean);
  await release(3);
  await until(() => status.innerText(), value => value === '正在停止');
  assert.equal(await cancelFromTask.count(), 1, 'the stop receipt does not remove the action before the final host fact');
  assert.equal(await cancelFromTask.isDisabled(), true);
  await release(3, true);
  await until(() => status.innerText(), value => value === '已取消');
  assert.equal(await cancelFromTask.count(), 0);
  await until(() => parent.evaluate(node => node === document.activeElement), Boolean);
  update({ sessions: [first, other], cancelMode: 'deferred-status' });
  await until(() => status.innerText(), value => value === '等待你的选择');
  await cancelFromTask.focus(); await page.keyboard.press('Enter');
  const followUp = workspace.getByRole('textbox', { name: '围绕当前任务追问', exact: true });
  await followUp.focus();
  await release(4);
  await release(4, true);
  await until(() => status.innerText(), value => value === '已取消');
  assert.equal(await followUp.evaluate(node => node === document.activeElement), true,
    'finishing cancellation must preserve focus deliberately moved during the request');
  await parent.click();
  await page.setViewportSize(originalViewport);
  await page.evaluate(theme => { document.documentElement.dataset.theme = theme; }, originalTheme);
  update({ ...initial, cancelMode: undefined, cancelCalls: undefined, cancelHandshake: undefined, cancelRelease: undefined, cancelFinalize: undefined });
  await until(() => otherRow.count(), count => count === 0);

  // The real Core receipt moves the Matter from the active list to the archive.
  // ADR 163/164 Matter writes require a registered v10 Bot workspace.
  const matterBot = openLiveBot ? await openLiveBot() : null;
  const matterWorkspaceId = matterBot?.workspaceId ?? initial.workspaceId;
  const created = await page.evaluate(workspaceId => window.peerAgent.projectMatter({ method: 'create', workspaceId,
    operationId: crypto.randomUUID(), brief: { title: '核对任务书取消分组', goal: '单独取消这一项', doneMeans: '收到真实取消回执' } }), matterWorkspaceId);
  assert.equal(created.ok, true, JSON.stringify(created));
  await openWorkPanel(page);
  const matterRow = page.locator(`[data-matter-row=${JSON.stringify(created.matterId)}]`);
  await matterRow.click();
  const detail = page.locator('.matter-detail:not([hidden])');
  await detail.waitFor();
  const inlineCancel = detail.getByRole('button', { name: '取消任务书', exact: true });
  if (await inlineCancel.count()) {
    await inlineCancel.click();
  } else {
    await page.locator('.matter-ledger-tools').getByRole('button', { name: '更多操作', exact: true }).click();
    await page.getByRole('menuitem', { name: '取消任务', exact: true }).click();
  }
  await detail.getByRole('button', { name: '确认取消', exact: true }).click();
  await detail.locator('.matter-ledger-status[data-status="cancelled"]').waitFor();
  const timeline = detail.locator('[data-dossier-tab="timeline"]');
  if (await timeline.count()) await timeline.click();
  await detail.locator('.matter-ledger-feed').getByText('用户手动取消', { exact: true }).waitFor();
  await page.locator('.bot-work-panel .matter-ledger-bar, .ws-matter').getByRole('button', { name: '关闭面板', exact: true }).click();
  const matterArchive = await openWorkHistory(page);
  await matterArchive.locator(matterRow).and(page.locator('[data-status="cancelled"]')).waitFor();
  assert.equal(await page.locator('[data-work-matters]').locator(matterRow).count(), 0);
  await closeCompactWorkPanel(page);
  if (matterBot) {
    await selectBotByName(page, 'project-000');
    await openWorkPanel(page);
    assert.equal(await firstRow.count(), 1);
    await closeCompactWorkPanel(page);
  } else {
    assert.equal(await firstRow.count(), 1);
  }
  report.taskCancellation = { panelTaskAction: true, keyboard: true, detailAction: true, sharedPending: true,
    failureRetry: true, failureVisible: true, latestReceipt: true, noDuplicate: true, unrelatedPreserved: true, narrowFits: true,
    deferredStopReceipt: true, focusReturned: true, focusPreserved: true, matterCancelledInCore: true };
}
