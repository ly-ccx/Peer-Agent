import assert from 'node:assert/strict';
import { mkdirSync, readFileSync, renameSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { createConversationStore } from '@peer-agent/conversation-store';
import { setFixtureBotAccess } from './bot-access-policy-checks.mjs';
import { openTaskInspector, taskEntry } from './bot-work-panel-checks.mjs';

export async function checkBotTaskWorkspace({ page, until, report, captureDirectory, home, bot, unreadBot, model, commandFile }) {
  const initial = JSON.parse(readFileSync(commandFile, 'utf8'));
  const viewport = page.viewportSize(), theme = await page.evaluate(() => document.documentElement.dataset.theme);
  const before = await page.evaluate(workspaceId => window.peerAgent.projectAgentReadAccessPolicy({ workspaceId }), bot.workspaceId);
  const store = createConversationStore({ storeDir: path.join(home, 'conversations') });
  const title = '核对桌面端发布清单';
  const worker = store.createConversation({ title, mode: 'chat', workspacePath: bot.path });
  const brief = '请核对桌面端发布包、校验记录和发布说明，确认清单中的路径与三平台产物一致。';
  const update = '已核对发布清单与构建配置。三平台的产物名称已与清单对齐，接下来核对校验记录和下载路径。';
  store.appendMessage(worker.id, { id: 'task-workspace-brief', role: 'user', content: brief });
  store.appendMessage(worker.id, { id: 'task-workspace-update', role: 'assistant', content: update });

  const sessionId = 'task-workspace-redesign';
  const session = {
    sessionId, title, conversationId: worker.id, status: 'running', statusLabel: 'Peer 正在推进', cancelable: true,
    spawnedAt: new Date(Date.now() - 900_000).toISOString(), startedAt: new Date(Date.now() - 840_000).toISOString(),
    origin: { modelSelection: { worker: { modelId: model.model, modelProviderId: model.id, reasoningEffort: 'high' } } },
    followUpEpoch: 0,
    workingPlan: {
      epoch: 0, revision: 1, updatedAt: new Date().toISOString(), completed: 1, total: 3, blocked: 0,
      steps: [
        { title: '梳理三平台发布产物', status: 'completed',
          note: '已将 3 个平台的安装包与发布清单逐项对照，并记录 Windows 安装器、macOS 签名归档以及 Linux AppImage 的输出路径。核对依据保留在原始发布记录中，可随时回查构建配置、产物名称与对应的版本标识。' },
        { title: '核对校验记录和下载路径', status: 'in_progress', note: '逐一比对安装包、校验文件和下载链接。' },
        { title: '汇总发布说明与核对结果', status: 'pending' },
      ],
      invariants: ['保留原始发布记录'],
    },
  };
  const siblings = [
    { sessionId: 'release-notes', title: '核对各平台发布说明与下载来源', status: 'running' },
    { sessionId: 'release-inventory', title: '检查发布目录与历史归档清单', status: 'queued' },
  ];
  let seq = initial.seq;
  const change = (task, verification) => {
    const command = { ...initial, seq: ++seq, sessions: [task, ...siblings], detailReports: { [sessionId]: { taskBrief: brief, verification } } };
    writeFileSync(commandFile + '.next', JSON.stringify(command));
    renameSync(commandFile + '.next', commandFile);
  };
  const header = page.locator('.bot-main-head');
  const workspace = page.locator('.bot-task-workspace');
  const form = workspace.locator('.bot-task-followup-form');
  const plan = workspace.locator('.bot-composer-shell > .bot-working-plan');
  const steps = plan.locator('.bot-working-plan-details');
  const summary = plan.locator('.bot-working-plan-strip');
  const badge = form.locator('.bot-task-frozen-model');
  const details = header.getByRole('button', { name: '任务详情', exact: true });
  const sidebar = page.locator('.bot-column-resizer');
  const originalSidebarWidth = await sidebar.getAttribute('aria-valuenow');
  const modelText = model.modelLabel + ' · 高';
  const screenshots = path.join(captureDirectory, 'screenshots');
  mkdirSync(screenshots, { recursive: true });
  const capture = (name, target = page) => target.screenshot({
    path: path.join(screenshots, name + '.png'), animations: 'disabled', scale: 'device',
  });
  const appearance = value => page.evaluate(value => { document.documentElement.dataset.theme = value; }, value);
  const readMotion = locator => locator.evaluate(node => {
    const { animationName, animationDuration, animationPlayState, transform } = getComputedStyle(node);
    return { animationName, animationDuration, animationPlayState, transform, animations: node.getAnimations().length };
  });

  try {
    await page.setViewportSize({ width: 1440, height: 860 });
    await appearance('light');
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
    assert.match(await header.locator('.bot-task-duration').getAttribute('title'), /实际开跑/);
    const input = form.getByRole('textbox');
    await input.waitFor();
    await form.getByRole('button', { name: '停止', exact: true }).waitFor();
    await form.getByText('完全访问', { exact: true }).waitFor();
    await workspace.getByText(update, { exact: true }).waitFor();
    await until(() => badge.textContent(), text => text === modelText);
    assert.equal(await workspace.getByText('Peer 正在推进', { exact: true }).count(), 0);
    assert.equal(await summary.getAttribute('aria-expanded'), 'false');
    assert.equal(await summary.getAttribute('aria-controls'), await steps.getAttribute('id'));
    assert.equal(await steps.isVisible(), false);
    const composerBounds = await form.boundingBox();
    const pill = await summary.boundingBox();
    assert.ok(Math.abs(composerBounds.y - pill.y - pill.height - 8) <= 1, 'pill is 8px above the composer');
    await capture('01-light-pill');

    const motion = report.workingPlanMotion = {};
    const spinner = summary.locator('.bot-working-plan-spinner');
    motion.active = await readMotion(spinner);
    assert.equal(motion.active.animationName, 'motion-spin');
    assert.equal(motion.active.animationDuration, '1s');
    assert.equal(motion.active.animationPlayState, 'running');
    assert.equal(motion.active.animations, 1);
    await until(() => readMotion(spinner), value => value.transform !== 'none' && value.transform !== motion.active.transform);
    motion.activeLater = await readMotion(spinner);
    await page.emulateMedia({ reducedMotion: 'reduce' });
    await until(() => readMotion(spinner), value => value.animationName === 'none');
    motion.reducedMotion = await readMotion(spinner);
    assert.equal(motion.reducedMotion.animations, 0);
    await page.emulateMedia({ reducedMotion: 'no-preference' });

    // Hover previews without taking the composition focus, even across the gap.
    await input.focus();
    await summary.hover();
    await steps.getByText('保留原始发布记录', { exact: true }).waitFor();
    const panel = await steps.boundingBox();
    assert.ok(panel.y + panel.height < pill.y);
    await page.mouse.move(pill.x + pill.width / 2, panel.y + panel.height - 4, { steps: 12 });
    assert.equal(await summary.getAttribute('aria-expanded'), 'true');
    assert.equal(await input.evaluate(node => node === document.activeElement), true);
    assert.equal(await workspace.getByText('核对校验记录和下载路径', { exact: true }).count(), 1);
    assert.deepEqual(await form.boundingBox(), composerBounds);
    const note = steps.locator('[data-status="completed"] .bot-working-plan-note');
    assert.ok(await note.evaluate(node => node.scrollWidth > node.clientWidth && getComputedStyle(node).whiteSpace === 'nowrap'));
    await capture('02-light-popover');
    await page.mouse.move(pill.x + pill.width / 2, composerBounds.y + composerBounds.height / 2);
    await steps.waitFor({ state: 'hidden' });

    await input.evaluate(node => node.blur());
    await appearance('dark');
    await capture('03-dark-pill');
    await summary.focus();
    await summary.press('Enter');
    await steps.waitFor();
    await capture('04-dark-popover');
    assert.deepEqual(await form.boundingBox(), composerBounds);
    await summary.press('Space');
    await steps.waitFor({ state: 'hidden' });
    await summary.press('Space');
    await steps.waitFor();
    await page.keyboard.press('Tab');
    assert.equal(await steps.locator('.bot-working-plan-scroll').evaluate(node => node === document.activeElement), true);
    await page.keyboard.press('Escape');
    await steps.waitFor({ state: 'hidden' });
    assert.equal(await summary.evaluate(node => node === document.activeElement), true);
    await summary.press('Enter');
    await steps.waitFor();
    await input.click();
    await steps.waitFor({ state: 'hidden' });

    const botRow = page.locator(`[id="bot-row-${bot.workspaceId}"]`);
    const subtree = page.locator('.bot-group').filter({ has: botRow }).locator('.bot-sidebar-tasks');
    await until(() => subtree.locator('.bot-sidebar-task').count(), count => count === 3);
    const sidebarMotion = report.sidebarGeometry = await subtree.evaluate(node => {
      const row = node.querySelector('.bot-sidebar-task');
      const icon = row.querySelector('.bot-sidebar-task-cli');
      const title = row.querySelector('.bot-sidebar-task-title');
      const guide = getComputedStyle(node, '::before');
      return {
        guideInset: guide.insetInlineStart,
        guideColor: guide.backgroundColor,
        guideToIcon: icon.getBoundingClientRect().left - node.getBoundingClientRect().left
          - parseFloat(guide.insetInlineStart) - parseFloat(guide.width),
        iconToTitle: title.getBoundingClientRect().left - icon.getBoundingClientRect().right,
        titleWidth: title.clientWidth,
      };
    });
    assert.ok(sidebarMotion.guideToIcon <= 6);
    assert.equal(sidebarMotion.iconToTitle, 6);
    const unread = unreadBot && page.locator(`[id="bot-row-${unreadBot.workspaceId}"]`).locator('.bot-unread');
    const sidebarColumn = page.locator('.bot-column');
    for (const [theme, number] of [['light', '05'], ['dark', '06']]) {
      await appearance(theme);
      if (unread) {
        await unread.waitFor();
        const geometry = await unread.evaluate(dot => {
          const bounds = dot.getBoundingClientRect();
          const row = dot.closest('.bot-row');
          const time = row.querySelector('.bot-row-time').getBoundingClientRect();
          const preview = row.querySelector('.bot-row-preview').getBoundingClientRect();
          return { width: bounds.width, height: bounds.height, color: getComputedStyle(dot).backgroundColor,
            rightOffset: Math.abs(time.right - bounds.right),
            verticalOffset: Math.abs((preview.top + preview.bottom) / 2 - (bounds.top + bounds.bottom) / 2) };
        });
        assert.equal(geometry.width, 7);
        assert.equal(geometry.height, 7);
        assert.ok(geometry.rightOffset <= 1);
        assert.ok(geometry.verticalOffset <= 3);
        (report.sidebarUnread ??= {})[theme] = geometry;
      }
      await subtree.locator('.bot-sidebar-task').nth(1).hover();
      await capture(`${number}-${theme}-sidebar-subtasks`, sidebarColumn);
    }
    await appearance('dark');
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

    const inactive = { ...session, status: 'waiting_agent', statusLabel: '等待代理' };
    change(inactive);
    const indicator = summary.locator('.bot-working-plan-indicator[data-status="inactive"] svg');
    await indicator.waitFor();
    motion.inactive = await readMotion(indicator);
    assert.equal(motion.inactive.animationName, 'none');
    assert.equal(motion.inactive.animations, 0);

    const finished = { ...session, status: 'result_ready', statusLabel: '结果待确认',
      endedAt: new Date().toISOString(), observationRevision: 'reviewed', workingPlan: {
      ...session.workingPlan, revision: 2, completed: 3,
      steps: session.workingPlan.steps.map(step => ({ ...step, status: 'completed' })),
    } };
    change(finished);
    const complete = summary.locator('.bot-working-plan-indicator[data-status="completed"] svg');
    await complete.waitFor();
    motion.completed = await readMotion(complete);
    assert.equal(motion.completed.animationName, 'none');
    assert.equal(motion.completed.animations, 0);
    assert.equal(await plan.locator('.motion-spin').count(), 0);
    writeFileSync(path.join(captureDirectory, 'motion-audit.json'), JSON.stringify(motion, null, 2));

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

    report.checks.push('task heading and completed verdict share one header; floating plan hover, keyboard and outside click preserve input geometry; active and reduced-motion states verified; frozen worker model and effort match across composer and scope, and fit a narrow window');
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
    await page.emulateMedia({ reducedMotion: null });
    await appearance(theme);
  }
}
