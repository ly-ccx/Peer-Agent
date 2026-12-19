import { BOT_DETAIL_SURFACE, BOT_DETAIL_CLOSE } from './bot-detail-surface-selectors.mjs';
import assert from 'node:assert/strict';
import path from 'node:path';
import { writeFileSync } from 'node:fs';
import { checkEffortStability } from './bot-effort-stability-checks.mjs';
import { checkModelSwitch, chooseModelInPanel, openModelProvider } from './bot-model-switch-checks.mjs';
import { checkScopedOverlayDismissal } from './bot-work-panel-checks.mjs';

export async function checkWorkPanelShortcut({ page }) {
  const toggle = page.locator('.bot-main-head .bot-work-panel-toggle');
  if (await toggle.getAttribute('aria-expanded') === 'true') await toggle.click();
  const chord = process.platform === 'darwin' ? 'Meta+Shift+p' : 'Control+Shift+p';
  await page.waitForFunction(() => {
    const button = document.querySelector('.bot-main-head .bot-work-panel-toggle');
    if (!button || button.closest('[inert], [hidden]')) return false;
    button.focus({ preventScroll: true });
    return document.activeElement === button;
  });
  await page.keyboard.press(chord);
  await page.locator('.bot-work-panel[aria-hidden="false"]').waitFor();
  assert.equal(await page.locator('.bot-main-identity').getAttribute('aria-expanded'), 'false');
  await page.keyboard.press(chord);
  await page.waitForFunction(() => {
    const trigger = document.querySelector('.bot-work-panel-toggle');
    return trigger === document.activeElement && trigger.getAttribute('aria-expanded') === 'false';
  });
}

export async function checkQuickChatShortcutSettingsAbsent({ page, report }) {
  await page.locator('.settings-nav').getByRole('button', { name: /^(快捷键|Keyboard shortcuts)$/ }).click();
  const shortcuts = page.locator('.shortcuts-panel');
  await shortcuts.locator('[data-action="newBot"]').waitFor();
  assert.deepEqual(await shortcuts.locator('[data-action]').evaluateAll(rows => rows.map(row => row.dataset.action).sort()),
    ['filterBots', 'globalSearch', 'newBot', 'newConversation', 'toggleDrawer', 'toggleSidebar']);
  assert.equal(await shortcuts.getByText(/Quick Chat|快速会话|全局快捷键/).count(), 0);
  report.quickChatRetirement = { ...report.quickChatRetirement, settingsEntryAbsent: true };
}

