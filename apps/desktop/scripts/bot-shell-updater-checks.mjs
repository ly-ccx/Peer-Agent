import assert from 'node:assert/strict';
import { readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { auditUpdaterProgress, connectUpdateFixture, updateFixture } from './updater-progress-visual-audit.mjs';
import { checkUpdaterMinimize } from './updater-minimize-checks.mjs';
import { botThemeOption, setBotTheme } from './bot-theme-settings.mjs';

async function captureRetina(page, locator, directory, filename) {
  const viewport = await page.evaluate(() => ({ width: innerWidth, height: innerHeight }));
  const device = await page.context().newCDPSession(page);
  try {
    await device.send('Emulation.setDeviceMetricsOverride', { ...viewport, mobile: false, deviceScaleFactor: 2 });
    assert.equal(await page.evaluate(() => devicePixelRatio), 2);
    const rect = await locator.boundingBox();
    const x = Math.floor(rect.x), y = Math.floor(rect.y);
    const width = Math.ceil(rect.x + rect.width) - x, height = Math.ceil(rect.y + rect.height) - y;
    const capture = async scale => {
      const { data } = await device.send('Page.captureScreenshot', {
        format: 'png', captureBeyondViewport: true, clip: { x, y, width, height, scale },
      });
      return Buffer.from(data, 'base64');
    };
    let png = await capture(1);
    if (png.readUInt32BE(16) !== width * 2) png = await capture(2);
    assert.deepEqual([png.readUInt32BE(16), png.readUInt32BE(20)], [width * 2, height * 2]);
    const file = path.join(directory, filename);
    writeFileSync(file, png);
    return { file, width: width * 2, height: height * 2 };
  } finally {
    await device.send('Emulation.clearDeviceMetricsOverride');
    await device.detach();
  }
}

export async function checkBotShellUpdater({ page, app, emitUpdaterEvent, until, report, home, captureDirectory, visualAudit = false }) {
  const checks = report.updater = [];
  const footer = page.locator('.bot-column-footer');
  const version = footer.locator('.bot-version-subtitle');
  const upgrade = footer.locator('.bot-upgrade');
  const settingsTrigger = footer.getByRole('button', { name: '设置', exact: true });
  const settings = page.getByRole('dialog', { name: '设置', exact: true });
  const nav = settings.locator('.settings-nav');
  const dialog = page.getByRole('dialog', { name: '发现新版本', exact: true });
  const settingsFile = path.join(home, 'settings.json');
  const readSettings = () => JSON.parse(readFileSync(settingsFile, 'utf8'));
  const idleEvent = { type: 'update-not-available' };
  const availableEvent = { type: 'update-available', version: '0.1.0-rc.99' };
  const readyEvent = { type: 'update-downloaded', version: availableEvent.version };
  const initial = await page.evaluate(() => window.peerAgent.updaterGetStatus());
  const originalMode = (await page.evaluate(() => window.peerAgent.getSettings())).appearance?.mode ?? 'system';

  const resize = async width => {
    await page.locator('.app-settings-page').waitFor({ state: 'detached' });
    const resizer = page.locator('.bot-column-resizer');
    if (width === 292) await resizer.dblclick();
    else {
      await resizer.focus();
      await resizer.press(width === 360 ? 'End' : 'Home');
      if (width === 248) await resizer.press('ArrowRight');
    }
    await page.waitForFunction(expected => (
      Math.round(document.querySelector('.bot-column')?.getBoundingClientRect().width) === expected
    ), width);
  };
  const closeFromKeyboard = async (surface, trigger) => {
    await page.keyboard.press('Escape');
    await surface.waitFor({ state: 'detached' });
    try {
      await page.waitForFunction(node => node === document.activeElement, await trigger.elementHandle(), { timeout: 5000 });
    } catch (error) {
      report.footerFocusFailure = await trigger.evaluate(node => ({
        target: node.outerHTML, active: document.activeElement?.outerHTML.slice(0, 240),
        inert: node.closest('[inert]')?.outerHTML.slice(0, 240),
        dialogs: [...document.querySelectorAll('[role="dialog"]')].map(node => node.className),
      }));
      throw error;
    }
  };

  await emitUpdaterEvent(idleEvent);
  await version.waitFor();
  await upgrade.waitFor({ state: 'detached' });
  assert.equal(await version.textContent(), `v${initial.currentVersion}`);
  assert.equal(await footer.locator('.bot-version-subtitle').count(), 1);
  assert.equal(await footer.getByRole('button').count(), 3);
  assert.equal(await footer.locator('button.bot-settings-button').count(), 1);
  assert.equal(await footer.locator('button.bot-usage-button').count(), 1);
  assert.equal(await footer.getByRole('button', { name: '手机远程连接', exact: true }).count(), 1);
  assert.equal(await footer.locator('.pa-dropdown-trigger').count(), 0);
  assert.equal(await settingsTrigger.locator('svg.bot-settings-icon').count(), 1);
  assert.equal(await settingsTrigger.locator('svg').textContent(), '');
  assert.equal((await settingsTrigger.textContent()).trim(), '设置');
  await settingsTrigger.press('Enter');
  await settings.waitFor();
  await settings.getByRole('heading', { name: '通用', exact: true }).waitFor();
  assert.equal(await page.getByRole('menu').count(), 0);
  assert.equal(await nav.getByRole('button', { name: '自动化', exact: true }).count(), 0);
  for (const name of ['快捷键', '更新与关于']) {
    const button = nav.getByRole('button', { name, exact: true });
    await button.press('Enter');
    assert.equal(await button.getAttribute('aria-current'), 'page');
  }
  await closeFromKeyboard(settings, settingsTrigger);
  await settingsTrigger.click();
  await settings.locator('.settings-nav-header button').click();
  await settings.waitFor({ state: 'detached' });
  await until(() => settingsTrigger.evaluate(node => node === document.activeElement), Boolean);
  checks.push('Settings opens General in one step; shortcuts and updates are keyboard reachable, and Escape and Back restore focus');

  await settingsTrigger.click();
  await botThemeOption(page, 'light').press('Space');
  await until(() => readSettings().appearance?.mode, mode => mode === 'light');
  await page.waitForFunction(() => document.documentElement.dataset.theme === 'light');
  await page.keyboard.press('ArrowRight');
  await until(() => readSettings().appearance?.mode, mode => mode === 'dark');
  await page.waitForFunction(() => document.documentElement.dataset.theme === 'dark');
  assert.equal(await botThemeOption(page, 'dark').evaluate(node => node === document.activeElement), true);
  await page.keyboard.press('End');
  await until(() => readSettings().appearance?.mode, mode => mode === 'system');
  assert.equal(await botThemeOption(page, 'system').getAttribute('aria-checked'), 'true');
  for (const colorScheme of ['light', 'dark']) {
    await page.emulateMedia({ colorScheme });
    await page.waitForFunction(expected => document.documentElement.dataset.theme === expected, colorScheme);
  }
  await page.emulateMedia({ colorScheme: null });
  await closeFromKeyboard(settings, settingsTrigger);
  await page.reload();
  await settingsTrigger.click();
  assert.equal(await botThemeOption(page, 'system').getAttribute('aria-checked'), 'true');
  await closeFromKeyboard(settings, settingsTrigger);
  checks.push('Appearance saves Light, Dark and System, supports Space/arrows/End and follows both system color schemes after selection');

  for (const [preference, option] of [
    ['beta', 'Beta（尝鲜版）'], ['stable', '正式（稳定版）'], ['auto', '自动（跟随当前版本）'],
  ]) {
    await settingsTrigger.click();
    await nav.getByRole('button', { name: '更新与关于', exact: true }).click();
    const settingsChannel = settings.getByRole('button', { name: '更新通道', exact: true });
    await settingsChannel.waitFor();
    assert.equal(await settingsChannel.locator('svg').count(), 1);
    await settingsChannel.press('Enter');
    const listbox = page.getByRole('listbox', { name: '更新通道', exact: true });
    await listbox.waitFor();
    await page.keyboard.press('Escape');
    await listbox.waitFor({ state: 'detached' });
    assert.equal(await settings.isVisible(), true);
    assert.equal(await settingsChannel.evaluate(node => node === document.activeElement), true);
    await settingsChannel.click();
    await page.getByRole('option', { name: option, exact: true }).click();
    await until(() => page.evaluate(() => window.peerAgent.updaterGetStatus()), state => state.preference === preference);
    assert.equal(readSettings().updateChannel, preference);
    await settings.locator('.settings-nav-header button').click();
    assert.equal(await footer.locator('.pa-dropdown-trigger').count(), 0);
  }
  checks.push('Updates & about retains its SVG channel selector, keyboard focus and all three persisted preferences through production IPC');

  await resize(240);
  const capture = async (locator, filename) => {
    if (captureDirectory) (report.updaterRetina ??= []).push(await captureRetina(page, locator, captureDirectory, filename));
  };
  await emitUpdaterEvent(idleEvent);
  await upgrade.waitFor({ state: 'detached' });
  await setBotTheme(page, 'light');
  await page.mouse.move(0, 0);
  await capture(footer, 'footer-idle-240-light.png');
  await setBotTheme(page, 'dark');
  await page.mouse.move(0, 0);
  await capture(footer, 'footer-idle-240-dark.png');
  await settingsTrigger.click();
  await botThemeOption(page, 'dark').waitFor();
  await settings.and(page.locator('.is-settled')).waitFor();
  await capture(settings, 'settings-appearance-dark.png');
  await closeFromKeyboard(settings, settingsTrigger);

  await emitUpdaterEvent(availableEvent);
  await upgrade.click();
  await dialog.waitFor();
  await closeFromKeyboard(dialog, upgrade);
  await emitUpdaterEvent(connectUpdateFixture);
  await upgrade.locator('.update-progress-ring').waitFor();
  await upgrade.click();
  await dialog.getByRole('progressbar').waitFor();
  await closeFromKeyboard(dialog, upgrade);
  await emitUpdaterEvent(readyEvent);
  await upgrade.and(footer.locator('.is-install')).waitFor();
  await page.mouse.move(0, 0);
  await version.click();
  await capture(footer, 'footer-update-240-dark.png');
  await upgrade.click();
  await dialog.getByRole('button', { name: '安装', exact: true }).waitFor();
  await closeFromKeyboard(dialog, upgrade);
  checks.push('Update, progress and install share the existing dialog and restore their footer focus on Escape');

  report.updaterPhaseScope = 'Renderer update phases are synthetic; production updater preferences use real IPC';
  const versionLabel = `v${initial.currentVersion}`;
  const fit = async (locale, theme, width, phase) => {
    assert.equal(await footer.getByRole('button').count(), phase === 'idle' ? 3 : 4);
    assert.equal(await footer.locator('.pa-dropdown-trigger').count(), 0);
    const layouts = await footer.evaluate((node, { locale, width, phase }) => {
      const box = element => element?.getBoundingClientRect().toJSON() ?? null;
      const column = node.closest('.bot-column');
      const version = node.querySelector('.bot-version-subtitle');
      const upgrade = node.querySelector('.bot-upgrade');
      const measure = () => {
        const text = document.createRange();
        text.selectNodeContents(version);
        return {
          column: box(column), footer: box(node), settings: box(node.querySelector('.bot-settings-button')),
          usage: box(node.querySelector('.bot-usage-button')),
          remote: box(node.querySelector('.bot-remote-button')),
          spacer: box(node.querySelector('.bot-footer-spacer')), version: box(version), upgrade: box(upgrade),
          newBot: box(column.querySelector('.bot-new')), value: box(upgrade?.querySelector('.bot-upgrade-value')),
          viewport: innerHeight, versionLabel: version.textContent, versionClientWidth: version.clientWidth,
          versionScrollWidth: version.scrollWidth, versionTextWidth: text.getBoundingClientRect().width,
          versionClipped: version.scrollWidth > version.clientWidth, footerOverflow: node.scrollWidth > node.clientWidth,
        };
      };
      const layouts = [measure()];
      if (width !== 240) return layouts;

      // Keep the real controls and phase mounted while probing version text at the minimum width.
      const versionText = version.firstChild;
      const original = versionText.nodeValue;
      const installText = phase === 'install' ? upgrade.firstChild : null;
      const install = installText?.nodeValue;
      try {
        for (const candidate of ['v0.1.0', 'v0.1.0-rc.999']) {
          versionText.nodeValue = candidate;
          layouts.push(measure());
        }
        if (installText) {
          installText.nodeValue = locale === 'zh-CN' ? '重启更新' : 'Restart';
          layouts.push({ ...measure(), restartLabel: installText.nodeValue });
        }
      } finally {
        versionText.nodeValue = original;
        if (installText) installText.nodeValue = install;
      }
      return layouts;
    }, { locale, width, phase });
    assert.equal(layouts[0].versionLabel, versionLabel);
    const center = box => (box.top + box.bottom) / 2;
    for (const layout of layouts) {
      (report.updaterLayouts ??= []).push({ locale, theme, width, phase, ...layout });
      const boxes = [layout.settings, layout.usage, layout.remote, layout.version, layout.newBot, ...(layout.upgrade ? [layout.upgrade] : [])];
      assert.equal(layout.footerOverflow, false, 'footer has no horizontal scroll overflow');
      assert.equal(layout.versionClipped, false, JSON.stringify({ locale, theme, width, phase, layout }));
      assert.ok(boxes.every(item => (
        item.width > 0 && item.left >= layout.column.left && item.right <= layout.column.right
        && item.top >= 0 && item.bottom <= layout.viewport
      )), 'settings, usage, mobile remote, version, update control and toolbar New stay inside the column');
      assert.equal(layout.footer.width, layout.column.width, 'footer spans the column');
      assert.equal(layout.footer.height, 44);
      assert.equal(layout.settings.height, 30);
      assert.ok(layout.spacer.width >= 6);
      assert.ok(layout.newBot.height >= 24);
      assert.ok(layout.settings.right + 6 <= layout.version.left + 0.01, 'settings and version are separated');
      assert.ok(layout.settings.right <= layout.usage.left
        && layout.usage.right <= layout.remote.left && layout.remote.right <= layout.version.left,
        'usage and mobile remote stay between settings and the version without overlap');
      assert.ok(Math.abs(center(layout.settings) - center(layout.version)) <= 0.5);
      if (phase === 'idle') assert.equal(layout.upgrade, null);
      else {
        assert.equal(layout.upgrade.height, 24);
        assert.ok(layout.version.right <= layout.upgrade.left);
        assert.ok(Math.abs(center(layout.version) - center(layout.upgrade)) <= 0.5);
        if (layout.value) {
          assert.ok(Math.abs((layout.value.left + layout.value.width / 2) - (layout.upgrade.left + layout.upgrade.width / 2)) <= 1);
        }
      }
    }
  };
  for (const [locale, settingsLabel] of [['zh-CN', '设置'], ['en-US', 'Settings']]) {
    if (locale === 'en-US') {
      await page.evaluate(locale => window.peerAgent.setLocale(locale), locale);
      await page.reload();
    }
    await footer.getByRole('button', { name: settingsLabel, exact: true }).waitFor();
    for (const theme of ['light', 'dark']) {
      await setBotTheme(page, theme);
      for (const width of [240, 248, 292, 360]) {
        await resize(width);
        await emitUpdaterEvent(idleEvent);
        await upgrade.waitFor({ state: 'detached' });
        await fit(locale, theme, width, 'idle');
        await emitUpdaterEvent(availableEvent);
        await upgrade.waitFor();
        assert.equal(await upgrade.textContent(), locale === 'zh-CN' ? '更新' : 'Update');
        await fit(locale, theme, width, 'available');
        await emitUpdaterEvent(connectUpdateFixture);
        const tooltip = page.getByRole('tooltip').and(page.locator('.update-progress-tooltip'));
        await upgrade.hover();
        await until(() => tooltip.textContent(), text => text.includes('126.4 MB'));
        await fit(locale, theme, width, 'connecting');
        await emitUpdaterEvent(updateFixture);
        await until(() => footer.locator('.bot-upgrade-value').textContent(), text => text === '38');
        await fit(locale, theme, width, 'progress');
        assert.match(await tooltip.textContent(), /48\.2 \/ 126\.4 MB · 6\.4 MB\/s/);
        assert.ok(await tooltip.evaluate(node => {
          const box = node.getBoundingClientRect();
          return box.left >= 0 && box.top >= 0 && box.right <= innerWidth && box.bottom <= innerHeight;
        }), 'Frost tooltip stays inside the viewport');
        await page.mouse.move(1, 1);
        await tooltip.waitFor({ state: 'detached' });
        await emitUpdaterEvent(readyEvent);
        await upgrade.and(footer.locator('.is-install')).waitFor();
        assert.equal(await upgrade.textContent(), locale === 'zh-CN' ? '安装' : 'Install');
        await fit(locale, theme, width, 'install');
      }
    }
  }
  checks.push('idle, available, connecting, progress and install fit both locales and Frost themes down to 240px with stable and long RC versions');
  await page.evaluate(() => window.peerAgent.setLocale('zh-CN'));
  await page.reload();
  await until(() => version.textContent(), label => label === `v${initial.currentVersion}`);
  await resize(292);
  await setBotTheme(page, originalMode);
  assert.equal((await page.evaluate(() => window.peerAgent.updaterGetStatus())).preference, 'auto');
  checks.push('reload restores the package version and persisted updater preference');
  if (visualAudit) await auditUpdaterProgress({ page, emitUpdaterEvent, until, report, directory: captureDirectory });
  await checkUpdaterMinimize({ page, app, emitUpdaterEvent, report, captureDirectory,
    injectFrameGap: process.argv.includes('--updater-frame-gap') });
}
