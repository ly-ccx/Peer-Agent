import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import path from 'node:path';
import { assertWorkPanelGeometry, checkScopedOverlayDismissal, openWorkPanel, readWorkPanelGeometry, waitForWorkPanelMotion } from './bot-work-panel-checks.mjs';

async function selectAppearance(page, appearance) {
  const current = await page.evaluate(() => document.documentElement.dataset.theme);
  if (current === appearance) return [];
  const snapshots = await page.evaluateHandle(appearance => new Promise(resolve => {
    const root = document.documentElement;
    const readPaint = () => {
      const panel = document.querySelector('.bot-work-panel');
      const scrim = document.querySelector('.bot-work-panel-scrim');
      const probe = document.createElement('span');
      probe.style.background = 'var(--ui-surface-panel)';
      panel.append(probe);
      const expected = getComputedStyle(probe).backgroundColor;
      probe.remove();
      return { theme: root.dataset.theme, background: getComputedStyle(panel).backgroundColor, expected,
        scrim: scrim && getComputedStyle(scrim).backgroundColor,
        backgroundTransitions: [panel, scrim].filter(Boolean).flatMap(node => node.getAnimations()
          .map(animation => animation.transitionProperty).filter(property => property?.startsWith('background'))) };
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
    document.querySelector('.bot-dock-theme').click();
  }), appearance);
  const frames = await snapshots.jsonValue();
  await snapshots.dispose();
  for (const frame of frames) {
    assert.equal(frame.theme, appearance);
    assert.equal(frame.background, frame.expected);
    assert.deepEqual(frame.backgroundTransitions, []);
    if (frame.scrim) assert.equal(frame.scrim, appearance === 'dark' ? 'rgba(0, 0, 0, 0.24)' : 'rgba(18, 18, 22, 0.08)');
  }
  return frames;
}

async function sampleOverlayMotion(page, open) {
  const motion = await page.locator('.bot-work-panel-toggle').evaluate((toggle, open) => new Promise(resolve => {
    toggle.click();
    requestAnimationFrame(() => {
      const read = selector => {
        const node = document.querySelector(selector), style = getComputedStyle(node);
        const running = node.getAnimations().filter(animation => animation.playState === 'running');
        return { property: style.transitionProperty, duration: style.transitionDuration, easing: style.transitionTimingFunction,
          running: running.map(animation => animation.transitionProperty) };
      };
      resolve({ open: toggle.getAttribute('aria-expanded') === 'true', panel: read('.bot-work-panel'), scrim: read('.bot-work-panel-scrim') });
    });
  }), open);
  assert.deepEqual(motion, { open,
    panel: { property: 'transform', duration: '0.18s', easing: 'cubic-bezier(0.2, 0, 0, 1)', running: ['transform'] },
    scrim: { property: 'opacity', duration: '0.16s', easing: 'ease', running: ['opacity'] } });
  await waitForWorkPanelMotion(page);
  return motion;
}

async function auditOverlayBorder(page) {
  const paint = await page.locator('.bot-work-panel').evaluate(panel => {
    const style = getComputedStyle(panel);
    const canvas = document.createElement('canvas');
    canvas.width = canvas.height = 1;
    const context = canvas.getContext('2d');
    context.fillStyle = style.borderLeftColor;
    context.fillRect(0, 0, 1, 1);
    return { token: style.getPropertyValue('--ui-border-default').trim(),
      color: style.borderLeftColor, currentColor: style.color,
      alpha: context.getImageData(0, 0, 1, 1).data[3] / 255 };
  });
  assert.ok(paint.token, '--ui-border-default must resolve to a nonempty Frost token');
  assert.notEqual(paint.color, paint.currentColor, 'the overlay border must not fall back to currentColor');
  assert.ok(paint.alpha >= 0.11 && paint.alpha <= 0.12, `expected an 11–12% hairline, measured ${paint.color}`);
  return paint;
}

/** Product renderer and native window with real Matter commands through the Rust Bot Host. */
export async function auditWorkPanel({ page, app, report, directory, workspaceId }) {
  const screenshots = path.join(directory, 'screenshots');
  mkdirSync(screenshots, { recursive: true });
  const toggle = page.locator('.bot-main-head .bot-work-panel-toggle');
  const matterTitle = '核查工作现场与历史交付';
  const matter = await page.evaluate(({ workspaceId, matterTitle }) => window.peerAgent.projectMatter({
    method: 'create', workspaceId, operationId: 'scoped-work-panel-audit',
    brief: { title: matterTitle, goal: '核对交付记录和对应证据', doneMeans: '每项结果可追溯' },
  }), { workspaceId, matterTitle });
  assert.equal(matter.ok, true, JSON.stringify(matter));
  const row = page.locator(`.bot-work-panel [data-matter-row="${matter.matterId}"]`);
  const nativeWindow = await app.browserWindow(page);
  // Exercise the narrow renderer in the native window without changing the product's minimum window size.
  await nativeWindow.evaluate(window => window.setMinimumSize(760, 720));
  const audit = report.workPanelAudit = { cases: [], themeFrames: [] };
  for (const [name, width, height, appearance, wide] of [
    ['01-light-narrow-scoped-overlay', 820, 760, 'light', false],
    ['02-dark-narrow-scoped-overlay', 820, 760, 'dark', false],
    ['03-light-wide-docked', 1440, 940, 'light', true],
    ['04-dark-wide-docked', 1440, 940, 'dark', true],
  ]) {
    await nativeWindow.evaluate((window, [width, height]) => window.setContentSize(width, height), [width, height]);
    await page.waitForFunction(([width, height]) => innerWidth === width && innerHeight === height, [width, height]);
    await openWorkPanel(page);
    await row.waitFor();
    await waitForWorkPanelMotion(page);
    const frames = await selectAppearance(page, appearance);
    if (frames.length) audit.themeFrames.push({ appearance, wide, frames });
    const bounds = await readWorkPanelGeometry(page);
    assert.equal(bounds.wide, wide);
    assertWorkPanelGeometry(bounds, appearance);
    const borderPaint = wide ? null : await auditOverlayBorder(page);
    const screenshot = `${name}.png`;
    const png = await page.screenshot({ path: path.join(screenshots, screenshot), scale: 'css' });
    assert.deepEqual([png.readUInt32BE(16), png.readUInt32BE(20)], [width, height]);
    audit.cases.push({ screenshot, width, height, appearance, ...bounds, borderPaint });
  }

  await page.setViewportSize({ width: 820, height: 760 });
  await openWorkPanel(page);
  await waitForWorkPanelMotion(page);
  for (const appearance of ['light', 'dark']) {
    const frames = await selectAppearance(page, appearance);
    assert.equal(frames.length, 2);
    audit.themeFrames.push({ appearance, wide: false, frames });
  }
  audit.dismissal = await checkScopedOverlayDismissal(page);
  audit.motion = [await sampleOverlayMotion(page, true), await sampleOverlayMotion(page, false)];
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

  await page.emulateMedia({ reducedMotion: 'reduce' });
  try {
    await openWorkPanel(page);
    const sample = await page.locator('.bot-work-layout').evaluate(body => {
      const panel = body.querySelector('.bot-work-panel'), scrim = body.querySelector('.bot-work-panel-scrim');
      return { runningAnimations: [panel, scrim].flatMap(node => node.getAnimations({ subtree: true }))
        .filter(animation => animation.playState === 'running').length,
      durations: [panel, scrim].map(node => getComputedStyle(node).transitionDuration) };
    });
    assert.deepEqual(sample, { runningAnimations: 0, durations: ['0s', '0s'] });
    assertWorkPanelGeometry(await readWorkPanelGeometry(page), 'dark');
    audit.reducedMotion = sample;
    await toggle.click();
    assert.equal(await page.locator('.bot-work-panel-scrim').isVisible(), false);
  } finally {
    await page.emulateMedia({ reducedMotion: 'no-preference' });
  }

  const stage = page.locator('.bot-work-layout');
  const stageWidth = () => stage.evaluate(node => node.getBoundingClientRect().width);
  const viewportWidth = page.viewportSize().width;
  const sidebarAndGutters = viewportWidth - await stageWidth();
  audit.breakpoint = [];
  for (const width of [719, 720]) {
    await page.setViewportSize({ width: sidebarAndGutters + width, height: 760 });
    await page.waitForFunction(wide => document.querySelector('.bot-work-layout').dataset.workPanelWide === String(wide), width === 720);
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
}
