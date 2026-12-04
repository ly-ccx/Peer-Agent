import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { auditUpdaterProgress, connectUpdateFixture, updateFixture } from './updater-progress-visual-audit.mjs';
import { checkUpdaterMinimize } from './updater-minimize-checks.mjs';

export async function checkBotShellUpdater({ page, app, emitUpdaterEvent, until, report, home, captureDirectory, visualAudit = false }) {
  const checks = report.updater = [];
  const badge = page.locator('.bot-brand .bot-version-subtitle');
  const footer = page.locator('.bot-column-footer');
  await badge.waitFor({ timeout: 5000 });
  const settingsMark = page.locator('.bot-column-footer .bot-app-menu-icon');
  assert.equal(await page.locator('.bot-app-menu-button svg').count(), 1, 'the settings entry must use an SVG icon');
  assert.equal((await settingsMark.textContent()).trim(), '', 'the settings icon must not contain a character glyph');
  assert.equal(await footer.locator('.ws-footer-version .sidebar-version-badge').count(), 1, 'footer owns one version label');
  assert.equal(await page.locator('.bot-app-menu-details .sidebar-version-badge').count(), 0);
  const geometry = await page.evaluate(() => {
    const box = element => { const rect = element.getBoundingClientRect(); return { x: rect.x, y: rect.y, height: rect.height, right: rect.right }; };
    const footerNode = document.querySelector('.bot-column-footer');
    return { footer: box(footerNode), settings: box(footerNode.querySelector('.bot-app-menu-button')),
      actions: box(document.querySelector('.bot-dock-actions')), version: box(document.querySelector('.bot-version-subtitle')) };
  });
  report.updaterInitialGeometry = geometry;
  assert.ok(geometry.footer.height <= 64, 'settings footer stays compact with the version control');
  assert.equal(await badge.locator('.pa-dropdown-trigger').count(), 0, 'update channel belongs in settings only');
  assert.ok(geometry.settings.right <= geometry.version.x && geometry.version.right <= geometry.actions.x,
    'version has its own space between settings and dock actions');
  report.updaterFooterHeight = geometry.footer.height;
  checks.push('version is visible in the footer alongside the settings entry');
  const settingsTrigger = page.locator('.bot-app-menu-button');
  assert.equal((await settingsTrigger.textContent()).trim(), '应用菜单');
  await settingsTrigger.focus(); await settingsTrigger.press('Enter');
  const menu = page.getByRole('menu', { name: '应用菜单', exact: true });
  await menu.waitFor();
  const menuItems = menu.getByRole('menuitem');
  assert.equal(await menuItems.count(), 3);
  assert.equal(await menu.locator('button svg').count(), 3);
  assert.equal(await menu.getByRole('menuitem', { name: '自动化', exact: true }).count(), 0, 'automation management opens from the work panel');
  const focused = () => page.evaluate(() => document.activeElement?.textContent?.trim());
  assert.equal(await focused(), '设置');
  await page.keyboard.press('ArrowDown'); assert.equal(await focused(), '历史对话');
  await page.keyboard.press('End'); assert.ok((await focused()).startsWith('能力'));
  await page.keyboard.press('ArrowDown'); assert.equal(await focused(), '设置');
  await page.keyboard.press('ArrowUp'); assert.ok((await focused()).startsWith('能力'));
  await page.keyboard.press('Home'); assert.equal(await focused(), '设置');
  if (captureDirectory) {
    await page.evaluate(() => { document.documentElement.dataset.theme = 'dark'; });
    await page.locator('.bot-app-menu').screenshot({ path: path.join(captureDirectory, 'bot-footer-settings-dark.png') });
    const menuBox = await menu.boundingBox();
    const footerBox = await footer.boundingBox();
    await page.screenshot({ path: path.join(captureDirectory, 'bot-footer-menu-dark.png'),
      clip: { x: footerBox.x, y: menuBox.y, width: footerBox.width, height: footerBox.y + footerBox.height - menuBox.y } });
  }
  await page.keyboard.press('Escape'); await menu.waitFor({ state: 'detached' });
  report.footerEscapeFocus = await page.evaluate(() => ({ tag: document.activeElement?.tagName,
    className: document.activeElement?.className, text: document.activeElement?.textContent?.trim().slice(0, 100) }));
  assert.equal(await settingsTrigger.evaluate(node => node === document.activeElement), true);
  await settingsTrigger.press('Enter'); await menu.waitFor();
  await page.keyboard.press('Tab'); await menu.waitFor({ state: 'detached' });
  assert.equal(await settingsTrigger.evaluate(node => node === document.activeElement), true);
  await settingsTrigger.focus(); await settingsTrigger.press('Enter'); await menu.waitFor();
  await page.keyboard.press('Shift+Tab'); await menu.waitFor({ state: 'detached' });
  assert.equal(await settingsTrigger.evaluate(node => node === document.activeElement), true);
  checks.push('settings replaces the identity placeholder; all three SVG menu items support arrows, Home/End, and Escape or Tab focus return');
  const initial = await page.evaluate(() => window.peerAgent.updaterGetStatus());
  const candidate = /^(\d+\.\d+\.\d+)-(alpha|beta|rc)\.(\d+)$/.exec(initial.currentVersion);
  assert.equal(await badge.locator('.sidebar-version-text').textContent(), `v${candidate?.[1] ?? initial.currentVersion}`);
  if (candidate) assert.equal(await badge.locator('.sidebar-version-stage').textContent(), `${candidate[2].toUpperCase()} ${candidate[3]}`);
  assert.equal(await badge.locator('button').count(), 0, 'the version subtitle is not the update control');
  assert.equal(await badge.locator('select').count(), 0);
  checks.push('current version is the footer subtitle; update channel is absent from the list column');

  for (const [preference, option] of [
    ['beta', 'Beta（尝鲜版）'], ['stable', '正式（稳定版）'], ['auto', '自动（跟随当前版本）'],
  ]) {
    await page.locator('.bot-app-menu-button').click(); await page.getByRole('menuitem', { name: '设置', exact: true }).click();
    await page.getByRole('button', { name: '更新与关于', exact: true }).click();
    const settingsChannel = page.getByRole('button', { name: '更新通道', exact: true });
    await settingsChannel.waitFor({ state: 'visible' });
    assert.equal(await settingsChannel.locator('svg').count(), 1);
    await settingsChannel.focus(); await settingsChannel.press('Enter');
    await page.getByRole('listbox', { name: '更新通道', exact: true }).waitFor();
    await settingsChannel.press('Escape');
    assert.equal(await settingsChannel.evaluate(node => node === document.activeElement), true);
    await settingsChannel.click();
    await page.getByRole('option', { name: option, exact: true }).click();
    await until(() => page.evaluate(() => window.peerAgent.updaterGetStatus()), state => state.preference === preference);
    assert.equal(JSON.parse(readFileSync(path.join(home, 'settings.json'), 'utf8')).updateChannel, preference);
    await page.locator('.settings-nav').getByRole('button', { name: '设置', exact: true }).click();
    assert.equal(await badge.locator('.pa-dropdown-trigger').count(), 0);
  }
  checks.push('Updates & about retains its SVG channel selector, keyboard focus and all three persisted preferences through production IPC');

  await emitUpdaterEvent({ type: 'update-available', version: '0.1.0-rc.99' });
  const upgrade = page.locator('.ws-footer-version .bot-upgrade');
  await upgrade.waitFor();
  const upgradeBox = await upgrade.boundingBox();
  const versionBox = await badge.boundingBox();
  assert.ok(versionBox.x + versionBox.width <= upgradeBox.x + 1, 'upgrade control follows the version');
  await upgrade.click();
  const dialog = page.getByRole('dialog', { name: '发现新版本', exact: true });
  await dialog.waitFor();
  await page.keyboard.press('Escape');
  await dialog.waitFor({ state: 'detached' });
  checks.push('footer upgrade icon opens the existing update modal and Escape closes it');

  report.updaterPhaseScope = 'Synthetic updater events verify renderer states only; no release download or install is performed';
  const fit = async (locale, theme, phase) => {
    const layouts = await page.evaluate(({ locale, phase }) => {
      const box = (rect) => rect ? {
        left: rect.left, right: rect.right, top: rect.top, bottom: rect.bottom, width: rect.width, height: rect.height,
      } : null;
      const measure = () => {
        const column = document.querySelector('.bot-column').getBoundingClientRect();
        const footer = document.querySelector('.bot-column-footer');
        const versionGroup = footer.querySelector('.ws-footer-version');
        const upgradeEl = versionGroup.querySelector('.bot-upgrade');
        const upgrade = upgradeEl?.getBoundingClientRect();
        const value = upgradeEl?.querySelector('.bot-upgrade-value');
        const valueBox = value?.getBoundingClientRect();
        const footerBox = footer.getBoundingClientRect();
        return {
          column: { left: column.left, right: column.right },
          footerLeft: footerBox.left, footerRight: footerBox.right,
          settings: box(footer.querySelector('.bot-app-menu-button').getBoundingClientRect()),
          actions: box(footer.querySelector('.bot-dock-actions').getBoundingClientRect()),
          version: box(document.querySelector('.bot-version-subtitle').getBoundingClientRect()),
          upgrade: box(upgrade),
          plus: box(document.querySelector('.bot-new').getBoundingClientRect()),
          value: value?.textContent ?? '',
          valueCenter: valueBox ? valueBox.left + valueBox.width / 2 : null,
          upgradeCenter: upgrade ? upgrade.left + upgrade.width / 2 : null,
          viewport: innerHeight,
          subtitleScrollWidth: document.querySelector('.bot-version-subtitle').scrollWidth,
          subtitleClientWidth: document.querySelector('.bot-version-subtitle').clientWidth,
          transferring: Boolean(document.querySelector('.bot-version-subtitle.is-downloading')),
          scrollWidth: footer.scrollWidth,
          clientWidth: footer.clientWidth,
        };
      };
      const normal = measure();
      const version = document.querySelector('.bot-version-subtitle .sidebar-version-text');
      if (!version) return [normal];
      const original = version.textContent;
      const upgrade = document.querySelector('.ws-footer-version .bot-upgrade.is-install');
      const installLabel = upgrade?.textContent;
      try {
        // Also measure a long candidate label independently of the current package.
        // Restore the text before capture and do not alter updater status or actions.
        version.textContent = 'v0.1.0-rc.999';
        const layouts = [normal, { ...measure(), longVersionLabel: true }];
        if (phase === 'install' && upgrade && Math.round(normal.column.right - normal.column.left) === 240) {
          upgrade.textContent = locale === 'zh-CN' ? '重启更新' : 'Restart';
          layouts.push({ ...measure(), longVersionLabel: true, restartLabel: upgrade.textContent });
        }
        return layouts;
      } finally {
        version.textContent = original;
        if (upgrade && upgrade.textContent !== installLabel) upgrade.textContent = installLabel;
      }
    }, { locale, phase });
    for (const layout of layouts) {
      (report.updaterLayouts ??= []).push({ locale, theme, phase, ...layout });
      const boxes = [layout.settings, layout.version, layout.upgrade, layout.plus, layout.actions];
      assert.equal(layout.scrollWidth <= layout.clientWidth + 1 && boxes.every(item =>
        item && item.width > 0 && item.left >= layout.column.left - 1 && item.right <= layout.column.right + 1
        && item.top >= 0 && item.bottom <= layout.viewport), true, 'settings, version, dock actions and toolbar controls stay inside the column');
      assert.ok(Math.abs(layout.footerLeft - layout.column.left) <= 1 && Math.abs(layout.footerRight - layout.column.right) <= 1,
        'footer divider must span the column without inset gaps');
      assert.ok(layout.upgrade.height >= 24 && layout.plus.height >= 24, 'upgrade and new stay large enough to hit');
      assert.ok(layout.settings.right <= layout.version.left + 1 && layout.upgrade.right <= layout.actions.left + 1,
        'settings, version, upgrade and dock actions remain separate');
      assert.ok(Math.abs((layout.upgrade.top + layout.upgrade.height / 2) - (layout.version.top + layout.version.height / 2)) <= 2,
        'version and upgrade align in the footer');
      assert.ok(layout.version.right <= layout.upgrade.left + 1, 'version subtitle does not overlap the upgrade control');
      if (phase === 'install') {
        assert.ok(layout.subtitleClientWidth >= 28, `version retains 28px beside the ${locale} install control`);
      }
      if (layout.valueCenter != null) {
        assert.ok(Math.abs(layout.valueCenter - layout.upgradeCenter) <= 2, 'progress number stays centered in the ring');
      }
      if (layout.transferring) {
        assert.ok(layout.subtitleScrollWidth <= layout.subtitleClientWidth, 'transfer subtitle fits without clipping');
      }
    }
  };
  for (const locale of ['zh-CN', 'en-US']) {
    await page.evaluate(locale => window.peerAgent.setLocale(locale), locale);
    await page.reload(); await badge.waitFor();
    await footer.getByRole('button', { name: locale === 'zh-CN' ? '应用菜单' : 'App menu', exact: true }).waitFor();
    for (const theme of ['light', 'dark']) {
      await page.evaluate(theme => { document.documentElement.dataset.theme = theme; }, theme);
      for (const width of [240, 292, 360]) {
        await page.locator('.bot-column-resizer').focus();
        if (width === 292) await page.locator('.bot-column-resizer').dblclick();
        else await page.locator('.bot-column-resizer').press(width === 240 ? 'Home' : 'End');
        await page.waitForFunction(expected => (
          Math.round(document.querySelector('.bot-column')?.getBoundingClientRect().width) === expected
        ), width);
        await emitUpdaterEvent({ type: 'update-available', version: '0.1.0-rc.99' });
        await footer.locator('.bot-upgrade svg').waitFor(); await fit(locale, theme, 'available');
        if (captureDirectory && locale === 'zh-CN' && theme === 'dark' && width === 240) {
          await footer.screenshot({ path: path.join(captureDirectory, 'bot-footer-available-dark-narrow.png') });
        }
        await emitUpdaterEvent(connectUpdateFixture);
        await until(() => badge.textContent(), text => text?.includes('126.4 MB'));
        await fit(locale, theme, 'connecting');
        await emitUpdaterEvent(updateFixture);
        await until(() => footer.locator('.bot-upgrade-value').textContent(), text => text === '38'); await fit(locale, theme, 'progress');
        await upgrade.hover();
        const tooltip = page.getByRole('tooltip').and(page.locator('.update-progress-tooltip'));
        await tooltip.waitFor();
        const insideViewport = await tooltip.evaluate(node => {
          const box = node.getBoundingClientRect();
          return box.left >= 0 && box.top >= 0 && box.right <= innerWidth && box.bottom <= innerHeight;
        });
        assert.ok(insideViewport, 'Frost tooltip stays inside the viewport at all supported sidebar widths');
        await page.mouse.move(1, 1);
        await tooltip.waitFor({ state: 'detached' });
        if (captureDirectory && locale === 'zh-CN' && theme === 'dark' && width === 240) {
          await footer.screenshot({ path: path.join(captureDirectory, 'bot-footer-progress-dark-narrow.png') });
        }
        await emitUpdaterEvent({ type: 'update-downloaded', version: '0.1.0-rc.99' });
        await footer.locator('.bot-upgrade.is-install').waitFor(); await fit(locale, theme, 'install');
        if (captureDirectory && locale === 'zh-CN' && width === 240) {
          await footer.screenshot({ path: path.join(captureDirectory, `bot-footer-install-${theme}-narrow.png`) });
        }
      }
    }
  }
  checks.push('available icon, centered 38 progress, telemetry subtitle, tooltip and install control fit 240–360px columns in both locales and themes, including a temporarily measured long candidate label');
  await page.evaluate(() => window.peerAgent.setLocale('zh-CN'));
  await page.reload(); await badge.waitFor();
  await page.locator('.bot-column-resizer').dblclick();
  assert.equal((await page.evaluate(() => window.peerAgent.updaterGetStatus())).preference, 'auto');
  if (captureDirectory) {
    await page.screenshot({ path: path.join(captureDirectory, 'bot-updater-footer.png') });
    await page.evaluate(() => { document.documentElement.dataset.theme = 'dark'; });
    await footer.screenshot({ path: path.join(captureDirectory, 'bot-footer-idle-dark.png') });
  }
  checks.push('reload restores production update state and persisted channel without duplicate badges');
  if (visualAudit) await auditUpdaterProgress({ page, emitUpdaterEvent, until, report, directory: captureDirectory });
  await checkUpdaterMinimize({ page, app, emitUpdaterEvent, report, captureDirectory,
    injectFrameGap: process.argv.includes('--updater-frame-gap') });
}
