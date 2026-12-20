import assert from 'node:assert/strict';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';

const MB = 1024 * 1024;
const packageSizeBytes = Math.round(126.4 * MB);
const release = { type: 'update-available', version: '0.1.0-rc.49', packageSizeBytes };
const transferredBytes = Math.round(48.2 * MB);
export const connectUpdateFixture = {
  type: 'download-progress', percent: 0, downloadStage: 'connecting',
  transferredBytes: 0, totalBytes: packageSizeBytes, packageSizeBytes, isFallbackFull: false,
};
export const updateFixture = {
  ...connectUpdateFixture, percent: 38, downloadStage: 'downloading',
  transferredBytes, bytesPerSecond: Math.round(6.4 * MB),
};

function readRing() {
  const ring = document.querySelector('.bot-upgrade .update-progress-ring');
  const button = ring.closest('button');
  const svg = ring.querySelector('svg');
  const arc = svg.querySelector('.update-progress-ring-arc');
  const subtitle = document.querySelector('.bot-version-subtitle');
  const tooltip = document.querySelector('.update-progress-tooltip');
  return {
    displayed: Number(ring.dataset.percent),
    devicePixelRatio,
    strokeLinecap: arc.getAttribute('stroke-linecap'),
    fill: svg.getAttribute('fill'),
    width: svg.getAttribute('width'),
    transform: arc.getAttribute('transform'),
    dashOffset: Number(arc.getAttribute('stroke-dashoffset')),
    arcOpacity: Number(arc.getAttribute('opacity')),
    arcPaint: getComputedStyle(arc).stroke,
    backgroundImage: getComputedStyle(button).backgroundImage,
    subtitle: { text: subtitle.textContent, scrollWidth: subtitle.scrollWidth, clientWidth: subtitle.clientWidth },
    tooltip: tooltip && { ...tooltip.getBoundingClientRect().toJSON(), text: tooltip.textContent,
      portal: tooltip.parentElement === document.body, pointerEvents: getComputedStyle(tooltip).pointerEvents },
    button: button.getBoundingClientRect().toJSON(),
    viewport: { width: innerWidth, height: innerHeight },
  };
}