/** Actual production DOM, keyboard and persistence; no replacement of product results. */
export async function checkBotShellAccessibility({ page, app, until, report, captureDirectory, effortCommandFile, fixtureBot }) {
  const checks = report.accessibility = [];
  const focused = locator => locator.evaluate(node => node === document.activeElement);
  const list = page.getByRole('listbox', { name: 'Peer', exact: true });
  await list.focus(); assert.equal(await focused(list), true);
  const rowIds = await list.getByRole('option').evaluateAll(rows => rows.map(row => row.id));
  await list.press('End'); assert.equal(await list.getAttribute('aria-activedescendant'), rowIds.at(-1));
  await list.press('Home'); assert.equal(await list.getAttribute('aria-activedescendant'), rowIds[0]);
  await list.press('ArrowDown'); assert.equal(await list.getAttribute('aria-activedescendant'), rowIds[1]);
  await list.press('ArrowUp'); await list.press('Enter');
  await page.locator('.bot-composer textarea').waitFor();
  checks.push('focusable list: Home/End, arrows, Enter open the selected bot');
  await list.focus(); await list.press('End'); await list.press('Space');
  await page.locator('.bot-composer textarea').waitFor();
  assert.equal(await page.locator('.bot-row.is-open').getAttribute('id'), rowIds.at(-1));
  await list.focus(); await list.press('Home'); await list.press('Enter');
  checks.push('Space opens the selected bot without scrolling the page');
  // Recent-history order can put the archive ahead of the Bot that owns the memories.
  const fixtureRow = page.locator(`#bot-row-${fixtureBot.workspaceId}`);
  await fixtureRow.click();
  await until(() => fixtureRow.getAttribute('aria-selected'), value => value === 'true');
  const viewport = page.viewportSize() ?? await page.evaluate(() => ({ width: innerWidth, height: innerHeight }));
  await page.setViewportSize({ width: 820, height: 760 });
  try {
    report.workPanelDismissal = await checkScopedOverlayDismissal(page);
    checks.push('scoped work panel closes with focus and scroll preserved; the sidebar opens another Bot on the first click');
  } finally {
    await page.setViewportSize(viewport);
  }
  await checkWorkPanelShortcut({ page });
  const trigger = page.getByRole('button', { name: '机器人设置', exact: true });
  assert.equal(await trigger.evaluate(node => node.matches('.bot-drawer-settings-toggle')), true);
  await trigger.focus();
  assert.equal(await focused(trigger), true);
  await trigger.press('Enter');
  const tabs = page.locator('.bot-drawer-tabs');
  assert.deepEqual(await tabs.getByRole('tab').allInnerTexts(), ['通用', '大脑与能力', '记忆', '权限与授权']);
  await until(() => page.locator(BOT_DETAIL_SURFACE).evaluate(node => node.contains(document.activeElement)), Boolean);
  await tabs.getByRole('tab', { selected: true }).focus();
  assert.equal(await trigger.getAttribute('aria-label'), '机器人设置');
  assert.equal(await trigger.getAttribute('title'), '机器人设置');
  const identity = page.locator('.bot-main-identity');
  assert.equal(await identity.getAttribute('aria-label'), 'project-000 · 机器人设置');
  assert.equal(await identity.getAttribute('title'), '机器人设置');
  assert.equal(await identity.locator('.bot-avatar').count(), 1);
  assert.equal(await identity.locator('.bot-main-title').innerText(), 'project-000');
  assert.equal(await tabs.getByRole('tab', { name: '通用', exact: true }).getAttribute('aria-selected'), 'true', 'Bot settings enters configuration directly');
  const header = await page.locator('.bot-main-head').evaluate(node => {
    const rect = node.getBoundingClientRect(), avatar = node.querySelector('.bot-avatar').getBoundingClientRect();
    return { height: rect.height, avatarCenterOffset: Math.abs((rect.top + rect.bottom) / 2 - (avatar.top + avatar.bottom) / 2) };
  });
  assert.equal(header.height, 48, 'conversation header uses the shared 48px card header');
  assert.ok(header.avatarCenterOffset <= 1, 'avatar remains vertically centered');
  checks.push('compact conversation header labels Bot settings and enters configuration directly');
  await page.keyboard.press('End');
  assert.equal(await tabs.getByRole('tab', { name: '通用', exact: true }).getAttribute('aria-selected'), 'true');
  await checkSettings({ page, until, report, captureDirectory, effortCommandFile });
  await tabs.getByRole('tab', { name: '通用', exact: true }).focus();
  await page.keyboard.press('Home'); await page.keyboard.press('ArrowRight');
  assert.equal(await focused(tabs.getByRole('tab', { name: '大脑与能力', exact: true })), true);
  assert.equal(await tabs.getByRole('tab', { name: '通用', exact: true }).getAttribute('aria-selected'), 'true', 'arrows browse tabs without activating an expensive page');
  assert.equal(await tabs.getByRole('tab', { name: '大脑与能力', exact: true }).getAttribute('aria-selected'), 'false');
  await page.keyboard.press('Enter');
  assert.equal(await tabs.getByRole('tab', { name: '大脑与能力', exact: true }).getAttribute('aria-selected'), 'true');
  assert.equal(await page.locator(BOT_DETAIL_SURFACE).count(), 1, 'tab Enter must not be intercepted by the shell');
  await trigger.click();
  await until(() => page.locator(BOT_DETAIL_SURFACE).count(), count => count === 0);
  assert.equal(await trigger.getAttribute('aria-expanded'), 'false', 'header toggle closes the drawer from any active tab');
  await trigger.click();
  await page.locator(BOT_DETAIL_SURFACE).waitFor();
  assert.equal(await tabs.getByRole('tab', { name: '通用', exact: true }).getAttribute('aria-selected'), 'true', 'reopening via Bot settings enters configuration directly');
  await page.keyboard.press('Escape');
  await until(() => focused(trigger), Boolean);
  assert.equal(await trigger.getAttribute('aria-expanded'), 'false');
  assert.equal(await page.locator('.bot-drawer-dock:not([inert]), .pa-overlay-panel.bot-drawer-panel').count(), 0);
  checks.push('docked drawer enters selected tab, roves with arrows/endpoints, closes with focus returned; hidden dock is inert');

  await identity.focus();
  assert.equal(await focused(identity), true);
  await identity.press('Enter');
  await page.locator(BOT_DETAIL_SURFACE).waitFor();
  assert.equal(await identity.getAttribute('aria-expanded'), 'true');
  await identity.click();
  await until(() => page.locator(BOT_DETAIL_SURFACE).count(), count => count === 0);
  assert.equal(await identity.getAttribute('aria-expanded'), 'false');

  await page.setViewportSize({ width: 900, height: 780 });
  await trigger.focus(); await trigger.press('Enter');
  const modal = page.locator(BOT_DETAIL_SURFACE);
  await modal.waitFor();
  await modal.getByRole('tab', { name: '通用', exact: true }).click();
  const narrow = modal.locator('.bot-settings-tab');
  await narrow.waitFor();
  assert.equal(await narrow.evaluate(node => node.scrollWidth <= node.clientWidth), true, 'settings fit the resource surface');
  await narrow.locator('.bot-runtime-settings summary').press('Enter');
  await narrow.locator('.bot-runtime-settings').getByRole('button', { name: '在桌面接管', exact: true }).scrollIntoViewIfNeeded();
  assert.equal(await tabsVisible(page), true);
  if (captureDirectory) await page.screenshot({ path: path.join(captureDirectory, 'settings-narrow.png') });
  assert.equal(await page.getByRole('dialog', { name: '机器人设置', exact: true }).count(), 0, 'Bot details use a nonmodal resource surface');
  await narrow.locator('input').first().focus();
  await page.keyboard.press('Escape'); await modal.waitFor({ state: 'hidden' });
  await until(() => focused(trigger), Boolean);
  await page.setViewportSize({ width: 1360, height: 900 });
  checks.push('900px resource settings remain nonmodal, fit the viewport and close by Escape with focus restored');

  const composer = page.locator('.bot-composer textarea');
  await composer.fill('界'.repeat(100001));
  assert.equal(await page.locator('.bot-composer button[type="submit"]').isDisabled(), true);
  await composer.press('Enter'); assert.equal((await composer.inputValue()).length, 100001);
  await page.getByRole('alert').filter({ hasText: '100000' }).waitFor(); await composer.fill('');
  checks.push('oversize input is rejected before submission and the editable draft is retained');

  await page.emulateMedia({ reducedMotion: 'reduce' });
  await until(() => page.locator('[data-avatar-animated="true"]').count(), count => count === 0);
  const moving = await page.evaluate(() => document.getAnimations().filter(animation => {
    const node = animation.effect?.target;
    return node instanceof Element && node.closest('.bot-shell,.pa-overlay-panel');
  }).length);
  assert.equal(moving, 0);
  await trigger.click();
  const memoryTab = tabs.getByRole('tab', { name: '记忆', exact: true });
  await memoryTab.click();
  assert.equal(await memoryTab.getAttribute('aria-selected'), 'true');
  assert.equal(await fixtureRow.getAttribute('aria-selected'), 'true');
  assert.equal(await page.locator('.bot-drawer-pane').evaluate(node => getComputedStyle(node).animationName), 'none');
  const memoryPanel = page.locator(BOT_DETAIL_SURFACE).locator('.bot-memory-tab');
  await memoryPanel.waitFor();
  const memoryRows = memoryPanel.locator('.bot-memory-list > li');
  try {
    await until(() => memoryRows.count(), count => count === 50);
  } catch (error) {
    report.memoryPaginationFailure = {
      panel: await memoryPanel.innerText(),
      rows: await memoryRows.count(),
      core: await page.evaluate(async workspaceId => {
        try {
          const { ok, code, items, policy } = await window.peerAgent.projectMemoryList({ workspaceId, includeInactive: true });
          return { ok, code, count: items?.length, policy };
        } catch (cause) {
          return { error: String(cause) };
        }
      }, fixtureBot.workspaceId),
    };
    throw error;
  }
  const firstMemory = await memoryRows.first().locator('p').first().textContent();
  await page.getByRole('button', { name: '下一页', exact: true }).click();
  assert.equal(await memoryRows.count(), 50);
  assert.notEqual(await memoryRows.first().locator('p').first().textContent(), firstMemory);
  await page.getByRole('button', { name: '上一页', exact: true }).click();
  assert.equal(await memoryRows.first().locator('p').first().textContent(), firstMemory);
  checks.push('10000 memory records render 50 at a time; next and previous retain distinct identities');
  report.reducedDrawerState = await page.locator(BOT_DETAIL_SURFACE).evaluate(node => ({ attrs: [...node.attributes].map(a => [a.name,a.value]), active: document.activeElement?.className, focused: document.hasFocus(), buttons: [...node.querySelectorAll('button')].slice(0,8).map(item => ({text:item.textContent,disabled:item.disabled,inert:!!item.closest('[inert]'),hidden:!!item.closest('[aria-hidden=\"true\"]')})) }));
  report.reducedDrawerState.roleButtonCount = await page.getByRole('button').count();
  report.reducedDrawerState.closeSnapshot = await page.locator(BOT_DETAIL_CLOSE).ariaSnapshot();
  report.reducedDrawerState.closeMatches = await page.locator(BOT_DETAIL_CLOSE).count();
  await page.locator(BOT_DETAIL_CLOSE).click();
  checks.push('reduced motion stops avatar/enter displacement animations while drawer remains usable');

  report.contrast = await page.evaluate(() => {
    const canvas = document.createElement('canvas'); canvas.width = canvas.height = 1;
    const ctx = canvas.getContext('2d', { willReadFrequently: true });
    const rgba = value => { ctx.clearRect(0,0,1,1); ctx.fillStyle = value; ctx.fillRect(0,0,1,1); return [...ctx.getImageData(0,0,1,1).data]; };
    const blend = (front, back) => front.slice(0,3).map((x,i) => x * front[3]/255 + back[i]*(1-front[3]/255));
    const background = node => {
      if (!node) return [255,255,255];
      const color = rgba(getComputedStyle(node).backgroundColor);
      return blend(color, color[3] === 255 ? [0,0,0] : background(node.parentElement));
    };
    const lum = rgb => rgb.map(x => x/255).map(x => x<=0.04045 ? x/12.92 : ((x+0.055)/1.055)**2.4).reduce((n,x,i)=>n+x*[0.2126,0.7152,0.0722][i],0);
    const root = document.documentElement, original = { theme: root.dataset.theme, palette: root.dataset.palette };
    const samples = [];
    for (const palette of ['frost','catppuccin']) for (const theme of ['light','dark']) {
      root.dataset.theme = theme; root.dataset.palette = palette;
      for (const selector of ['.bot-row-name','.bot-row-preview','.bot-row-time']) {
        const node = document.querySelector(selector), bg = background(node), fg = blend(rgba(getComputedStyle(node).color), bg);
        const values = [lum(fg),lum(bg)].sort((a,b)=>b-a);
        samples.push({ palette, theme, selector, ratio: (values[0]+0.05)/(values[1]+0.05) });
      }
    }
    for (const key of ['theme','palette']) if (original[key] === undefined) delete root.dataset[key]; else root.dataset[key] = original[key];
    return samples;
  });
  assert.ok(report.contrast.every(sample => sample.ratio >= 4.5), 'small readable list text contrast must reach 4.5:1');
  checks.push('actual list name/preview/time contrast reaches 4.5:1 in both light/dark and Frost/Catppuccin');

  await page.locator('.bot-settings-button').click();
  const quiet = page.getByRole('switch', { name: '安静时段', exact: true }); await quiet.waitFor();
  await until(() => quiet.isEnabled(), Boolean);
  const previous = await quiet.getAttribute('aria-checked'); await quiet.focus(); await quiet.press('Space');
  await until(() => quiet.getAttribute('aria-checked'), value => value !== previous);
  const choose = async (label, name) => { await page.getByRole('button', { name: label, exact: true }).click(); await page.getByRole('option', { name, exact: true }).click(); };
  await choose('免打扰开始时间：小时', '23'); await choose('免打扰开始时间：分钟', '15');
  const settings = await page.evaluate(() => window.peerAgent.getSettings());
  assert.equal(settings.projectAgent.quietHours.start, '23:15');
  assert.equal(settings.projectAgent.quietHours.enabled, previous !== 'true');
  assert.equal(await page.locator('.general-bots-hours input').count(), 0);
  checks.push('custom quiet switch and HH:mm field use keyboard, save canonical values and expose independent labels');
  await page.locator('.settings-nav').getByRole('button', { name: '外观', exact: true }).click();
  await page.locator('.settings-nav').getByRole('button', { name: '通用', exact: true }).click();
  await until(() => quiet.getAttribute('aria-checked'), value => value === String(previous !== 'true'));
  await until(() => page.getByRole('button', { name: '免打扰开始时间：小时', exact: true }).textContent(), value => value?.trim() === '23');
  assert.equal((await page.getByRole('button', { name: '免打扰开始时间：分钟', exact: true }).textContent()).trim(), '15');
  checks.push('returning to General reads saved quiet hours instead of the initial bootstrap snapshot');
  await choose('语言', 'English');
  const englishNav = page.locator('.settings-nav');
  await englishNav.getByRole('button', { name: 'Model Providers', exact: true }).waitFor();
  assert.equal(await page.getByRole('button', { name: 'Interface', exact: true }).count(), 0);
  assert.equal(await englishNav.getByRole('button', { name: 'Developer', exact: true }).count(), 0);
  await englishNav.getByRole('button', { name: 'Execution Engines', exact: true }).click();
  await page.getByRole('heading', { name: 'Execution Engines', exact: true }).waitFor();
  await englishNav.getByRole('button', { name: 'Settings', exact: true }).click();
  await until(() => page.locator('.bot-settings-button').evaluate(node => node === document.activeElement), Boolean);
  await page.locator('.bot-shell').waitFor();
  const englishTrigger = page.getByRole('button', { name: 'Bot settings', exact: true });
  assert.equal(await englishTrigger.getAttribute('title'), 'Bot settings');
  await englishTrigger.click(); await page.getByRole('tab', { name: 'General', exact: true }).click();
  await page.locator(BOT_DETAIL_CLOSE).click();
  checks.push('English settings and drawer labels refresh from persisted locale');
  assert.equal(app.windows().some(window =>
    ['quick-chat', 'quick-chat-popover'].includes(new URL(window.url()).searchParams.get('window'))), false);
  await page.locator('.bot-settings-button').click();
  await checkQuickChatShortcutSettingsAbsent({ page, report });
  checks.push('shortcut settings expose only the existing app-local New Task shortcut');
  await page.locator('.settings-nav').getByRole('button', { name: 'General', exact: true }).click();
  await choose('Language', '简体中文');
  await page.locator('.settings-nav').getByRole('button', { name: '设置', exact: true }).click();
  await page.emulateMedia({ reducedMotion: 'no-preference' });
}

