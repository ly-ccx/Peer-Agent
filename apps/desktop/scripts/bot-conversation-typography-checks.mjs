import assert from 'node:assert/strict';
import path from 'node:path';
import { mkdir } from 'node:fs/promises';

/** Production message components with isolated conversation content. */
export async function checkConversationTypography({ page, until, report, captureDirectory, send }) {
  const command = "sed -n '1,400p' /workspace/project/artifacts/unscoped/9eb75699/content 2>/dev/null || find /workspace/project/artifacts -maxdepth 3 -name content · local.shell.exec · L2_local_write";
  const receipts = ['approved', 'denied', 'expired'].map((state, index) => ({
    id: `typography-receipt-${index}`, role: 'assistant', kind: 'system_card',
    cards: [{ cardId: `typography-approval-${index}`, kind: 'approval', content: command,
      resolvedState: 'resolved', resolution: { state }, refs: { capabilityId: 'local.shell.exec' }, actions: [] }],
  }));
  send([
    { id: 'typography-user', role: 'user', kind: 'user_input', content: '帮我梳理项目结构，告诉我应该先改哪里。' },
    { id: 'typography-reply', role: 'assistant', kind: 'agent_reply', content:
      '我已经看过项目结构，建议先把会话区的阅读体验整理好。\n\n### 先让重点更清楚\n\n**主体文字更有分量，操作过程保持紧凑。** 这样读长回复时，能更快找到结论，也能随时查看具体依据。\n\n- 会话正文使用中等字重，关键结论进一步强调。\n- 工具命令保留在详情中，需要处理的授权直接显示。\n\n下一步从 `BotConversation` 的文字层级开始调整。', cards: [] },
    ...receipts,
    { id: 'typography-open', role: 'assistant', kind: 'system_card', cards: [{
      cardId: 'typography-open-approval', kind: 'approval', content: '写入项目说明文件 README.md · local.file.write · L2_local_write',
      resolvedState: 'open', actions: [{ id: 'allow' }, { id: 'reject' }],
    }] },
  ]);
  const reply = page.locator('#bot-msg-typography-reply');
  await reply.waitFor();
  const receipt = page.locator('[data-card-id="typography-approval-0"]');
  const pending = page.locator('[data-card-id="typography-open-approval"]');
  await pending.waitFor();
  assert.equal(await pending.getByRole('button').count(), 2);
  assert.equal(await pending.locator('details').count(), 0);
  assert.equal(await receipt.locator('details').evaluate(node => node.open), false);
  assert.equal(await receipt.locator('.bot-approval-receipt-content').isVisible(), false);
  const summary = receipt.locator('summary');
  await summary.focus(); await page.keyboard.press('Enter');
  assert.equal(await receipt.locator('details').evaluate(node => node.open), true);
  assert.equal(await receipt.locator('pre').innerText(), command);
  await page.keyboard.press('Enter');
  assert.equal(await receipt.locator('details').evaluate(node => node.open), false);
  assert.equal(await page.locator('.bot-approval-receipt-state').allTextContents().then(values => values.join(',')), '已授权,已拒绝,已失效');
  const viewport = page.viewportSize();
  const theme = await page.evaluate(() => document.documentElement.dataset.theme);
  const cases = [];
  for (const [width, appearance] of [[1280, 'dark'], [760, 'light']]) {
    await page.setViewportSize({ width, height: 1120 });
    await page.evaluate(value => { document.documentElement.dataset.theme = value; }, appearance);
    await reply.scrollIntoViewIfNeeded();
    await until(() => reply.locator('.bot-reply-body').evaluate(node => getComputedStyle(node).fontSize), value => value === '15px');
    const typography = await reply.evaluate(node => {
      const body = getComputedStyle(node.querySelector('.bot-reply-body'));
      const strong = getComputedStyle(node.querySelector('strong'));
      const code = getComputedStyle(node.querySelector('code'));
      return { body: body.fontSize, weight: body.fontWeight, emphasis: strong.fontWeight, code: code.fontSize,
        codeWeight: code.fontWeight, fits: node.scrollWidth <= node.clientWidth + 1 };
    });
    assert.equal(typography.weight, '500'); assert.equal(typography.emphasis, '600');
    assert.equal(typography.codeWeight, '400'); assert.equal(typography.fits, true);
    const recordSpacing = await page.locator('.bot-approval-receipt').evaluateAll(nodes => {
      const boxes = nodes.map(node => node.getBoundingClientRect());
      return boxes.slice(1).map((box, index) => box.top - boxes[index].bottom);
    });
    assert.equal(recordSpacing.length, 2);
    assert.ok(recordSpacing.every(gap => gap >= 0 && gap <= 6), `Adjacent authorization records are too far apart: ${recordSpacing}`);
    await summary.evaluate(node => node.blur());
    await page.locator('#bot-msg-typography-user').evaluate(node => {
      const thread = node.closest('.bot-thread');
      thread.scrollTop += node.getBoundingClientRect().top - thread.getBoundingClientRect().top - 20;
    });
    await page.screenshot({ animations: 'disabled', path: path.join(captureDirectory, `conversation-typography-${width}-${appearance}.png`) });
    await page.locator('.bot-convo').screenshot({ animations: 'disabled', path: path.join(captureDirectory, `conversation-typography-detail-${width}-${appearance}.png`) });
    await page.screenshot({ animations: 'disabled', path: path.join(captureDirectory, `approval-spacing-${width}-${appearance}.png`), clip: await page.locator('.bot-approval-receipt').evaluateAll(nodes => {
      const first = nodes[0].getBoundingClientRect(), last = nodes.at(-1).getBoundingClientRect();
      return { x: first.left, y: first.top, width: first.width, height: last.bottom - first.top };
    }) });
    await pending.scrollIntoViewIfNeeded();
    assert.equal(await receipt.evaluate(node => node.getBoundingClientRect().height < 72 && node.scrollWidth <= node.clientWidth + 1), true);
    await summary.focus(); await page.keyboard.press('Enter');
    assert.equal(await receipt.locator('pre').evaluate(node => node.scrollWidth <= node.clientWidth + 1), true);
    await page.screenshot({ animations: 'disabled', path: path.join(captureDirectory, `approval-history-${width}-${appearance}.png`) });
    await page.keyboard.press('Enter');
    cases.push({ width, appearance, ...typography, recordSpacing, compactReceipt: true, fullCommandPreserved: true, pendingVisible: true });
  }
  await page.setViewportSize(viewport);
  await page.evaluate(value => { document.documentElement.dataset.theme = value; }, theme);
  await checkApprovalCards({ page, send, viewport, theme, report });
  report.conversationTypography = { cases, keyboardDisclosure: true, truthfulApprovalStates: true };
}

