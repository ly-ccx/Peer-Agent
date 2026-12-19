import { logicalHistory } from './bot-logical-history.mjs';
import assert from 'node:assert/strict';
import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import { createHash } from 'node:crypto';
import path from 'node:path';
import { openWorkPanel } from './bot-work-panel-checks.mjs';
import { openReplyDetails, closeReplyDetails, selectBotByName, wheelBotConversation } from './bot-reply-details-checks.mjs';
import {
  CLASSIC_IMAGE_INPUT, FIRST_PARAGRAPH, PRIVATE_REASONING, RETRY_INPUT, RETRY_PROVIDER_MESSAGE, SECOND_PARAGRAPH,
  STOP_INPUT, STREAM_INPUT, STREAM_REPLY, WORK_INPUT,
} from './bot-shell-native-model-fixture.mjs';

const tray = page => page.locator('.bot-composer textarea');
const thread = page => page.locator('.bot-thread');
const liveReply = page => page.locator('.bot-live-reply').last();

async function submit(page, text) {
  const composer = tray(page);
  await composer.fill(text);
  await page.locator('.bot-composer button[type="submit"]:not([disabled])').waitFor();
  await composer.press('Enter');
}

function history(home, bot) {
  return logicalHistory(path.join(home, 'conversations', (bot.conversationId ?? bot.workspaceId) + '.jsonl'));
}

function jsonLines(file) {
  return readFileSync(file, 'utf8').trim().split('\n').filter(Boolean).map(line => JSON.parse(line));
}

function wireRequests(model, scenario) {
  return model.requests.filter(request => request.scenario === scenario);
}

export async function checkNativeBotStreaming({ page, model, until, report, captureDirectory }) {
  await submit(page, STREAM_INPUT);
  await until(() => model.streaming(STREAM_INPUT), Boolean);
  model.send(STREAM_INPUT, FIRST_PARAGRAPH);
  const live = liveReply(page);
  const first = live.getByText(FIRST_PARAGRAPH, { exact: true });
  await first.waitFor();
  await first.evaluate(node => { globalThis.rcFirstNativeParagraph = node; });
  const turnId = await live.getAttribute('data-turn-id');
  assert.ok(turnId);
  model.send(STREAM_INPUT, '\n\n' + SECOND_PARAGRAPH);
  await live.getByText(SECOND_PARAGRAPH, { exact: true }).waitFor();
  assert.equal(await first.evaluate(node => {
    const original = globalThis.rcFirstNativeParagraph;
    delete globalThis.rcFirstNativeParagraph;
    return node === original;
  }), true, 'a new paragraph must not remount the preceding one');
  assert.equal(await live.getAttribute('data-turn-id'), turnId);
  assert.equal(await first.evaluate(node => node.getAnimations().filter(animation => animation.playState === 'running').length), 0);
  assert.doesNotMatch(await thread(page).innerText(), new RegExp(PRIVATE_REASONING));
  const originalTheme = await page.evaluate(() => document.documentElement.dataset.theme);
  const originalViewport = page.viewportSize();
  for (const [width, theme] of [[1280, 'dark'], [760, 'light']]) {
    await page.setViewportSize({ width, height: 780 });
    await page.evaluate(value => { document.documentElement.dataset.theme = value; }, theme);
    const geometry = await first.evaluate(node => ({
      fits: node.scrollWidth <= node.clientWidth,
      hasSurface: getComputedStyle(node.closest('.bot-reply-body')).backgroundColor !== 'rgba(0, 0, 0, 0)',
    }));
    assert.deepEqual(geometry, { fits: true, hasSurface: true });
    await live.screenshot({ animations: 'disabled', path: path.join(captureDirectory, `conversation-updates-${theme}.png`) });
  }
  if (originalViewport) await page.setViewportSize(originalViewport);
  await page.evaluate(value => { document.documentElement.dataset.theme = value; }, originalTheme);
  await openReplyDetails(page, live);
  const details = page.locator('.bot-reply-details');
  assert.doesNotMatch(await details.innerText(), new RegExp(PRIVATE_REASONING));
  await wheelBotConversation(page, -400);
  const latest = page.getByRole('button', { name: '回到最新消息', exact: true });
  await latest.waitFor();
  const readingTop = await thread(page).evaluate(node => node.scrollTop);
  model.send(STREAM_INPUT, '\n\n' + STREAM_REPLY);
  await until(async () => (await details.innerText()).includes('项目概况') ||
    (await live.count()) > 0 && (await live.innerText()).includes('项目概况'), Boolean);
  assert.ok(Math.abs(await thread(page).evaluate(node => node.scrollTop) - readingTop) < 2, 'streamed content preserves the reading position');
  assert.equal(await details.isVisible(), true);
  await closeReplyDetails(page);
  if (await latest.isVisible()) await latest.click();
  model.finish(STREAM_INPUT);
  const completed = thread(page).locator('article[data-kind="agent_reply"]').filter({ hasText: '项目概况' });
  await completed.getByText('开始修改前，先核对项目规则。', { exact: true }).waitFor();
  assert.equal(await completed.count(), 1);
  assert.equal(await completed.locator('li').count(), 2);
  assert.match(await completed.innerText(), new RegExp(FIRST_PARAGRAPH));
  assert.equal(wireRequests(model, STREAM_INPUT).length, 1);
  report.nativeStreaming = { turnId, dispatches: 1, incrementalParagraphs: true, keptParagraphIdentity: true, readingPositionPreserved: true,
    noPrivateReasoning: true, markdownDelivered: true };
  report.checks.push('Rust SSE renders incrementally, retains paragraph identity, hides private reasoning and commits one Markdown reply');
}