async function checkSettings({ page, until, report, captureDirectory, effortCommandFile }) {
  const form = page.locator('.bot-settings-tab');
  await form.waitFor();
  const pressSwitch = async control => {
    // Durable profile publication can precede the renderer's save completion.
    // Keyboard press does not wait for an enabled control as click does.
    await until(() => control.isEnabled(), Boolean);
    await control.press('Space');
  };
  const workspaceId = (await page.locator('.bot-row.is-open').getAttribute('id')).slice('bot-row-'.length);
  const profile = () => page.evaluate(async workspaceId => (await window.peerAgent.projectAgentGet({ workspaceId })).item.profile, workspaceId);
  const original = await profile();
  const brainTab = page.getByRole('tab', { name: '大脑与能力', exact: true });
  const generalTab = page.getByRole('tab', { name: '通用', exact: true });
  await brainTab.click();
  const brain = page.locator('.bot-brain-tab');
  const advanced = brain.locator('.bot-model-advanced');
  const runtime = form.locator('.bot-runtime-settings');
  assert.equal(await advanced.getAttribute('open'), null);
  assert.equal(await brain.locator('.bot-model-settings-row').first().locator('.pa-cascading-trigger').isVisible(), true);
  assert.equal(await advanced.locator('.pa-cascading-trigger').first().isVisible(), false);
  await checkBotModels({ page, until, report, captureDirectory, effortCommandFile, workspaceId, original });
  await generalTab.click();
  assert.equal(await runtime.getAttribute('open'), null);
  const handoff = form.getByRole('switch', { name: '通过验证并按规则签收后，自动合回项目', exact: true });
  const switchPaint = await handoff.evaluate(node => {
    const track = node.getBoundingClientRect(), thumb = node.querySelector('.peer-switch-thumb').getBoundingClientRect();
    return { track: { width: track.width, height: track.height }, thumb: { width: thumb.width, height: thumb.height },
      trackColor: getComputedStyle(node).backgroundColor, thumbColor: getComputedStyle(node.querySelector('.peer-switch-thumb')).backgroundColor };
  });
  assert.equal(switchPaint.track.width, 40);
  assert.equal(switchPaint.track.height, 23);
  assert.equal(switchPaint.thumb.width, 15);
  assert.notEqual(switchPaint.trackColor, switchPaint.thumbColor, 'switch thumb must be visible');
  await handoff.focus(); await pressSwitch(handoff);
  await until(profile, p => p.autoHandoffOnPolicyAccept === !(original.autoHandoffOnPolicyAccept === true));
  await pressSwitch(handoff);
  await until(profile, p => p.autoHandoffOnPolicyAccept === (original.autoHandoffOnPolicyAccept === true));
  await form.getByRole('button', { name: '开工前批准计划', exact: true }).click();
  await page.getByRole('option', { name: '所有任务先批准', exact: true }).click();
  await until(profile, p => p.planApproval === 'always');
  await form.getByRole('button', { name: '如何签收结果', exact: true }).click();
  await page.getByRole('option', { name: '由我确认结果', exact: true }).click();
  await until(profile, p => p.acceptancePolicy === 'confirm');
  await brainTab.click();
  await advanced.locator('summary').focus(); await advanced.locator('summary').press('Enter');
  assert.notEqual(await advanced.getAttribute('open'), null);
  const local = advanced.getByRole('switch', { name: '只使用本地模型', exact: true });
  await pressSwitch(local); await until(profile, p => p.modelPolicy?.scope?.localOnly === true);
  await pressSwitch(local); await until(profile, p => p.modelPolicy?.scope?.localOnly === false);
  if (captureDirectory) await page.screenshot({ path: path.join(captureDirectory, 'settings-advanced.png') });
  await advanced.locator('summary').press('Enter');
  await generalTab.click();
  await runtime.locator('summary').press('Enter');
  await runtime.getByText('影响所有机器人', { exact: true }).waitFor();
  const oldConcurrency = (await page.evaluate(() => window.peerAgent.getSettings())).projectAgent.concurrency || 4;
  const nextConcurrency = oldConcurrency === 5 ? 4 : 5;
  await runtime.getByRole('button', { name: '同时处理的轮数', exact: true }).click();
  await page.getByRole('option', { name: String(nextConcurrency), exact: true }).click();
  await until(() => page.evaluate(() => window.peerAgent.getSettings()), s => s.projectAgent.concurrency === nextConcurrency);
  await runtime.getByRole('button', { name: '同时处理的轮数', exact: true }).click();
  await page.getByRole('option', { name: String(oldConcurrency), exact: true }).click();
  await until(() => page.evaluate(() => window.peerAgent.getSettings()), s => s.projectAgent.concurrency === oldConcurrency);
  await runtime.getByRole('button', { name: '在桌面接管', exact: true }).scrollIntoViewIfNeeded();
  const hostPaint = await runtime.locator('.bot-host-action').evaluate(node => {
    const button = node.getBoundingClientRect(), icon = node.querySelector('svg').getBoundingClientRect();
    return { display: getComputedStyle(node).display, centered: Math.abs(icon.y + icon.height / 2 - button.y - button.height / 2) < 2 };
  });
  // Flex items blockify inline-flex in computed style; geometry proves icon/text alignment.
  assert.equal(hostPaint.display, 'flex'); assert.equal(hostPaint.centered, true);
  assert.equal(await tabsVisible(page), true, 'drawer tabs must remain visible after settings scroll');
  if (captureDirectory) await page.screenshot({ path: path.join(captureDirectory, 'settings-runtime.png') });
  await runtime.locator('summary').press('Enter');
  const originalTheme = await page.evaluate(() => ({ theme: document.documentElement.dataset.theme, palette: document.documentElement.dataset.palette }));
  const themedSwitches = [];
  for (const palette of ['catppuccin', 'frost']) for (const theme of ['light', 'dark']) {
    await page.evaluate(({ theme, palette }) => {
      document.documentElement.dataset.theme = theme;
      document.documentElement.dataset.palette = palette;
    }, { theme, palette });
    for (const checked of [false, true]) {
      if ((await handoff.getAttribute('aria-checked') === 'true') !== checked) await pressSwitch(handoff);
      await until(profile, p => (p.autoHandoffOnPolicyAccept === true) === checked);
      await settleColorTransitions(page);
      const paint = await handoff.evaluate(node => {
        const track = getComputedStyle(node).backgroundColor;
        const thumb = getComputedStyle(node.querySelector('.peer-switch-thumb')).backgroundColor;
        const luminance = value => value.match(/[\d.]+/g).slice(0, 3).map(Number).map(x => x / 255)
          .map(x => x <= 0.04045 ? x / 12.92 : ((x + 0.055) / 1.055) ** 2.4)
          .reduce((n, x, i) => n + x * [0.2126, 0.7152, 0.0722][i], 0);
        const values = [luminance(track), luminance(thumb)].sort((a, b) => b - a);
        return { theme: document.documentElement.dataset.theme, palette: document.documentElement.dataset.palette,
          checked: node.getAttribute('aria-checked') === 'true', track, thumb, contrast: (values[0] + 0.05) / (values[1] + 0.05) };
      });
      assert.ok(paint.contrast >= 3, 'switch thumb contrast must reach 3:1 in each theme and state');
      themedSwitches.push(paint);
      if (captureDirectory && palette === 'frost' && !checked) {
        await settingsFirstScreen(page, '.bot-settings-hero');
        await page.screenshot({ path: path.join(captureDirectory, `settings-default-${theme}.png`) });
      }
    }
    await pressSwitch(handoff);
    await until(profile, p => p.autoHandoffOnPolicyAccept !== true);
  }
  if (original.autoHandoffOnPolicyAccept === true) await pressSwitch(handoff);
  await until(profile, p => (p.autoHandoffOnPolicyAccept === true) === (original.autoHandoffOnPolicyAccept === true));
  await settleColorTransitions(page);
  await settingsFirstScreen(page, '.bot-settings-hero');
  if (captureDirectory) await page.screenshot({ path: path.join(captureDirectory, 'settings-default.png') });
  await page.evaluate(original => {
    for (const key of ['theme', 'palette']) if (original[key] === undefined) delete document.documentElement.dataset[key]; else document.documentElement.dataset[key] = original[key];
  }, originalTheme);
  report.settingsLayout = { switchPaint, hostPaint, planApproval: 'always', acceptancePolicy: 'confirm', globalSettingRestored: true,
    themedSwitches,
    scope: 'Actual isolated source UI and persistence, no model or permission grant exercised' };
  report.accessibility.push('settings groups, keyboard disclosures, visible switches, policy/local-model/global-concurrency persistence and sticky tabs');
  await page.evaluate(async ({ workspaceId, original }) => {
    const result = await window.peerAgent.projectAgentUpdateProfile({ workspaceId, planApproval: original.planApproval || 'never', acceptancePolicy: original.acceptancePolicy || 'auto', modelPolicy: original.modelPolicy || {} });
    if (!result.ok) throw Error('Fixture policy restore failed');
  }, { workspaceId, original });
}

