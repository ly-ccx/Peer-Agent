import assert from 'node:assert/strict';
import { readFileSync, renameSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { createFixtureConversationStore as createConversationStore } from './fixture-data-seeder.mjs';
import { setFixtureBotAccess } from './bot-access-policy-checks.mjs';
import { openTaskInspector, taskEntry } from './bot-work-panel-checks.mjs';

export function seedTaskWorkspace(home, bot) {
  const store = createConversationStore({ storeDir: path.join(home, 'conversations') });
  const title = '核对桌面端发布清单';
  const worker = store.createConversation({ title, mode: 'chat', workspacePath: bot.path });
  const brief = '请核对桌面端发布包、校验记录和发布说明，确认清单中的路径与三平台产物一致。';
  const update = '已核对发布清单与构建配置。三平台的产物名称已与清单对齐，接下来核对校验记录和下载路径。';
  store.appendMessage(worker.id, { id: 'task-workspace-brief', role: 'user', content: brief });
  store.appendMessage(worker.id, { id: 'task-workspace-update', role: 'assistant', content: update });

  return { title, worker, brief, update };
}

export async function checkBotTaskWorkspace({ page, until, report, captureDirectory, taskFixture, bot, model, commandFile }) {
  const initial = JSON.parse(readFileSync(commandFile, 'utf8'));
  const viewport = page.viewportSize(), theme = await page.evaluate(() => document.documentElement.dataset.theme);
  const before = await page.evaluate(workspaceId => window.peerAgent.projectAgentReadAccessPolicy({ workspaceId }), bot.workspaceId);
  const { title, worker, brief, update } = taskFixture;
  const sessionId = 'task-workspace-redesign';
  const session = {
    sessionId, title, conversationId: worker.id, status: 'running', cancelable: true,
    spawnedAt: new Date(Date.now() - 900_000).toISOString(), startedAt: new Date(Date.now() - 840_000).toISOString(),
    origin: { modelSelection: { worker: { modelId: model.model, modelProviderId: model.id, reasoningEffort: 'high' } } },
    followUpEpoch: 0,
    workingPlan: {
      epoch: 0, revision: 1, updatedAt: new Date().toISOString(), completed: 1, total: 3, blocked: 0,
      steps: [
        { title: '梳理三平台发布产物', status: 'completed' },
        { title: '核对校验记录和下载路径', status: 'in_progress', check: '每个安装包均有对应的校验记录' },
        { title: '汇总发布说明与核对结果', status: 'pending' },
      ],
      invariants: ['保留原始发布记录'],
    },
  };
  let seq = initial.seq;
  const change = (task, verification) => {
    const command = { ...initial, seq: ++seq, sessions: [task], detailReports: { [sessionId]: { taskBrief: brief, verification } } };
    writeFileSync(commandFile + '.next', JSON.stringify(command));
    renameSync(commandFile + '.next', commandFile);
  };
  const header = page.locator('.bot-main-head');
  const workspace = page.locator('.bot-task-workspace');
  const form = workspace.locator('.bot-task-followup-form');
  const plan = workspace.locator('.bot-composer-unit > .bot-working-plan');
  const steps = plan.locator('.bot-working-plan-details');
  const summary = plan.locator('.bot-working-plan-strip');
  const badge = form.locator('.bot-task-frozen-model');
  const details = header.getByRole('button', { name: '任务详情', exact: true });
  const sidebar = page.locator('.bot-column-resizer');
  const originalSidebarWidth = await sidebar.getAttribute('aria-valuenow');
  const modelText = model.modelLabel + ' · 高';
  const capture = name => page.screenshot({ path: path.join(captureDirectory, name + '.png'), animations: 'disabled', scale: 'css' });

  try {
    await page.setViewportSize({ width: 1440, height: 860 });
    await page.evaluate(() => { document.documentElement.dataset.theme = 'dark'; });
    await setFixtureBotAccess(page, bot.workspaceId, 'full_local');
    change(session);
    const row = await taskEntry(page, session, { source: 'active' });
    await row.click();
    const heading = header.getByRole('heading', { name: title, exact: true });
    await heading.waitFor();
    assert.equal(await header.count(), 1);
    assert.equal(await workspace.getByRole('heading', { name: title, exact: true }).count(), 0);
    assert.equal(await workspace.locator('.bot-task-strip').count(), 0);
    assert.equal(await details.count(), 1);
    assert.equal(await details.getAttribute('aria-expanded'), 'false');
    assert.equal(await header.locator('.bot-task-verdict').count(), 0);
    assert.match(await header.locator('.bot-task-duration').getAttribute('title'), /开始处理/);
    assert.equal(await form.getByRole('textbox').count(), 1);
    await form.getByText('完全访问', { exact: true }).waitFor();
    await workspace.getByText(update, { exact: true }).waitFor();
    await until(() => badge.textContent(), text => text === modelText);
    assert.equal(await summary.getAttribute('aria-expanded'), 'false');
    assert.equal(await summary.getAttribute('aria-controls'), await steps.getAttribute('id'));
    assert.equal(await steps.isVisible(), false);
    await capture('dark-collapsed');

    const beforeExpand = await form.boundingBox();
    await summary.focus();
    await summary.press('Enter');
    await steps.getByText('保留原始发布记录', { exact: true }).waitFor();
    assert.equal(await summary.getAttribute('aria-expanded'), 'true');
    assert.ok((await steps.boundingBox()).y < (await summary.boundingBox()).y);
    assert.equal((await form.boundingBox()).y, beforeExpand.y);
    await capture('dark-expanded');
    await summary.press('Enter');
    await steps.waitFor({ state: 'hidden' });
    assert.equal(await summary.evaluate(node => document.activeElement === node), true);
    await summary.evaluate(node => node.blur());

    await page.evaluate(() => { document.documentElement.dataset.theme = 'light'; });
    await capture('light-collapsed');
    await page.evaluate(() => { document.documentElement.dataset.theme = 'dark'; });
    const inspector = await openTaskInspector(page);
    await inspector.getByRole('tab', { name: '边界与信息' }).click();
    await inspector.getByText(modelText, { exact: true }).waitFor();
    await capture('dark-inspector-open');
    await details.click();

    await sidebar.press('End');
    assert.equal(await sidebar.getAttribute('aria-valuenow'), await sidebar.getAttribute('aria-valuemax'));
    await page.setViewportSize({ width: 690, height: 860 });
    for (const element of [header, workspace, form, plan]) {
      assert.equal(await element.evaluate(node => node.scrollWidth <= node.clientWidth + 1), true);
    }
    assert.equal(await badge.textContent(), modelText);
    const labelWidth = await badge.locator('.bot-task-frozen-model-name').evaluate(node => ({
      available: node.clientWidth, required: node.scrollWidth,
    }));
    assert.ok(labelWidth.required <= labelWidth.available + 1, JSON.stringify(labelWidth));
    await form.getByText('完全访问', { exact: true }).waitFor();
    assert.equal(await form.locator('.bot-task-followup-hint').isVisible(), false);

    const finished = { ...session, status: 'result_ready', endedAt: new Date().toISOString(), observationRevision: 'reviewed' };
    const verification = { sessionId, outcome: 'passed', checks: [{ name: 'independent_verifier', result: 'passed', evidenceRefs: [] }],
      outputs: [], reviewAttempts: [], sameSource: false };
    change(finished, verification);
    const verdict = header.getByRole('button', { name: '核验通过', exact: true });
    await verdict.click();
    await until(() => inspector.getByRole('tab', { name: '核验' }).getAttribute('aria-selected'), value => value === 'true');
    await inspector.getByRole('tab', { name: '边界与信息' }).click();
    await verdict.click();
    await until(() => inspector.getByRole('tab', { name: '核验' }).getAttribute('aria-selected'), value => value === 'true');
    await inspector.getByRole('button', { name: '关闭详情抽屉' }).focus();
    await page.keyboard.press('Escape');
    await inspector.waitFor({ state: 'hidden' });
    assert.equal(await details.evaluate(node => document.activeElement === node), true);

    report.checks.push('task heading and completed verdict share one header; docked plan opens upward above intact input; frozen worker model and effort match across composer and scope, and fit a narrow window');
  } finally {
    if (await workspace.isVisible()) await header.locator('.bot-crumb-parent').click();
    if (before.policy) await setFixtureBotAccess(page, bot.workspaceId, before.policy.accessLevel);
    writeFileSync(commandFile + '.next', JSON.stringify({ ...initial, seq: ++seq }));
    renameSync(commandFile + '.next', commandFile);
    if (viewport) await page.setViewportSize(viewport);
    if (originalSidebarWidth !== await sidebar.getAttribute('aria-valuenow')) {
      if (originalSidebarWidth === await sidebar.getAttribute('aria-valuemin')) await sidebar.press('Home');
      else await sidebar.dblclick();
    }
    await page.evaluate(value => { document.documentElement.dataset.theme = value; }, theme);
  }
}