async function retry(page, bot, turnId) {
  const receipt = await page.evaluate(
    ({ workspaceId, turnId }) => window.peerAgent.projectAgentRetry({ workspaceId, turnId }),
    { workspaceId: bot.workspaceId, turnId },
  );
  assert.equal(receipt.ok, true, JSON.stringify(receipt));
}

export async function checkNativeBotRetry({ page, model, until, report, bot, botName = 'project-000', home, captureDirectory }) {
  const latestFailure = () => history(home, bot).findLast(row => row.card === 'agent_unavailable');
  const previousFailureId = latestFailure()?.id;
  await submit(page, RETRY_INPUT);
  await until(() => wireRequests(model, RETRY_INPUT).some(request => request.finished), Boolean);
  const original = await until(latestFailure, row => Boolean(row && row.id !== previousFailureId));
  assert.ok(original.turnId);
  assert.ok(!JSON.stringify(original).includes(RETRY_PROVIDER_MESSAGE), 'provider free text must stay out of public history');
  const privateFailure = history(home, bot).findLast(
    row => row.kind === 'execution_progress' && row.id === `provider-failure-${original.turnId}`,
  );
  const failureMeta = privateFailure?.diagnostic ?? original.meta;
  const failureSummary = privateFailure?.summary ?? original.content;
  assert.equal(failureMeta?.httpStatus, 400);
  assert.equal(failureMeta?.errorCode, 'model_http_rejected');
  assert.match(failureSummary, /\bHTTP 400 \(model_http_rejected\)/);
  assert.match(failureSummary, /\bprovider_code=invalid_request_error\b/);
  assert.match(failureSummary, /\battempts_used=1\b/);
  assert.ok(
    !JSON.stringify(privateFailure ?? original).includes(RETRY_PROVIDER_MESSAGE),
    'provider free text must stay out of history',
  );
  assert.equal(wireRequests(model, RETRY_INPUT).length, 1, 'HTTP 400 must not be replayed automatically');
  const attemptId = original.meta?.attemptId;
  const failure = attemptId
    ? thread(page).locator(`[data-attempt="${attemptId}"] .projection-card.is-failure`)
    : thread(page).locator(`[data-card-id="card:agent_unavailable:${original.turnId}"]`);
  await failure.getByText(attemptId ? '消息已保留' : '服务未接受这次请求。').waitFor();
  await failure.screenshot({ animations: 'disabled', path: path.join(captureDirectory, 'native-retry-failed.png') });
  await selectBotByName(page, 'project-001');
  await selectBotByName(page, botName);
  assert.equal(wireRequests(model, RETRY_INPUT).length, 1, 'conversation re-entry must not replay a rejected turn');

  // The stored coordination card's continuation button requires a protected
  // Provider checkpoint. This rejection happened before any tool dispatch.
  // Exercise the existing native input retry through the public preload API.
  const turnRow = await until(
    () => history(home, bot).find(row => row.id === original.turnId && row.kind === 'agent_turn'),
    Boolean,
  );
  const traceFile = path.join(home, 'project-runtime', bot.workspaceId, 'turns', original.turnId + '.json');
  const trace = existsSync(traceFile)
    ? JSON.parse(readFileSync(traceFile, 'utf8'))
    : { diagnosticTiming: turnRow.meta?.diagnosticTiming, rounds: turnRow.rounds ?? [] };
  assert.equal(trace.diagnosticTiming?.outcome, 'error');
  assert.deepEqual(trace.rounds, []);
  await retry(page, bot, original.turnId);
  const expected = 'RC scripted reply: ' + RETRY_INPUT;
  await thread(page).getByText(expected, { exact: true }).waitFor();
  // A streamed preview can display the whole text before the commit lands.
  await until(() => history(home, bot).some(row => row.kind === 'agent_reply' && row.content === expected), Boolean);
  const rows = history(home, bot);
  const inputs = rows.filter(row => row.kind === 'user_input' && row.content === RETRY_INPUT);
  assert.equal(inputs.length, 1);
  const replies = rows.filter(row => row.kind === 'agent_reply' && row.replyTo?.includes(inputs[0].id));
  assert.equal(replies.length, 1);
  assert.equal(replies[0].content, expected);
  assert.deepEqual(replies[0].replyTo, [inputs[0].id]);
  assert.notEqual(replies[0].turnId, original.turnId);
  assert.equal(wireRequests(model, RETRY_INPUT).length, 2);
  report.nativeManualRetry = { originalTurnId: original.turnId, replyId: replies[0].id, inputId: inputs[0].id, dispatches: 2, surface: 'preload' };
  report.checks.push('HTTP 400 shows a sanitized rejection and dispatches once before explicit retry through preload IPC commits one replacement reply for the same input');
}