async function checkBotModels({ page, until, report, captureDirectory, effortCommandFile, workspaceId, original }) {
  const form = page.locator('.bot-brain-tab');
  const getBot = id => page.evaluate(async workspaceId => (await window.peerAgent.projectAgentGet({ workspaceId })).item.profile, id);
  const globalConfig = () => page.evaluate(async () => ({
    routing: await window.peerAgent.modelRoutingGet(),
    providers: await window.peerAgent.llmListProviders(),
  }));
  // Opening Brain starts runtime discovery. Compare complete catalogues, including
  // probe metadata, once the cold probe has finished publishing its results.
  const globalBefore = await until(globalConfig, view => !view.routing.runtimes?.some(runtime => runtime.probing));
  const otherId = await page.evaluate(async workspaceId => (await window.peerAgent.projectAgentList()).items
    .find(item => item.workspaceId !== workspaceId).workspaceId, workspaceId);
  const otherBefore = await getBot(otherId);
  const models = await page.evaluate(async workspaceId => (await window.peerAgent.projectAgentGet({ workspaceId })).modelOptions, workspaceId);
  const first = models.find(model => model.label === 'RC Bot model A');
  const second = models.find(model => model.label === 'RC Bot model B');
  assert.ok(first && second, 'production model projection must expose both configured fixtures');
  assert.equal(await form.locator(':scope > section').first().getByRole('heading', { name: '机器人模型', exact: true }).count(), 1);
  await settingsFirstScreen(page);
  const row = role => form.locator('.bot-model-settings-row').filter({ has: page.getByText(role, { exact: true }) });
  const picker = role => row(role).locator('.pa-cascading-trigger');
  const choose = (role, model) => chooseModelInPanel({ page, picker: picker(role), model });
  const slider = page.getByRole('slider', { name: '思考强度', exact: true });
  const setLowEffort = async (control, role) => {
    await until(() => control.isEnabled(), Boolean);
    await control.click();
    await slider.focus(); await slider.press('Home');
    await until(() => getBot(workspaceId), profile => profile.modelPolicy?.overrides?.[role]?.reasoningEffort === 'low');
  };
  await form.locator('.bot-model-advanced summary').click();
  await choose('任务执行', second);
  await until(() => getBot(workspaceId), profile => profile.modelPolicy?.overrides?.session_worker?.modelProviderId === second.id);
  // Native routing may initially inherit a higher effort. Commit a distinct
  // worker setting through the owner UI before testing conversation-role isolation.
  assert.equal(second.reasoningEffortLevels[0], 'low');
  await setLowEffort(picker('任务执行'), 'session_worker');
  await page.keyboard.press('Escape');
  await choose('对话模型', first);
  await until(() => getBot(workspaceId), profile => profile.modelPolicy?.overrides?.project_agent?.modelProviderId === first.id);
  const highEffort = first.reasoningEffortLevels.at(-1);
  const strength = picker('对话模型');
  await until(() => strength.isEnabled(), Boolean);
  await strength.click();
  if (effortCommandFile) await checkEffortStability({ page, slider, strength, until, getBot: () => getBot(workspaceId),
    failNext: () => writeFileSync(effortCommandFile, JSON.stringify({ failNext: true })), report, captureDirectory, highEffort });
  await slider.focus(); await slider.press('End');
  await until(() => getBot(workspaceId), profile => profile.modelPolicy?.overrides?.project_agent?.reasoningEffort === highEffort);
  await page.keyboard.press('Escape');
  assert.equal(await form.isVisible(), true, 'Escape from the strength popover keeps the drawer open');
  await page.locator(BOT_DETAIL_CLOSE).click();
  await page.getByRole('button', { name: '机器人设置', exact: true }).click();
  await page.getByRole('tab', { name: '大脑与能力', exact: true }).click();
  await until(() => picker('对话模型').locator('.model-selection-trigger-label').textContent(), text => text === first.label);
  await form.locator('.bot-model-advanced summary').click();
  assert.equal(await picker('任务执行').locator('.model-selection-trigger-label').textContent(), second.label);
  assert.equal(await row('对话模型').locator('.bot-model-control').getAttribute('data-effort'), highEffort);
  if (captureDirectory) {
    const panel = await openModelProvider({ page, picker: picker('对话模型'), model: second });
    await panel.locator('.model-selection-model').filter({ has: page.getByText(second.label, { exact: true }) }).waitFor();
    await page.screenshot({ path: path.join(captureDirectory, 'settings-model-picker.png') });
    await page.keyboard.press('Escape');
  }
  await choose('对话模型', second);
  const switched = await until(() => getBot(workspaceId), profile => profile.modelPolicy?.overrides?.project_agent?.modelProviderId === second.id);
  assert.equal(switched.modelPolicy.overrides.project_agent.mode, 'fixed');
  assert.equal(switched.modelPolicy.overrides.project_agent.reasoningEffort, highEffort);
  assert.deepEqual(switched.modelPolicy.overrides.session_worker, { mode: 'fixed', modelProviderId: second.id, reasoningEffort: 'low' });
  assert.deepEqual(switched.modelPolicy.overrides.verifier, original.modelPolicy?.overrides?.verifier);
  if (effortCommandFile) await checkModelSwitch({ page, picker: picker('对话模型'), first, second,
    getBot: () => getBot(workspaceId), failNext: () => writeFileSync(effortCommandFile, JSON.stringify({ failNext: true })), until, report });
  await choose('对话模型', null);
  const inherited = await until(() => getBot(workspaceId), profile => !profile.modelPolicy?.overrides?.project_agent);
  assert.deepEqual(inherited.modelPolicy.overrides.session_worker, switched.modelPolicy.overrides.session_worker);
  assert.deepEqual(await globalConfig(), globalBefore, 'bot model selection must not change the global catalogue or routing');
  assert.deepEqual(await getBot(otherId), otherBefore, 'bot model selection must not change another bot');
  await page.evaluate(async ({ workspaceId, policy }) => {
    const result = await window.peerAgent.projectAgentUpdateProfile({ workspaceId, modelPolicy: policy });
    if (!result.ok) throw Error('Fixture model policy restore failed');
  }, { workspaceId, policy: original.modelPolicy || {} });
  await page.locator(BOT_DETAIL_CLOSE).click();
  await page.getByRole('button', { name: '机器人设置', exact: true }).click();
  await page.getByRole('tab', { name: '大脑与能力', exact: true }).click();
  const restored = await page.evaluate(async workspaceId => (await window.peerAgent.projectAgentGet({ workspaceId })).modelViews, workspaceId);
  assert.equal(restored.session_worker.resolution.ok, true);
  await until(() => row('任务执行').locator('.bot-model-control').getAttribute('data-model-id'), id => id === restored.session_worker.resolution.selection.modelProviderId);
  if (effortCommandFile) {
    await page.locator(BOT_DETAIL_CLOSE).click();
    const compactStrength = page.locator('.bot-composer .model-selection-trigger');
    await chooseModelInPanel({ page, picker: compactStrength, model: first });
    await until(() => getBot(workspaceId), profile => profile.modelPolicy?.overrides?.project_agent?.modelProviderId === first.id);
    await setLowEffort(compactStrength, 'project_agent');
    await checkEffortStability({ page, slider, strength: compactStrength, until,
      getBot: () => getBot(workspaceId), failNext: () => writeFileSync(effortCommandFile, JSON.stringify({ failNext: true })),
      report, captureDirectory, highEffort, scope: 'composer' });
    await page.keyboard.press('Escape');
    await page.evaluate(async ({workspaceId,policy}) => window.peerAgent.projectAgentUpdateProfile({workspaceId,modelPolicy:policy}),
      {workspaceId,policy:original.modelPolicy||{}});
    await page.getByRole('button', { name: '机器人设置', exact: true }).click(); await page.getByRole('tab', { name: '大脑与能力', exact: true }).click();
  }
  report.botModelSettings = { fixedSelectionSaved: true, effortSaved: true, effortRetained: true, reopenRetained: true, modelSwitchSaved: true, inheritanceRestored: true,
    independentRoles: true, otherBotUnchanged: true, globalConfigUnchanged: true,
    scope: 'Production model catalogue projection, settings DOM, IPC validation and durable profile; no real model request' };
  report.accessibility.push('bot models and declared reasoning strength save and survive reopen; unified panel switch and inherit preserve other roles, bots and global routing');
}

