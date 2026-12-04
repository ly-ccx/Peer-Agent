import { botThemeOption } from './bot-theme-settings.mjs';
import assert from 'node:assert/strict';
import { mkdirSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { assertWorkPanelGeometry, checkScopedOverlayDismissal, openWorkPanel, readWorkPanelGeometry, recordPanelMotion, waitForWorkPanelMotion } from './bot-work-panel-checks.mjs';

async function selectAppearance(page, appearance) {
  const current = await page.evaluate(() => document.documentElement.dataset.theme);
  if (current === appearance) return [];
  await page.locator('.bot-settings-button').click();
  const option = botThemeOption(page, appearance);
  await option.waitFor();
  const snapshots = await page.evaluateHandle(appearance => ({ ready: new Promise(resolve => {
    const root = document.documentElement;
    const readPaint = () => {
      const panel = document.querySelector('.bot-work-panel');
      const scrim = document.querySelector('.bot-work-panel-scrim');
      const style = getComputedStyle(panel);
      return { theme: root.dataset.theme, background: style.backgroundColor, border: style.borderLeftColor,
        scrim: scrim && getComputedStyle(scrim).backgroundColor,
        transitions: [style.transitionProperty, ...(scrim ? [getComputedStyle(scrim).transitionProperty] : [])],
        colorAnimations: [panel, scrim].filter(Boolean).flatMap(node => node.getAnimations()
          .map(animation => animation.transitionProperty).filter(property => /^(background|border)/.test(property))) };
    };
    const observer = new MutationObserver(() => {
      if (root.dataset.theme !== appearance) return;
      observer.disconnect();
      requestAnimationFrame(() => {
        const first = readPaint();
        requestAnimationFrame(() => resolve([first, readPaint()]));
      });
    });
    observer.observe(root, { attributes: true, attributeFilter: ['data-theme'] });
  }) }), appearance);
  await option.click();
  const frames = await snapshots.evaluate(result => result.ready);
  await page.locator('.settings-nav-header button').click();
  await snapshots.dispose();
  const dark = appearance === 'dark';
  for (const frame of frames) {
    assert.equal(frame.theme, appearance);
    assert.equal(frame.background, dark ? 'rgb(25, 25, 28)' : 'rgb(255, 255, 255)');
    assert.equal(frame.border, dark ? 'rgba(255, 255, 255, 0.09)' : 'rgba(15, 15, 22, 0.09)');
    assert.deepEqual(frame.transitions, frame.scrim ? ['transform, opacity', 'opacity'] : ['transform, opacity']);
    assert.deepEqual(frame.colorAnimations, []);
    if (frame.scrim) assert.equal(frame.scrim, dark ? 'rgba(0, 0, 0, 0.18)' : 'rgba(18, 18, 22, 0.06)');
  }
  return frames;
}

async function auditReducedMotion(page, toggle, wide) {
  const sample = () => page.locator('.bot-main-body').evaluate(body => {
    const panel = body.querySelector('.bot-work-panel'), primary = body.querySelector('.bot-work-primary');
    const scrim = body.querySelector('.bot-work-panel-scrim');
    return { runningAnimations: body.getAnimations({ subtree: true }).filter(animation => animation.playState === 'running').length,
      durations: [panel, primary, ...(scrim ? [scrim] : [])].map(node => getComputedStyle(node).transitionDuration),
      panelHidden: panel.hidden, scrimMounted: Boolean(scrim) };
  });
  await page.emulateMedia({ reducedMotion: 'reduce' });
  try {
    const open = await sample();
    assert.deepEqual(open, { runningAnimations: 0, durations: wide ? ['0s', '0s'] : ['0s', '0s', '0s'],
      panelHidden: false, scrimMounted: !wide });
    await toggle.click();
    const closed = await sample();
    assert.deepEqual(closed, { runningAnimations: 0, durations: ['0s', '0s'], panelHidden: true, scrimMounted: false });
    await toggle.click();
    const reopened = await sample();
    assert.deepEqual(reopened, open);
    return { open, closed, reopened };
  } finally {
    await page.emulateMedia({ reducedMotion: 'no-preference' });
  }
}

export function seedUnifiedWork(home, bot) {
  const plans = path.join(home, 'goal-plans');
  mkdirSync(plans, { recursive: true });
  const fixtures = [
    ['dispatch', '分析临时目录可清理项（重跑）', 'running', 2],
    ['failure', '分析临时目录可清理项', 'failed', 13],
    ['success', '验证并发布 Peer Agent 候选版本', 'completed', 37],
    ['cancelled', '复测工作区访问与资源设置', 'cancelled', 180],
    ['earlier', '整理更新圆环验收记录', 'completed', 300],
  ];
  const index = fixtures.map(([id, title, status, minutesAgo]) => {
    const stamp = new Date(Date.now() - minutesAgo * 60_000).toISOString();
    const entry = { planId: `audit-plan-${id}`, conversationId: `audit-worker-${id}`, title, status, createdAt: stamp, updatedAt: stamp };
    const plan = { ...entry, goal: title, targetWorkspacePath: bot.path,
      delegationOrigin: { workspaceId: bot.workspaceId, sessionId: `audit-${id}`, parentConversationId: bot.conversationId,
        workerConversationId: entry.conversationId, phase: status, lastWorkerOutput: title },
      ...(status === 'completed' ? { resultAcceptance: { acceptedAt: stamp, acceptedBy: 'user' } } : {}),
    };
    writeFileSync(path.join(plans, `${entry.planId}.json`), JSON.stringify(plan));
    return entry;
  });
  writeFileSync(path.join(plans, 'index.jsonl'), index.map(entry => JSON.stringify(entry)).join('\n') + '\n');
}

async function captureUnifiedStates(page, resize, directory, selectEmptyBot, audit) {
  const shots = path.join(directory, 'shots');
  mkdirSync(shots, { recursive: true });
  const toggle = page.locator('.bot-work-panel-toggle');
  const panel = page.locator('.bot-work-panel');
  const close = panel.locator('.matter-icon-button');
  await resize(1440, 940);
  audit.colors = {};
  await openWorkPanel(page);
  const pending = panel.locator('[data-group="needsYou"] .bot-work-panel-row').first();
  await pending.focus();
  await page.keyboard.press('Enter');
  await page.waitForFunction(() => document.activeElement?.classList.contains('matter-decision'));
  await page.locator('.matter-breadcrumb-button').first().click();
  await page.waitForFunction(() => document.activeElement?.matches('[data-group="needsYou"] .bot-work-panel-row'));
  const more = panel.getByRole('button', { name: '再显示 1 项' });
  await more.click();
  assert.equal(await panel.locator('[data-group="closed"] .bot-work-panel-row').count(), 4);
  await panel.getByRole('button', { name: '收起多余项' }).click();
  await panel.locator('.bot-work-panel-history').click();
  const archive = page.getByRole('dialog', { name: '历史' });
  await archive.getByRole('searchbox').fill('更新圆环');
  assert.equal(await archive.locator('.bot-work-panel-row').count(), 1);
  await archive.locator('.bot-work-panel-row').click();
  await page.locator('.bot-task-workspace').waitFor();
  await page.locator('.bot-crumb-parent').click();
  await page.locator('.bot-task-workspace').waitFor({ state: 'hidden' });
  const dispatch = panel.locator('[data-session-id="audit-dispatch"]');
  await dispatch.click();
  await page.locator('.bot-task-workspace').waitFor();
  await page.locator('.bot-crumb-parent').click();
  await page.locator('.bot-task-workspace').waitFor({ state: 'hidden' });
  for (const appearance of ['light', 'dark']) {
    const dark = appearance === 'dark';
    await openWorkPanel(page);
    await selectAppearance(page, appearance);
    await panel.locator('[data-group="needsYou"] [data-status="attention"]').waitFor();
    await panel.locator('[data-group="doing"] [data-session-id="audit-dispatch"]').waitFor();
    await panel.locator('[data-group="doing"] [data-matter-row]').waitFor();
    assert.equal(await panel.locator('[data-group="closed"] .bot-work-panel-row').count(), 3);
    for (const status of ['failed', 'delivered', 'cancelled']) {
      const row = panel.locator(`[data-group="closed"] [data-status="${status}"]`);
      assert.equal(await row.locator('svg').count(), 1);
    }
    await panel.getByRole('button', { name: '再显示 1 项' }).waitFor();
    await panel.locator('.bot-work-panel-automations[open]').waitFor();
    await page.mouse.move(700, 110);
    const color = async locator => locator.evaluate(node => {
      const style = getComputedStyle(node);
      return { fill: style.backgroundColor, border: style.borderTopColor };
    });
    const active = await color(toggle);
    assert.deepEqual(active, { fill: dark ? 'rgb(58, 58, 65)' : 'rgb(220, 220, 226)', border: 'rgba(0, 0, 0, 0)' });
    const bubble = (await color(page.locator('.bot-user-content').last())).fill;
    const count = (await color(panel.locator('.bot-work-panel-count'))).fill;
    assert.equal(count, bubble);
    const history = panel.locator('.bot-work-panel-history');
    await history.hover();
    await page.waitForFunction(fill => getComputedStyle(document.querySelector('.bot-work-panel-history')).backgroundColor === fill, bubble);
    const actionHover = (await color(history)).fill;
    const row = panel.locator('[data-session-id="audit-dispatch"]');
    await panel.locator('[data-status="failed"]').hover();
    await page.waitForFunction(fill => getComputedStyle(document.querySelector('.bot-work-panel-row[data-status="failed"]')).backgroundColor === fill, bubble);
    const rowHover = (await color(panel.locator('[data-status="failed"]'))).fill;
    const selected = (await color(row)).fill;
    assert.equal(selected, dark ? 'rgb(46, 46, 52)' : 'rgb(232, 232, 236)');
    await panel.locator('.bot-work-panel-heading').click();
    await page.mouse.move(700, 110);
    await page.screenshot({ path: path.join(shots, `${appearance}-open-full.png`), scale: 'css' });
    await close.click();
    assert.equal(await toggle.getAttribute('aria-expanded'), 'false');
    await waitForWorkPanelMotion(page);
    await page.mouse.move(700, 110);
    const closed = await color(toggle);
    assert.deepEqual(closed, { fill: 'rgba(0, 0, 0, 0)', border: 'rgba(0, 0, 0, 0)' });
    await page.screenshot({ path: path.join(shots, `${appearance}-closed-toggle.png`), scale: 'css' });
    await toggle.hover();
    const hoverFill = dark ? 'rgb(49, 49, 55)' : 'rgb(230, 230, 235)';
    await page.waitForFunction(fill => getComputedStyle(document.querySelector('.bot-work-panel-toggle')).backgroundColor === fill, hoverFill);
    const hover = await color(toggle);
    await toggle.click();
    await waitForWorkPanelMotion(page);
    assert.deepEqual(await color(toggle), active, 'expanded overrides hover');
    await close.focus();
    await page.keyboard.press('Escape');
    assert.equal(await toggle.getAttribute('aria-expanded'), 'false');
    audit.colors[appearance] = { active, closed, hover, bubble, count, actionHover, rowHover, selected };
  }
  await selectEmptyBot();
  await openWorkPanel(page);
  await selectAppearance(page, 'light');
  await panel.getByText('暂无事项', { exact: true }).waitFor();
  assert.equal(await panel.locator('[data-group], .bot-work-panel-count').count(), 0);
  await page.screenshot({ path: path.join(shots, 'light-empty.png'), scale: 'css' });
}

/** Product renderer and native window with real Matter commands through the Rust Bot Host. */
export async function auditWorkPanel({ page, app, report, directory, workspaceId, selectEmptyBot, selectFullBot }) {
  const screenshots = path.join(directory, 'screenshots');
  mkdirSync(screenshots, { recursive: true });
  const toggle = page.locator('.bot-main-head .bot-work-panel-toggle');
  const matterTitle = '核查工作现场与历史交付';
  const matter = await page.evaluate(({ workspaceId, matterTitle }) => window.peerAgent.projectMatter({
    method: 'create', workspaceId, operationId: 'floating-work-panel-audit',
    brief: { title: matterTitle, goal: '核对交付记录和对应证据', doneMeans: '每项结果可追溯' },
  }), { workspaceId, matterTitle });
  assert.equal(matter.ok, true, JSON.stringify(matter));
  const decision = await page.evaluate(async workspaceId => {
    const create = window.peerAgent.projectMatter;
    const item = await create({ method: 'create', workspaceId, operationId: 'unified-work-decision',
      brief: { title: '确认设置兼容性修复方案', goal: '核对设置重启后的保留策略', doneMeans: '确认迁移范围' } });
    if (!item.ok) return item;
    return create({ method: 'update', workspaceId, matterId: item.matterId, operationId: 'unified-work-ask',
      revision: item.revision, briefRevision: item.briefRevision,
      patch: { decision: { context: '两组旧配置均可迁移。', question: '保留两组旧配置吗？',
        options: [{ id: 'keep', label: '都保留', recommended: true }, { id: 'current', label: '只保留当前配置' }] } } });
  }, workspaceId);
  assert.equal(decision.ok, true, JSON.stringify(decision));
  const row = page.locator(`.bot-work-panel [data-matter-row="${matter.matterId}"]`);
  const nativeWindow = await app.browserWindow(page);
  // Exercise the narrow renderer in the native window without changing the product's minimum window size.
  await nativeWindow.evaluate(window => window.setMinimumSize(760, 720));
  const resize = async (width, height) => {
    await nativeWindow.evaluate((window, size) => window.setContentSize(...size), [width, height]);
    await page.waitForFunction(([width, height]) => innerWidth === width && innerHeight === height, [width, height]);
  };
  const audit = report.workPanelAudit = { cases: [], themeFrames: [], motion: {}, reducedMotion: {} };
  await captureUnifiedStates(page, resize, directory, selectEmptyBot, audit);
  await selectFullBot();
  for (const [name, width, height, appearance, wide] of [
    ['01-light-wide-floating-card', 1440, 940, 'light', true],
    ['02-dark-wide-floating-card', 1440, 940, 'dark', true],
    ['03-light-narrow-floating-card', 820, 760, 'light', false],
    ['04-dark-narrow-floating-card', 820, 760, 'dark', false],
  ]) {
    await resize(width, height);
    await openWorkPanel(page);
    await row.waitFor();
    await waitForWorkPanelMotion(page);
    const frames = await selectAppearance(page, appearance);
    if (frames.length) audit.themeFrames.push({ appearance, wide, frames });
    const bounds = await readWorkPanelGeometry(page);
    assert.equal(bounds.wide, wide);
    assertWorkPanelGeometry(bounds, appearance);
    if (wide) assert.ok(bounds.visibleBubbleCount > 0, 'capture must show a right-aligned user bubble');
    const screenshot = `${name}.png`;
    const png = await page.screenshot({ path: path.join(screenshots, screenshot), scale: 'css' });
    assert.deepEqual([png.readUInt32BE(16), png.readUInt32BE(20)], [width, height]);
    audit.cases.push({ screenshot, width, height, appearance, ...bounds });
  }

  for (const [mode, width, height, wide] of [['wide', 1440, 940, true], ['narrow', 820, 760, false]]) {
    await resize(width, height);
    await openWorkPanel(page);
    for (const appearance of ['light', 'dark']) {
      const frames = await selectAppearance(page, appearance);
      assert.equal(frames.length, 2);
      audit.themeFrames.push({ appearance, wide, frames });
    }
    const motionOptions = { wide, scaleFactor: report.nativeDisplay.scaleFactor };
    audit.motion[mode] = {
      close: await recordPanelMotion(page, toggle, false, motionOptions),
      reverseEntrance: await recordPanelMotion(page, toggle, true, { ...motionOptions, reverse: true }),
      open: await recordPanelMotion(page, toggle, true, motionOptions),
      reverseExit: await recordPanelMotion(page, toggle, false, { ...motionOptions, reverse: true }),
    };
    audit.reducedMotion[mode] = await auditReducedMotion(page, toggle, wide);
  }
  audit.dismissal = await checkScopedOverlayDismissal(page);
  await openWorkPanel(page);
  await row.click();
  const detail = page.locator('.matter-detail');
  await detail.locator('.matter-composer').waitFor();
  await page.locator('.bot-main-head').getByRole('heading', { name: new RegExp(`^#\\d+ ${matterTitle}$`) }).waitFor();
  assert.deepEqual(await detail.locator('.matter-section > .matter-caption > span:first-child').allTextContents(),
    ['① 约定与产物', '② 执行与依据', '③ 协作与决定']);
  assert.equal(await toggle.getAttribute('aria-expanded'), 'false');
  audit.matterNavigation = { matterId: matter.matterId, overlayClosed: true, detailSections: 3, detailComposerVisible: true };
  await page.locator('.matter-breadcrumb-button').click();
  await page.locator('.bot-composer textarea').waitFor();

  const stage = page.locator('.bot-work-layout');
  const stageWidth = () => stage.evaluate(node => node.getBoundingClientRect().width);
  const viewportWidth = await page.evaluate(() => innerWidth);
  const sidebarAndGutters = viewportWidth - await stageWidth();
  audit.breakpoint = [];
  for (const width of [739, 740]) {
    await page.setViewportSize({ width: sidebarAndGutters + width, height: 760 });
    await page.waitForFunction(wide => document.querySelector('.bot-work-layout').dataset.workPanelWide === String(wide), width === 740);
    await openWorkPanel(page);
    await waitForWorkPanelMotion(page);
    const bounds = await readWorkPanelGeometry(page);
    assert.equal(bounds.body.width, width);
    assertWorkPanelGeometry(bounds, 'dark');
    audit.breakpoint.push({ width, wide: bounds.wide, panelWidth: bounds.panel.width });
  }
  await page.setViewportSize({ width: 1180, height: 760 });
  await page.waitForFunction(() => document.querySelector('.bot-work-layout').dataset.workPanelWide === 'true');
  const before = await stageWidth();
  await page.locator('.bot-main-head').getByRole('button', { name: '工作区', exact: true }).click();
  await page.waitForFunction(() => document.querySelector('.bot-work-layout').dataset.workPanelWide === 'false');
  await openWorkPanel(page);
  await waitForWorkPanelMotion(page);
  const bounds = await readWorkPanelGeometry(page);
  assertWorkPanelGeometry(bounds, 'dark');
  audit.resourceSplit = { before, after: bounds.body.width, panelWidth: bounds.panel.width, wide: bounds.wide };
  assert.deepEqual(report.consoleErrors, []);
  assert.deepEqual(report.pageErrors, []);
}