export async function checkNativeBotStop({ page, model, until, report, bot, botName = 'project-000', home, captureDirectory }) {
  await submit(page, STOP_INPUT);
  await until(() => model.streaming(STOP_INPUT), Boolean);
  model.send(STOP_INPUT, FIRST_PARAGRAPH);
  await liveReply(page).getByText(FIRST_PARAGRAPH, { exact: true }).waitFor();
  const composer = tray(page);
  const draft = '停止后保留这份草稿';
  await composer.fill(draft);
  const stop = page.getByRole('button', { name: '停止生成', exact: true });
  await composer.focus();
  for (let step = 0; step < 12 && !await stop.evaluate(node => document.activeElement === node); step++) {
    await page.keyboard.press('Tab');
  }
  assert.equal(await stop.evaluate(node => document.activeElement === node && node.matches(':focus-visible')), true);
  assert.equal(await stop.evaluate(node => getComputedStyle(node).outlineStyle), 'solid');
  await stop.press('Enter');
  const stopped = thread(page).locator('.bot-stopped-reply').last();
  await stopped.getByText('已停止当前回复；可点击重试继续。', { exact: true }).waitFor();
  assert.equal(await composer.inputValue(), draft);
  assert.equal(await stop.count(), 0);
  await until(() => wireRequests(model, STOP_INPUT)[0]?.disconnected, Boolean);
  const original = await until(() => history(home, bot).findLast(row => row.card === 'agent_stopped'), Boolean);
  assert.ok(original.turnId);
  await selectBotByName(page, 'project-001');
  await selectBotByName(page, botName);
  assert.equal(wireRequests(model, STOP_INPUT).length, 1);
  await stopped.waitFor();
  assert.equal(await composer.inputValue(), draft);
  const retryButton = stopped.getByRole('button', { name: '重试', exact: true });
  await retryButton.waitFor();
  await until(() => retryButton.isEnabled(), Boolean);
  // Start in the same reply after re-entry settles. Sidebar focus restoration
  // can run while the Composer is mounting, independent of this tab order.
  const article = stopped.locator('xpath=ancestor::article[1]');
  assert.equal(await article.locator('.bot-trace-inline').count(), 0, 'stop before tool dispatch has no tool trace');
  const process = article.locator('.bot-message-action-details');
  await process.focus();
  assert.equal(await process.evaluate(node => document.activeElement === node), true);
  for (let step = 0; step < 4 && !await retryButton.evaluate(node => document.activeElement === node); step++) {
    await page.keyboard.press('Shift+Tab');
  }
  assert.equal(await retryButton.evaluate(node => document.activeElement === node && node.matches(':focus-visible')), true);
  const metrics = {};
  for (const theme of ['light', 'dark']) {
    const originalTheme = await page.evaluate(theme => {
      const originalTheme = document.documentElement.dataset.theme;
      document.documentElement.dataset.theme = theme;
      return originalTheme;
    }, theme);
    try {
      await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
      metrics[theme] = await retryButton.evaluate(node => {
        const style = getComputedStyle(node);
        const { width, height } = node.getBoundingClientRect();
        return { width, height, color: style.color, outlineStyle: style.outlineStyle,
          fontSize: style.fontSize, focused: document.activeElement === node, enabled: !node.disabled };
      });
      assert.ok(metrics[theme].width > 0 && metrics[theme].height > 0 && metrics[theme].focused && metrics[theme].enabled);
      assert.equal(metrics[theme].outlineStyle, 'solid');
      const file = theme === 'light' ? 'stop-card-paper.png' : 'stop-card-obsidian.png';
      await page.screenshot({ animations: 'disabled', path: path.join(captureDirectory, file) });
    } finally {
      await page.evaluate(originalTheme => {
        if (originalTheme) document.documentElement.dataset.theme = originalTheme;
        else delete document.documentElement.dataset.theme;
      }, originalTheme);
    }
  }
  await retryButton.press('Enter');
  const expected = 'RC scripted reply: ' + STOP_INPUT;
  await thread(page).getByText(expected, { exact: true }).waitFor();
  const rows = await until(() => history(home, bot), messages => messages.some(row => row.kind === 'agent_reply' && row.content === expected));
  const inputs = rows.filter(row => row.kind === 'user_input' && row.content === STOP_INPUT);
  const replies = rows.filter(row => row.kind === 'agent_reply' && row.content === expected);
  assert.equal(inputs.length, 1);
  assert.equal(replies.length, 1);
  assert.deepEqual(replies[0].replyTo, [inputs[0].id]);
  assert.equal(wireRequests(model, STOP_INPUT).length, 2);
  await composer.fill('');
  // Closing a dirty renderer can race Electron's beforeunload checkpoint.
  // Read the persisted draft receipt before ending this isolated fixture.
  await until(() => page.evaluate(async workspaceId => {
    const draft = await window.peerAgent.projectAgentReadInputDraft({ workspaceId, surface: 'desktop' });
    return draft?.ok && draft.snapshot.draft.text === '' && draft.snapshot.pending.length === 0;
  }, bot.workspaceId), Boolean);
  report.nativeStop = { originalTurnId: original.turnId, replyId: replies[0].id, stoppedOnWire: true, draftPreserved: true, dispatches: 2, retryButton: metrics };
  report.checks.push('keyboard stop cancels the physical SSE request, preserves the draft and requires explicit retry of the original input');
}