async function settingsFirstScreen(page, selector = '.bot-policy-fields h2') {
  await page.locator('.bot-drawer-body').evaluate(node => {
    const scroller = node.querySelector(':scope > .bot-detail-content') ?? node;
    scroller.scrollTop = 0;
  });
  await page.waitForFunction(selector => {
    const body = document.querySelector('.bot-drawer-body');
    const scroller = body?.querySelector(':scope > .bot-detail-content') ?? body;
    const heading = body?.querySelector(selector);
    if (!heading || !scroller) return false;
    const title = heading.getBoundingClientRect(), viewport = scroller.getBoundingClientRect();
    return title.top >= viewport.top - 1 && title.bottom <= viewport.bottom + 1;
  }, selector, { timeout: 5000 });
}

async function settleColorTransitions(page) {
  // Wait for this control's real theme colors; unrelated offscreen transitions can be paused.
  // Earlier disclosure/scroll actions can leave the pointer on this switch.
  // Compare the idle theme colors with keyboard focus intact, rather than its hover fill.
  await page.mouse.move(10, 10);
  assert.equal(await page.locator('#bot-auto-handoff').evaluate(node => node.matches(':hover')), false);
  await page.waitForFunction(() => {
    const node = document.querySelector('#bot-auto-handoff'), style = getComputedStyle(node);
    const canvas = document.createElement('canvas'); canvas.width = canvas.height = 1;
    const ctx = canvas.getContext('2d', { willReadFrequently: true });
    const rgb = value => { ctx.clearRect(0, 0, 1, 1); ctx.fillStyle = value; ctx.fillRect(0, 0, 1, 1); return [...ctx.getImageData(0, 0, 1, 1).data].join(','); };
    const checked = node.getAttribute('aria-checked') === 'true';
    return rgb(style.backgroundColor) === rgb(style.getPropertyValue(checked ? '--graphite-base' : '--paper-sunken').trim())
      && rgb(getComputedStyle(node.querySelector('.peer-switch-thumb')).backgroundColor) === rgb(style.getPropertyValue(checked ? '--paper-sheet' : '--graphite-soft').trim());
  }, null, { polling: 50, timeout: 5000 });
}

async function tabsVisible(page) {
  return page.locator('.bot-drawer-tabs').evaluate(node => {
    const rect = node.getBoundingClientRect();
    return rect.top >= 0 && rect.bottom <= window.innerHeight;
  });
}
