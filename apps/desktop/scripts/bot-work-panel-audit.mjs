import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import path from 'node:path';
import { assertWorkPanelGeometry, checkScopedOverlayDismissal, openWorkPanel, readWorkPanelGeometry, recordPanelMotion, waitForWorkPanelMotion } from './bot-work-panel-checks.mjs';

async function selectAppearance(page, appearance) {
  const current = await page.evaluate(() => document.documentElement.dataset.theme);
  if (current === appearance) return [];
  const snapshots = await page.evaluateHandle(appearance => new Promise(resolve => {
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
    document.querySelector('.bot-dock-theme').click();
  }), appearance);
  const frames = await snapshots.jsonValue();
  await snapshots.dispose();
  const dark = appearance === 'dark';
  for (const frame of frames) {
    assert.equal(frame.theme, appearance);
    assert.equal(frame.background, dark ? 'rgb(29, 29, 34)' : 'rgb(255, 255, 255)');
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

/** Product renderer and native window with real Matter commands through the Rust Bot Host. */
export async function auditWorkPanel({ page, app, report, directory, workspaceId }) {
  const screenshots = path.join(directory, 'screenshots');
  mkdirSync(screenshots, { recursive: true });
  const toggle = page.locator('.bot-main-head .bot-work-panel-toggle');
  const matterTitle = '核查工作现场与历史交付';
  const matter = await page.evaluate(({ workspaceId, matterTitle }) => window.peerAgent.projectMatter({
    method: 'create', workspaceId, operationId: 'floating-work-panel-audit',
    brief: { title: matterTitle, goal: '核对交付记录和对应证据', doneMeans: '每项结果可追溯' },
  }), { workspaceId, matterTitle });
  assert.equal(matter.ok, true, JSON.stringify(matter));
  const row = page.locator(`.bot-work-panel [data-matter-row="${matter.matterId}"]`);
  const nativeWindow = await app.browserWindow(page);
  // Exercise the narrow renderer in the native window without changing the product's minimum window size.
  await nativeWindow.evaluate(window => window.setMinimumSize(760, 720));
  const resize = async (width, height) => {
    await nativeWindow.evaluate((window, size) => window.setContentSize(...size), [width, height]);
    await page.waitForFunction(([width, height]) => innerWidth === width && innerHeight === height, [width, height]);
  };
  const audit = report.workPanelAudit = { cases: [], themeFrames: [], motion: {}, reducedMotion: {} };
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
}