async function checkMatterDelivery(page, matterId, completion) {
  await openWorkPanel(page);
  const row = page.locator(`[data-matter-row="${matterId}"]`);
  if (!await row.count()) {
    const historyBtn = page.locator('.bot-work-panel-history');
    if (await historyBtn.isVisible()) await historyBtn.click();
  }
  await row.waitFor({ state: 'visible' });
  await row.click();
  const dossier = page.locator('.bot-work-panel .matter-detail-layer, .ws-matter');
  await dossier.getByText(completion, { exact: true }).waitFor();
  await dossier.getByRole('button', { name: '关闭面板', exact: true }).click();
}

export async function checkNativeBotInterruptedQueue({ page, model, until, report, bots, home, captureDirectory }) {
  const matterId = await checkNativeBotWork({ page, model, until, report, bot: bots[2], home, captureDirectory });
  const delivery = '项目说明已核对，找到 RC_FIXTURE_OK。';
  const assertThreadOrder = async texts => {
    const lines = await thread(page).locator('.bot-thread-row').allTextContents();
    const positions = texts.map(text => lines.findLastIndex(line => line.includes(text)));
    assert.ok(positions.every((position, index) => position >= 0
      && (index === 0 || position > positions[index - 1])), JSON.stringify({texts, positions}));
    assert.equal(await thread(page).locator('.bot-thread-row').last().locator('.bot-separator').count(), 0);
  };
  await selectBotByName(page, 'project-001');
  await thread(page).getByText('后台任务已交付，结论在这里。', { exact: true }).waitFor();
  await assertThreadOrder(['重试顺序验证', '正在重新核对。', '后台任务已交付，结论在这里。']);
  const preview = page.locator('.bot-row').filter({ has: page.locator('.bot-row-name', { hasText: 'project-001' }) });
  assert.match(await preview.innerText(), /后台任务已交付/);
  assert.doesNotMatch(await preview.innerText(), /NO_REPLY/);
  assert.equal(await thread(page).locator('.bot-separator').count(), 1);
  await page.screenshot({ animations: 'disabled', path: path.join(captureDirectory, 'ordered-delivery-timestamp.png') });
  await selectBotByName(page, 'project-002');
  await assertThreadOrder([WORK_INPUT, '正在核对项目说明。']);
  await checkMatterDelivery(page, matterId, existsSync(path.join(home, 'conversations', matterId + '.jsonl'))
    ? delivery : '已读取项目说明并核对 RC_FIXTURE_OK。');
  await page.screenshot({ animations: 'disabled', path: path.join(captureDirectory, 'background-delivery-after-reopen.png') });

  const bot = bots[0];
  await selectBotByName(page, 'project-000');
  await submit(page, STOP_INPUT);
  await until(() => model.streaming(STOP_INPUT), Boolean);
  model.send(STOP_INPUT, FIRST_PARAGRAPH);
  await liveReply(page).getByText(FIRST_PARAGRAPH, { exact: true }).waitFor();
  for (const input of ['?', '啥情况?']) await submit(page, input);
  await thread(page).getByText('已收到 · 等待处理', { exact: true }).last().waitFor();
  await assertThreadOrder([STOP_INPUT, FIRST_PARAGRAPH, '啥情况?']);
  await page.screenshot({ animations: 'disabled', path: path.join(captureDirectory, 'queued-followups-during-reply.png') });

  await page.getByRole('button', { name: '停止生成', exact: true }).click();
  for (const text of ['RC scripted reply: ?', 'RC scripted reply: 啥情况?']) {
    await thread(page).getByText(text, { exact: true }).waitFor();
  }
  const followups = ['?', '啥情况?'];
  const rows = await until(() => history(home, bot), messages => followups.every(text => {
    const input = messages.findLast(row => row.kind === 'user_input' && row.content === text);
    return input && messages.some(row => row.kind === 'agent_reply' && row.replyTo?.includes(input.id));
  }));
  const stopped = rows.findLast(row => row.card === 'agent_stopped');
  assert.ok(stopped);
  for (const text of followups) {
    const input = rows.findLast(row => row.kind === 'user_input' && row.content === text);
    assert.ok(input);
    assert.deepEqual(rows.filter(row => row.kind === 'agent_reply' && row.replyTo?.includes(input.id))
      .map(row => row.content), ['RC scripted reply: ' + text]);
    assert.equal(wireRequests(model, text).length, 1);
  }
  assert.equal(wireRequests(model, STOP_INPUT).length, 1);
  await selectBotByName(page, 'project-001');
  await selectBotByName(page, 'project-000');
  await thread(page).getByText('RC scripted reply: 啥情况?', { exact: true }).waitFor();
  await assertThreadOrder([STOP_INPUT, '已停止当前回复', 'RC scripted reply: ?', 'RC scripted reply: 啥情况?']);
  await page.screenshot({ animations: 'disabled', path: path.join(captureDirectory, 'followups-answered-after-stop.png') });
  report.checks.push('Native background delivery stays in timeline order on reopen and two queued receipts each receive one reply after stopping the preceding stream.');
}