export async function auditUpdaterProgress({ page, emitUpdaterEvent, until, report, directory }) {
  const shots = path.join(directory, 'screenshots');
  await mkdir(shots, { recursive: true });
  const button = page.locator('.ws-footer-version .bot-upgrade');
  const tooltip = page.getByRole('tooltip').and(page.locator('.update-progress-tooltip'));
  const ring = page.locator('.bot-upgrade .update-progress-ring');
  const version = await page.locator('.bot-version-subtitle').textContent();
  const resizer = page.locator('.bot-column-resizer');
  const theme = (value) => page.evaluate(theme => { document.documentElement.dataset.theme = theme; }, value);
  const settle = (percent) => until(() => ring.getAttribute('data-percent'), value => Number(value) === percent);
  const closeModal = async () => {
    await page.keyboard.press('Escape');
    await page.locator('.updater-modal').waitFor({ state: 'detached' });
  };
  const audit = { sourceHead: report.sourceHead, sourceDirty: report.sourceDirty, theme: {}, screenshots: [] };
  const setProgress = (fields) => emitUpdaterEvent({ ...updateFixture, ...fields });
  const viewport = { width: 1280, height: 820 };
  await page.setViewportSize(viewport);
  const device = await page.context().newCDPSession(page);
  await device.send('Emulation.setDeviceMetricsOverride', { ...viewport, mobile: false, deviceScaleFactor: 2 });
  const screenshot = async (name, options) => {
    const cssRect = options?.clip ?? { x: 0, y: 0, ...viewport };
    const capture = async (scale) => {
      const { data } = await device.send('Page.captureScreenshot', {
        format: 'png', captureBeyondViewport: true, clip: { ...cssRect, scale },
      });
      return Buffer.from(data, 'base64');
    };
    let png = await capture(1);
    if (png.readUInt32BE(16) < cssRect.width * 2) png = await capture(2);
    const width = png.readUInt32BE(16);
    const height = png.readUInt32BE(20);
    assert.ok(width >= cssRect.width * 2 && height >= cssRect.height * 2, 'capture preserves 2× device pixels');
    await writeFile(path.join(shots, name), png);
    return { name, width, height };
  };
  await page.emulateMedia({ reducedMotion: 'no-preference' });
  await resizer.dblclick();
  await theme('light');
  await emitUpdaterEvent(release);
  await button.click();
  assert.match(await page.locator('.updater-modal-from').textContent(), /来自 v.* · 约 126\.4 MB/);
  await closeModal();
  await button.evaluate(node => node.blur());
  await emitUpdaterEvent(connectUpdateFixture);
  await settle(0);
  audit.zero = await page.evaluate(readRing);
  assert.equal(audit.zero.arcOpacity, 0);

  // Start the sampling loop before the host event, and wait for exact convergence.
  await page.evaluate(() => {
    window.updaterAnimationSample = [];
    const collect = () => {
      const ring = document.querySelector('.bot-upgrade .update-progress-ring');
      const percent = Number(ring?.dataset.percent);
      window.updaterAnimationSample.push(percent);
      if (percent !== 38) requestAnimationFrame(collect);
    };
    collect();
  });
  await emitUpdaterEvent(updateFixture);
  await page.waitForFunction(() => window.updaterAnimationSample.at(-1) === 38);
  audit.animationFrames = await page.evaluate(() => window.updaterAnimationSample);
  assert.ok(audit.animationFrames.filter(value => value > 0 && value < 38).length >= 4);
  assert.equal(audit.animationFrames.at(-1), 38);
  assert.ok(audit.animationFrames.every((value, index, values) => index === 0 || value >= values[index - 1]));

  for (const [appearance, name] of [['light', '01-light-sidebar-ring-hover.png'], ['dark', '02-dark-sidebar-ring-hover.png']]) {
    await theme(appearance);
    await page.mouse.move(1, 1);
    await button.hover();
    await tooltip.waitFor();
    await tooltip.evaluate(async node => { await Promise.all(node.getAnimations().map(animation => animation.finished)); });
    const measurement = await page.evaluate(readRing);
    assert.equal(measurement.strokeLinecap, 'round');
    assert.equal(measurement.fill, 'none');
    assert.equal(measurement.width, '24');
    assert.equal(measurement.transform, 'rotate(-90 12 12)');
    assert.ok(Math.abs(measurement.dashOffset - 2 * Math.PI * 10 * 0.62) < 0.00001);
    assert.equal(measurement.backgroundImage, 'none');
    assert.equal(measurement.subtitle.text, version);
    assert.ok(measurement.subtitle.scrollWidth <= measurement.subtitle.clientWidth);
    assert.ok(measurement.tooltip.portal);
    assert.equal(measurement.tooltip.pointerEvents, 'none');
    assert.match(measurement.tooltip.text, /48\.2 \/ 126\.4 MB · 6\.4 MB\/s/);
    assert.match(measurement.tooltip.text, /剩余约 12 秒 · 点击查看详情/);
    assert.ok(measurement.tooltip.left >= 0 && measurement.tooltip.right <= measurement.viewport.width
      && measurement.tooltip.top >= 0 && measurement.tooltip.bottom <= measurement.viewport.height
      && (measurement.tooltip.top >= measurement.button.bottom || measurement.tooltip.bottom <= measurement.button.top));
    audit.theme[appearance] = measurement;
    audit.screenshots.push(await screenshot(name));
    await page.mouse.move(1, 1);
    await tooltip.waitFor({ state: 'detached' });
  }

  await theme('light');
  await button.click();
  const modal = page.locator('.updater-modal');
  await modal.waitFor();
  assert.match(await modal.locator('.updater-modal-telemetry').textContent(), /48\.2 \/ 126\.4 MB.*6\.4 MB\/s · 剩余约 12 秒/);
  assert.equal(await modal.getByRole('progressbar').getAttribute('aria-valuenow'), '38');
  await modal.evaluate(async node => { await Promise.all(node.getAnimations().map(animation => animation.finished)); });
  audit.screenshots.push(await screenshot('03-light-modal-downloading.png'));
  await closeModal();

  const { type: _type, ...snapshot } = updateFixture;
  await emitUpdaterEvent(null, { operation: 'save-status-fixture', snapshot: {
    ...snapshot, enabled: true, phase: 'downloading', availableVersion: release.version,
  } });

  await theme('dark');
  await page.locator('.bot-settings-button').click();
  await page.getByRole('button', { name: '更新与关于', exact: true }).click();
  const inline = page.locator('.updater-inline-progress');
  await inline.waitFor();
  assert.equal(await inline.locator('svg').getAttribute('width'), '16');
  assert.equal(await inline.getAttribute('aria-valuetext'), '38% · 48.2 / 126.4 MB · 6.4 MB/s');
  audit.screenshots.push(await screenshot('04-dark-settings-updates.png'));
  await page.locator('.settings-nav').getByRole('button', { name: '设置', exact: true }).click();

  await theme('light');
  await resizer.press('Home');
  await page.waitForFunction(() => Math.round(document.querySelector('.bot-column')?.getBoundingClientRect().width) === 240);
  await page.locator('.bot-settings-button').focus();
  await page.keyboard.press('Tab');
  await tooltip.waitFor();
  assert.equal(await button.evaluate(node => document.activeElement === node), true);
  assert.ok(await button.getAttribute('aria-describedby'));
  const narrow = await page.evaluate(readRing);
  const column = await page.locator('.bot-column').boundingBox();
  assert.equal(Math.round(column.width), 240);
  assert.ok(narrow.subtitle.scrollWidth <= narrow.subtitle.clientWidth);
  assert.ok(narrow.tooltip.left >= 0 && narrow.tooltip.right <= narrow.viewport.width);
  assert.ok(narrow.tooltip.top >= 0 && narrow.tooltip.bottom <= narrow.viewport.height
    && (narrow.tooltip.top >= narrow.button.bottom || narrow.tooltip.bottom <= narrow.button.top));
  audit.narrow = { ...narrow, columnWidth: column.width, keyboardFocus: true };
  await tooltip.evaluate(async node => { await Promise.all(node.getAnimations().map(animation => animation.finished)); });
  audit.screenshots.push(await screenshot('05-ring-closeup-240px.png', { clip: {
    x: 0, y: Math.max(0, Math.floor(Math.min(narrow.tooltip.top, narrow.button.top)) - 12),
    width: Math.ceil(Math.max(column.width, narrow.tooltip.right) + 12),
    height: Math.ceil(Math.max(narrow.tooltip.bottom, narrow.button.bottom) - Math.min(narrow.tooltip.top, narrow.button.top) + 24),
  } }));
  await page.keyboard.press('Escape');
  await tooltip.waitFor({ state: 'detached' });

  await setProgress({ percent: 4, totalBytes: 240 * MB, transferredBytes: 10 * MB, isFallbackFull: true });
  const fallback = await page.evaluate(readRing);
  assert.equal(fallback.displayed, 4, 'larger fallback package resets the displayed percentage in one commit');
  await button.click();
  await page.getByText('差分包不可用，已切换为完整安装包下载', { exact: true }).waitFor();
  await closeModal();

  await page.emulateMedia({ reducedMotion: 'reduce' });
  await page.evaluate(() => {
    const anchor = document.querySelector('.bot-upgrade');
    window.updaterReducedFrames = [];
    const observer = new MutationObserver(() => window.updaterReducedFrames.push(
      Number(anchor.querySelector('.update-progress-ring').dataset.percent),
    ));
    observer.observe(anchor, { attributes: true, attributeFilter: ['data-percent'], subtree: true });
  });
  await setProgress({ percent: 67, totalBytes: 240 * MB, transferredBytes: 160 * MB, isFallbackFull: true });
  await settle(67);
  const jumps = await page.evaluate(() => window.updaterReducedFrames);
  assert.deepEqual(jumps, [67]);
  await setProgress({ percent: 100, transferredBytes: packageSizeBytes, downloadStage: 'verifying', bytesPerSecond: undefined });
  const verification = await page.evaluate(readRing);
  assert.equal(verification.displayed, 100);
  assert.equal(verification.dashOffset, 0);
  assert.equal(verification.subtitle.text, version);
  assert.equal(await button.getAttribute('aria-label'), '正在校验安装包…');
  assert.equal(await ring.locator('.update-progress-ring-arc').evaluate(node => getComputedStyle(node).animationName), 'none');
  await emitUpdaterEvent(connectUpdateFixture);
  await setProgress({ totalBytes: undefined, percent: 0, bytesPerSecond: undefined });
  await until(() => button.getAttribute('aria-label'), text => text === '已下载 48.2 MB');
  assert.equal(await page.locator('.bot-upgrade-value').count(), 0, 'unknown total must not imply zero percent');
  audit.unknownTotal = await page.evaluate(readRing);
  audit.reducedMotion = { directJump: jumps, verificationPulseDisabled: true };
  audit.fallback = fallback;
  audit.verification = verification;

  await page.reload();
  await settle(38);
  assert.equal((await page.evaluate(readRing)).subtitle.text, version);
  await button.hover();
  await tooltip.waitFor();
  assert.match(await tooltip.textContent(), /48\.2 \/ 126\.4 MB · 6\.4 MB\/s/);
  await page.mouse.move(1, 1);
  audit.reloadRestoredTelemetry = true;
  await emitUpdaterEvent(null, { operation: 'save-status-fixture', snapshot: null });
  await emitUpdaterEvent({ type: 'update-downloaded', version: release.version });
  await page.locator('.bot-upgrade.is-install').waitFor();

  const styles = await Promise.all([
    '../renderer/src/project-agent/styles/bot-list.css', '../renderer/src/styles/updater.css',
  ].map(file => readFile(new URL(file, import.meta.url), 'utf8')));
  audit.removedConicGradient = styles.every(css => !css.includes('conic-gradient'));
  assert.equal(audit.removedConicGradient, true);
  await writeFile(path.join(directory, 'visual-audit.json'), JSON.stringify(audit, null, 2) + '\n');
  await device.send('Emulation.clearDeviceMetricsOverride');
  await device.detach();
  await page.emulateMedia({ reducedMotion: 'no-preference' });
  await resizer.dblclick();
}