async function checkApprovalCards({ page, send, viewport, theme, report }) {
  const photos = process.env.PEER_APPROVAL_CARD_SHOTS;
  const shell = {
    cardId: 'typography-direct-shell', kind: 'approval', content: 'local.shell.exec', resolvedState: 'open',
    refs: { capabilityId: 'local.shell.exec', turnId: 'fixture-turn', toolCallId: 'fixture-shell' },
    allowedDecisions: ['allow_once', 'deny'], policyRevision: 'fixture-revision',
    approvalReview: JSON.stringify({ tool: 'bash', arguments: {
      command: 'pnpm --filter @peer-agent/desktop typecheck',
      cwd: '/workspace/Peer-Agent',
    }, riskLevel: 'L1_local_read', reasonCode: 'approval_required_no_os_sandbox' }, null, 2),
  };
  const worker = {
    cardId: 'typography-worker-shell', kind: 'approval', content: '核对任务工作树', resolvedState: 'open',
    refs: { capabilityId: 'local.shell.exec', sessionId: 'fixture-worker', toolCallId: 'worker-shell' },
    allowedDecisions: ['allow_once', 'allow_task', 'deny'],
    actions: [{ id: 'allow' }, { id: 'allow_task' }, { id: 'reject' }],
    approvalReview: JSON.stringify({ tool: 'bash', arguments: {
      command: 'git status --short\ngit diff --stat',
      cwd: '/workspace/Peer-Agent/worktrees/review',
    }, riskLevel: 'L1_local_read', reasonCode: 'local_approval_required' }, null, 2),
  };
  send([
    { id: 'approval-fixture-user', role: 'user', kind: 'user_input', content: '先检查桌面端类型，再核对后台任务的工作树。' },
    { id: 'approval-fixture-reply', role: 'assistant', kind: 'agent_reply', content: '两项检查已就绪，请确认要执行的命令。', cards: [] },
    { id: 'approval-fixture-cards', role: 'assistant', kind: 'system_card', cards: [shell, worker] },
  ]);
  try {
    await page.setViewportSize({ width: 1280, height: 970 });
    const workPanel = page.locator('.bot-work-panel-toggle');
    if (await workPanel.getAttribute('aria-expanded') === 'true') await workPanel.click();
    const directCard = page.locator('[data-card-id="' + shell.cardId + '"]');
    const workerCard = page.locator('[data-card-id="' + worker.cardId + '"]');
    await directCard.waitFor();
    await workerCard.waitFor();
    for (const card of [directCard, workerCard]) {
      assert.equal(await card.locator('.approval-card-title strong').innerText(), '运行本地终端命令');
      assert.equal(await card.locator('.approval-card-icon').evaluate(node => node.getBoundingClientRect().width), 30);
      assert.equal(await card.locator('pre').isVisible(), false);
      assert.doesNotMatch(await card.innerText(), /local\.shell\.exec|仅支持本次/);
    }
    assert.match(await directCard.locator('.approval-card-title').innerText(), /无 OS 沙箱/);
    assert.deepEqual(await directCard.locator('footer button').allTextContents(), ['拒绝', '仅这一次']);
    assert.deepEqual(await workerCard.locator('footer button').allTextContents(), ['拒绝', '本任务重复此操作', '仅这一次']);
    assert.equal(await workerCard.locator('.approval-card-target-value').textContent(), '$ git status --short\ngit diff --stat');
    await workerCard.getByRole('button', { name: '参数', exact: true }).click();
    const parameters = await workerCard.locator('pre').innerText();
    assert.match(parameters, /^Capability: local\.shell\.exec/);
    assert.deepEqual(JSON.parse(parameters.slice(parameters.indexOf('\n') + 1)), JSON.parse(worker.approvalReview));
    if (photos) await mkdir(photos, { recursive: true });
    for (const appearance of ['light', 'dark']) {
      await page.evaluate(value => { document.documentElement.dataset.theme = value; }, appearance);
      await workerCard.scrollIntoViewIfNeeded();
      assert.equal(await directCard.evaluate(element => getComputedStyle(element).borderRadius), '14px');
      const boxes = [await directCard.boundingBox(), await workerCard.boundingBox()];
      assert.ok(boxes.every(box => box && box.y >= 0 && box.y + box.height <= 970));
      await page.mouse.move(20, 100);
      if (photos) await page.screenshot({ path: path.join(photos, 'shell-and-worker-' + appearance + '.png'), animations: 'disabled' });
    }
    report.approvalCards = { directShell: true, worker: true, originalReviewPreserved: true, themes: ['light', 'dark'] };
  } finally {
    await page.setViewportSize(viewport);
    await page.evaluate(value => { document.documentElement.dataset.theme = value; }, theme);
  }
}