export async function checkNativeBotWork({ page, model, until, report, bot, botName = 'project-002', returnBotName = 'project-000', home, captureDirectory }) {
  await selectBotByName(page, botName);
  const composer = tray(page);
  const completion = '项目说明已核对，找到 RC_FIXTURE_OK。';
  await submit(page, WORK_INPUT);
  await thread(page).getByText('正在核对项目说明。', { exact: true }).waitFor();
  const parent = history(home, bot);
  const inputs = parent.filter(row => row.kind === 'user_input' && row.content === WORK_INPUT);
  assert.equal(inputs.length, 1);
  const [input] = inputs;
  const children = await until(async () => {
    const result = await page.evaluate(workspaceId => window.peerAgent.projectAgentListSessions({ workspaceId, includeMatterOwners: true }), bot.workspaceId);
    assert.equal(result.ok, true, JSON.stringify(result));
    return result.sessions.filter(session => session.origin?.anchorMessageIds?.includes(input.id));
  }, sessions => sessions.some(session => session.title === '核对项目说明'));
  assert.equal(children.length, 1, 'one child session for the durable user input');
  const [child] = children;
  const matterId = child.matterId;
  assert.ok(matterId);
  const workerReport = '已读取项目说明并核对 RC_FIXTURE_OK。';
  const dossierFile = path.join(home, 'conversations', matterId + '.jsonl');
  const deliveries = await until(() => {
    const sourceRows = existsSync(dossierFile) ? logicalHistory(dossierFile) : history(home, bot);
    return sourceRows.filter(row => row.kind === 'agent_reply' && row.content === completion);
  }, rows => rows.length > 0);
  assert.equal(deliveries.length, 1, 'one durable completion reply');
  const matterDetail = await until(
    () => page.evaluate(({ workspaceId, matterId }) => window.peerAgent.projectMatter({
      method: 'get', workspaceId, matterId,
    }), { workspaceId: bot.workspaceId, matterId }),
    res => res?.ok && res.runs?.some(run => run.sessionId === child.sessionId && run.executionOutcome === 'completed'),
  );
  const settledRun = matterDetail.runs.find(run => run.sessionId === child.sessionId);
  assert.ok(settledRun, JSON.stringify(matterDetail));
  assert.equal(settledRun.verificationStatus, 'passed');
  await checkMatterDelivery(page, matterId, existsSync(dossierFile) ? completion : workerReport);
  const inboxFile = path.join(home, 'project-runtime', bot.workspaceId, 'inbox.jsonl');
  const terminalEvents = existsSync(inboxFile)
    ? jsonLines(inboxFile).filter(event => event.kind === 'session_ended' && event.sessionId === child.sessionId)
    : [];
  if (existsSync(dossierFile)) {
    assert.equal(terminalEvents.length, 1);
    assert.deepEqual(deliveries[0].sources, [child.sessionId]);
  }
  const workerRequest = model.requests.find(request => request.scenario.startsWith('Delegated Task: 核对项目说明'));
  assert.ok(workerRequest);
  const planFile = path.join(home, 'goal-plans', child.planId + '.json');
  const plan = existsSync(planFile) ? JSON.parse(readFileSync(planFile, 'utf8')) : null;
  const frozenWorker = plan?.delegationOrigin?.modelSelection?.worker ?? child.origin?.modelSelection?.worker;
  if (frozenWorker) {
    assert.deepEqual(child.origin.modelSelection.worker, frozenWorker);
    assert.equal(workerRequest.model, frozenWorker.modelId);
    assert.equal(workerRequest.effort, frozenWorker.reasoningEffort);
  }
  const workerConversationId = plan?.delegationOrigin?.workerConversationId ?? settledRun.workerConversationId;
  assert.ok(workerConversationId, 'settled run must carry workerConversationId');
  const rows = history(home, { conversationId: workerConversationId });
  const reads = rows.flatMap(row => (row.segments || []).filter(segment => segment.type === 'tool-call' && segment.tool === 'read_file')
    .map(segment => ({ segment, grant: row.permissionGrants?.find(item => item.toolCallId === segment.toolCallId) })));
  assert.equal(reads.length, 1);
  const [{ segment, grant }] = reads;
  assert.equal(segment.result.status, 'success');
  assert.match(segment.result.output.content, /RC_FIXTURE_OK/);
  assert.equal(grant?.granted, true);
  assert.equal(segment.result.capabilityId, 'local.file.read');
  assert.equal(segment.result.evidence.toolCallId, segment.toolCallId);
  assert.equal(segment.result.evidence.permissionGrantId, grant.grantId);
  assert.equal(segment.result.evidence.hostPlanId, child.planId);
  // ADR 152 D1 resolves the committed Tool Call, Result and Grant through the owning Plan.
  const evidenceRef = `tool-result://${segment.toolCallId}`;
  const context = { workspaceId: bot.workspaceId, matterId, task: { planId: child.planId, sessionId: child.sessionId } };
  const evidence = await page.evaluate(params => window.peerAgent.projectAgentReadEvidence(params), { evidenceRef, context });
  assert.equal(evidence.deliveryStatus, 'available', JSON.stringify(evidence));
  assert.equal(evidence.source?.evidenceRef, evidenceRef);
  assert.equal(evidence.source?.toolName, 'read_file');
  const forged = await page.evaluate(params => window.peerAgent.projectAgentReadEvidence(params), {
    evidenceRef, context: { ...context, task: { ...context.task, sessionId: 'forged-session' } },
  });
  assert.equal(forged.ok, false);
  assert.equal(forged.code, 'SCOPE_DENIED');
  const reference = thread(page).locator(`.bot-reply-task-references [data-session-id="${child.sessionId}"]`).last();
  const original = '返回主会话后保留草稿';
  await composer.fill(original);
  await reference.focus();
  await page.keyboard.press('Enter');
  await page.locator('.bot-main-head, .bot-work-panel .matter-detail-layer, .ws-matter').getByRole('heading', { name: '核对项目说明', exact: true }).first().waitFor();
  await page.screenshot({ path: path.join(captureDirectory, 'native-work-session.png') });
  const backButton = page.locator('.bot-crumb-parent').or(page.locator('.bot-work-panel .matter-detail-layer, .ws-matter').getByRole('button', { name: '关闭面板', exact: true })).first();
  await backButton.click();
  assert.equal(await composer.inputValue(), original);
  await composer.fill('');
  await selectBotByName(page, returnBotName);
  report.nativeWork = { inputId: input.inputId, anchor: input.id, sessionId: child.sessionId, terminalEventId: terminalEvents[0]?.eventId ?? settledRun.resultId,
    deliveryId: deliveries[0].id, evidenceRef: evidence.evidenceRef, grantId: grant.grantId,
    realRead: true, reported: true, openedOriginalTask: true, draftPreserved: true };
  report.checks.push('a real delegated worker reads the fixture file, reports through a host wake and opens its original task surface');
  return matterId;
}

