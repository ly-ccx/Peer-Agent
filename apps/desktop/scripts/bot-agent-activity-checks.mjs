import assert from 'node:assert/strict';
import path from 'node:path';
import {readFileSync, writeFileSync, renameSync} from 'node:fs';
import {scrollToBotMessage, wheelBotConversation} from './bot-reply-details-checks.mjs';
import {closeCompactWorkPanel} from './bot-work-panel-checks.mjs';

/** Actual production renderer and task navigation over explicit isolated host facts. */
export async function checkBotAgentActivity({page, until, report, captureDirectory, commandFile}) {
  const initial = JSON.parse(readFileSync(commandFile, 'utf8'));
  const command = {...initial, seq: initial.seq + 1, sessions: [
    {...initial.sessions[0], sessionId: 'rc-work-1', title: '实现检查', status: 'waiting_agent', statusLabel: '由主机器人跟进'},
    {...initial.sessions[0], sessionId: 'rc-work-2', title: '独立核验', status: 'verifying', statusLabel: '正在核对结果', verificationProgress: { continuationId: 'rc-review', startedAt: '2026-10-21T00:00:00Z', lastProgressAt: '2026-10-21T00:01:00Z', observationCount: 7, phase: 'ready' }},
  ]};
  writeFileSync(commandFile + '.next', JSON.stringify(command)); renameSync(commandFile + '.next', commandFile);
  const cases = []; let marker;
  for (const [width, appearance] of [[1280, 'dark'], [760, 'light']]) {
    await page.setViewportSize({width, height: 780});
    await page.evaluate(theme => {document.documentElement.dataset.theme = theme;}, appearance);
    // Each stationary row stays at its Agent's first event; later events update it in place.
    const row = page.locator('.bot-agent-activity[data-source-message="rc-message-9980"]');
    // Release follow-latest before revealing a mounted but off-screen virtual row.
    await wheelBotConversation(page, -96);
    await scrollToBotMessage(page, row);
    await until(() => row.innerText(), text => /实现检查.*由主机器人跟进/s.test(text));
    assert.equal(await row.getAttribute('data-agent-session'), 'rc-work-1');
    assert.match(await row.innerText(), /实现检查.*由主机器人跟进/s);
    assert.equal(await page.locator('.bot-agent-activity[data-agent-session="rc-work-1"]').count(),1,'one current state row per Agent');
    assert.equal(await row.locator('svg').count(), 2);
    const identity = target => target.locator('.bot-agent-marker').evaluate(node => ({
      tone: node.dataset.tone, icon: node.dataset.agentIcon, svg: node.querySelector('svg').innerHTML,
    }));
    const current = await identity(row);
    marker ??= current; assert.deepEqual(marker, current);
    const otherRow = page.locator('.bot-agent-activity[data-source-message="rc-message-9977"]');
    assert.equal(await otherRow.getAttribute('data-agent-session'), 'rc-work-2');
    const other = await identity(otherRow);
    assert.equal(await page.locator('#bot-msg-rc-message-9984').count(), 0, 'internal verification progress stays out of the main conversation');
    assert.notEqual(current.icon, other.icon);
    assert.notEqual(current.svg, other.svg);
    assert.equal(await page.locator('.bot-agent-activity[data-agent-session="rc-work-1"][data-agent-state="blocked"]').count(), 1);
    const motion=await otherRow.locator('.bot-agent-marker').evaluate(node=>({animation:getComputedStyle(node).animationName,transform:getComputedStyle(node).transform}));
    assert.doesNotMatch(motion.animation,/hop|bounce/);
    assert.equal(motion.transform,'none');
    assert.equal(await row.evaluate(node => node.scrollWidth <= node.clientWidth), true);
    await page.screenshot({path: path.join(captureDirectory, `agent-activity-${width}-${appearance}.png`), animations: 'disabled'});
    const workspace = page.locator('.bot-task-workspace');
    const header = page.locator('.bot-main-head');
    const parent = header.locator('.bot-crumb-parent');
    await row.focus(); await page.keyboard.press('Enter');
    await header.getByRole('heading', { name: '实现检查', exact: true }).waitFor();
    const status = workspace.locator('.bot-tb-status-text');
    await until(() => status.textContent(), text => text === '由主机器人跟进');
    assert.doesNotMatch(await workspace.innerText(), /需要你的选择/);
    await parent.click();
    await workspace.waitFor({ state: 'hidden' });
    await wheelBotConversation(page, -96);
    await scrollToBotMessage(page, otherRow);
    await until(() => otherRow.innerText(), text => text.includes('已检查 7 项依据'));
    await otherRow.focus(); await page.keyboard.press('Enter');
    await header.getByRole('heading', { name: '独立核验', exact: true }).waitFor();
    await until(() => status.textContent(), text => text === '正在核对结果');
    await page.screenshot({path: path.join(captureDirectory, `agent-activity-detail-${width}-${appearance}.png`), animations: 'disabled'});
    await parent.click();
    await workspace.waitFor({ state: 'hidden' });
    cases.push({width, appearance, named: true, svg: true, stableIdentity: true, distinctShapes: true, legacyReportDeduped: true, singleAgentRow: true, stationaryMarker: true,
      taskDestination: true, humanWaitDistinct: true, verificationProgress: true, fits: true});
  }
  writeFileSync(commandFile + '.next', JSON.stringify({...initial, seq: command.seq + 1})); renameSync(commandFile + '.next', commandFile);
  await closeCompactWorkPanel(page);
  report.agentActivity = {cases, scope: 'Production renderer and IPC with explicit isolated Agent facts; communication/Runner execution tested separately'};
}
