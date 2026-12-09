import { BOT_DETAIL_SURFACE, BOT_DETAIL_CLOSE } from './bot-detail-surface-selectors.mjs';
import assert from 'node:assert/strict';
import path from 'node:path';
import { openWorkPanel } from './bot-work-panel-checks.mjs';
import { chooseModelInPanel } from './bot-model-switch-checks.mjs';
import { checkEffortStability } from './bot-effort-stability-checks.mjs';

/** Production controls in the disposable host; never sends a model request. */
export async function checkSurfaceMotion({ page, fixture, until, report, captureDirectory, failNext }) {
  const workspaceId = fixture.bots[0].workspaceId;
  await page.setViewportSize({ width: 1280, height: 860 });
  await page.locator(`#bot-row-${workspaceId}`).click();
  const composer = page.locator('.bot-composer textarea');
  await composer.fill('SURFACE_MOTION_DRAFT');
  const settings = page.locator('.bot-settings-button');
  const dialog = page.getByRole('dialog', { name: '设置', exact: true });
  await settings.click();
  await dialog.waitFor();
  const sections = ['通用', '外观', '个性化', '快捷键', '执行引擎', '模型提供商', '引擎与模型分工', '使用统计', '授权与权限', '远程访问', '更新与关于', '已归档与历史'];
  const nav = dialog.getByRole('navigation', { name: '设置导航' });
  assert.deepEqual(await nav.getByRole('heading').allTextContents(), ['个人', 'AI', '安全与连接', '应用']);
  assert.deepEqual(await nav.getByRole('button').allTextContents(), sections);
  for (const name of sections) {
    await page.locator('.settings-nav').getByRole('button', { name, exact: true }).click();
    await page.locator('.settings-content').waitFor();
    assert.equal(await page.locator('.app-error-boundary').count(), 0);
  }
  await page.screenshot({ path: path.join(captureDirectory, 'surface-settings-wide.png') });
  await page.locator('.settings-nav-header').getByRole('button').click();
  await composer.waitFor();
  assert.equal(await composer.inputValue(), 'SURFACE_MOTION_DRAFT');
  await settings.press('Enter');
  await dialog.waitFor();
  await page.keyboard.press('Escape');
  await dialog.waitFor({ state: 'detached' });
  await until(() => settings.evaluate(node => document.activeElement === node), Boolean);
  // Rapidly reopen Settings after Escape without losing the existing draft.
  await page.keyboard.press('Enter');
  await dialog.waitFor();
  await dialog.locator('.settings-nav-header button').click();
  await dialog.waitFor({ state: 'detached' });
  await until(() => settings.evaluate(node => document.activeElement === node), Boolean);
  assert.equal(await composer.inputValue(), 'SURFACE_MOTION_DRAFT');
  // The task surface is now a workspace panel. Visit it alongside the drawer's current tabs.
  await openWorkPanel(page);
  await page.locator('.bot-work-panel .matter-icon-button').click();
  await page.locator('.bot-work-panel[aria-hidden="true"]').waitFor({ state: 'attached' });
  await page.getByRole('button', { name: '机器人设置', exact: true }).click();
  for (const name of ['通用', '记忆', '权限与授权', '大脑与能力']) {
    await page.getByRole('tab', { name, exact: true }).click();
    await page.locator('.bot-drawer-pane').waitFor();
  }
  const details = page.locator('.bot-model-advanced');
  await details.locator('summary').click();
  await until(() => details.getAttribute('open'), value => value !== null);
  await details.locator('summary').click();
  await until(() => details.getAttribute('open'), value => value === null);
  const models = await page.evaluate(async workspaceId => (await window.peerAgent.projectAgentGet({ workspaceId })).modelOptions, workspaceId);
  const model = models.find(item => item.label === 'RC Bot model A');
  assert.ok(model);
  const settingsPicker = page.locator('.bot-model-settings-row').first().locator('.model-selection-trigger');
  await chooseModelInPanel({ page, picker: settingsPicker, model });
  const getBot = () => page.evaluate(async workspaceId => (await window.peerAgent.projectAgentGet({ workspaceId })).item.profile, workspaceId);
  await until(getBot, profile => profile.modelPolicy?.overrides?.project_agent?.modelProviderId === model.id);
  await settingsPicker.click();
  await checkEffortStability({ page, slider: page.getByRole('slider'), strength: settingsPicker, until, getBot, failNext,
    report, captureDirectory, highEffort: model.reasoningEffortLevels.at(-1) });
  await page.keyboard.press('Escape');
  const compactPicker = page.locator('.bot-composer .model-selection-trigger');
  await compactPicker.click();
  await checkEffortStability({ page, slider: page.getByRole('slider'), strength: compactPicker, until, getBot, failNext,
    report, captureDirectory, highEffort: model.reasoningEffortLevels.at(-1), scope: 'composer' });
  await page.keyboard.press('Escape');
  assert.equal(await page.locator('.bot-brain-tab').isVisible(), true);
  await page.locator('.model-selection-popover[data-surface-state="open"]').waitFor({ state: 'detached' });
  await page.screenshot({ path: path.join(captureDirectory, 'surface-drawer-effort-wide.png') });
  await page.locator(BOT_DETAIL_CLOSE).click();
  await until(() => page.locator(BOT_DETAIL_SURFACE).count(), count => count === 0);
  assert.equal(await composer.inputValue(), 'SURFACE_MOTION_DRAFT');
  await page.setViewportSize({ width: 760, height: 860 });
  await page.getByRole('button', { name: '机器人设置', exact: true }).click();
  await page.locator(BOT_DETAIL_SURFACE).waitFor();
  await page.getByRole('tab', { name: '通用', exact: true }).click();
  await page.screenshot({ path: path.join(captureDirectory, 'surface-drawer-narrow.png') });
  assert.equal(await page.locator(BOT_DETAIL_SURFACE).evaluate(panel => {
    const { left, right, top, bottom, width } = panel.getBoundingClientRect();
    return width > 0 && left >= 0 && top >= 0 && right <= innerWidth && bottom <= innerHeight;
  }), true, 'the compact Bot settings surface remains inside the viewport');
  assert.equal(await page.locator(BOT_DETAIL_SURFACE).isVisible(), true);
  await page.keyboard.press('Escape');
  await until(() => page.locator(BOT_DETAIL_SURFACE).count(), count => count === 0);
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await page.getByRole('button', { name: '机器人设置', exact: true }).click();
  const cover = page.locator(BOT_DETAIL_SURFACE);
  await cover.waitFor();
  await until(() => cover.evaluate(node => node.getAnimations().some(animation => animation.playState === 'running')), running => !running);
  await page.screenshot({ path: path.join(captureDirectory, 'surface-drawer-reduced.png') });
  await page.locator(BOT_DETAIL_CLOSE).click();
  await cover.waitFor({ state: 'hidden' });
  await page.emulateMedia({ reducedMotion: 'no-preference' });
  assert.equal(await composer.inputValue(), 'SURFACE_MOTION_DRAFT');
  assert.deepEqual(report.pageErrors, []);
  report.surfaceMotion = { settingsSections: sections, drawerTabs: 4, draftRetained: true, settingsReopen: true,
    keyboardAndFocus: true, disclosure: true, sideAndCompact: true, reducedMotion: true,
    effortSaveAndFailure: true, composerSaveWithDrawerOpen: true, noPageErrors: true };
  report.checks.push('surface motion: settings navigation and rapid reopen, draft/focus, drawer tabs and native disclosure, delayed/failing effort with open drawer, side/compact resources and reduced motion');
}