export async function checkNativeClassicImage({ app: _app, page, model, until, report, bot, home }) {
  const file = path.join(bot.path, 'classic-permission-probe.txt');
  const expectedContent = 'RC_CLASSIC_PERMISSION_OK\n';
  const digest = createHash('sha256').update(expectedContent, 'utf8').digest('hex');
  model.setClassicImagePath(file);

  const run = await page.evaluate(async ({ text, workspacePath }) => {
    const api = window.peerAgent;
    const observations = { prompts: [], outcomes: [] };
    const dispose = [api.onChatStreamPermissionRequest(event => observations.prompts.push(event)),
      api.onChatStreamDone(event => observations.outcomes.push(event))];
    globalThis.rcClassicImage = { observations, stop: () => dispose.forEach(off => off()) };
    return api.chatStartTask({ text, workspacePath, mode: 'chat' });
  }, { text: CLASSIC_IMAGE_INPUT, workspacePath: bot.path });
  const observations = () => page.evaluate(() => globalThis.rcClassicImage.observations);
  try {
    const prompt = await until(async () => (await observations()).prompts.find(event => event.streamId === run.streamId), Boolean);
    assert.equal(prompt.call.capabilityId, 'local.file.write');
    assert.equal(wireRequests(model, CLASSIC_IMAGE_INPUT).length, 1, 'no tool result reaches the model before approval');
    const grant = await page.evaluate(toolCallId => window.peerAgent.approveLocalAction(toolCallId, { duration: 'once' }), prompt.call.toolCallId);
    assert.equal(grant.granted, true);
    await until(async () => (await observations()).outcomes.find(event => event.streamId === run.streamId), Boolean);
    const messages = history(home, { conversationId: run.conversationId });
    const results = messages.flatMap(message => (message.segments || []).filter(segment => segment.type === 'tool-call' && segment.tool === 'write_file'));
    assert.equal(results.length, 1);
    const result = results[0].result;
    assert.equal(result.status, 'success');
    assert.ok(result.evidence?.evidenceId);
    assert.match(JSON.stringify(result.output), new RegExp(digest));
    assert.equal(readFileSync(file, 'utf8'), expectedContent);
    assert.equal(wireRequests(model, CLASSIC_IMAGE_INPUT).length, 2);
    report.nativeClassicImage = { toolCallId: result.toolCallId, evidenceId: result.evidence.evidenceId, digest, readAfterApproval: true, capabilityId: 'local.file.write' };
  } finally {
    await page.evaluate(() => { globalThis.rcClassicImage.stop(); delete globalThis.rcClassicImage; });
  }
}
