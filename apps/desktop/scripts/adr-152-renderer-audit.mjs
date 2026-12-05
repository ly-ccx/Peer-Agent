import assert from 'node:assert/strict';
import { performance } from 'node:perf_hooks';
import { readFile, rm } from 'node:fs/promises';
import { resolve } from 'node:path';
import { electronTestWindowPath } from './electron-test-launch.mjs';
import { buildLegacyComponentFixture } from './shared-ui-convention-checks.mjs';

const idleMs = 8_000;
const categories = ['blink', 'cc', 'gpu', 'viz', 'devtools.timeline',
  'disabled-by-default-blink.debug.layout', 'disabled-by-default-devtools.timeline.invalidationTracking'];

async function sample(app, page, label, directory, run) {
  const window = await app.browserWindow(page);
  const pid = await window.evaluate(window => window.webContents.getOSProcessId());
  const cpu = () => app.evaluate(({ app }, pid) => app.getAppMetrics().find(process => process.pid === pid)?.cpu, pid);
  const client = await page.context().newCDPSession(page);
  const metrics = async () => Object.fromEntries((await client.send('Performance.getMetrics')).metrics
    .map(({ name, value }) => [name, value]));
  const tracePath = resolve(directory, `${label}-${process.pid}.trace.json`);
  let trace;
  let after;
  let afterCpu;
  let durationMs;
  await client.send('Performance.enable');
  await app.evaluate(({ contentTracing }, included_categories) => contentTracing.startRecording({ included_categories }), categories);
  const before = await metrics();
  const beforeCpu = await cpu();
  const start = performance.now();
  try {
    await run();
    durationMs = performance.now() - start;
    afterCpu = await cpu();
    after = await metrics();
  } finally {
    trace = await app.evaluate(({ contentTracing }, file) => contentTracing.stopRecording(file), tracePath);
    await client.detach();
  }
  const { traceEvents } = JSON.parse(await readFile(trace, 'utf8'));
  const completed = traceEvents.filter(event => event.ph === 'X' || event.ph === 'B');
  const renderer = completed.filter(event => event.pid === pid);
  const count = (events, names) => events.filter(event => names.test(event.name)).length;
  const mainTaskSeconds = after.TaskDuration - before.TaskDuration;
  const processSeconds = Number.isFinite(afterCpu?.cumulativeCPUUsage) && Number.isFinite(beforeCpu?.cumulativeCPUUsage)
    ? afterCpu.cumulativeCPUUsage - beforeCpu.cumulativeCPUUsage : null;
  const observed = {
    durationMs,
    processCpuPercent: processSeconds === null ? afterCpu?.percentCPUUsage ?? null : 100_000 * processSeconds / durationMs,
    processCpuSeconds: processSeconds,
    mainThreadCpuPercent: 100_000 * mainTaskSeconds / durationMs,
    layout: after.LayoutCount - before.LayoutCount,
    styleRecalc: after.RecalcStyleCount - before.RecalcStyleCount,
    fontShapingEvents: count(renderer, /ShapeText|HarfBuzz.*[Ss]hap|FontCache.*[Mm]easur/),
    paintEvents: count(renderer, /^Paint$/),
    gpuDrawEvents: count(completed, /^(?:Display::DrawAndSwap|SkiaRenderer::DrawFrame|DirectRenderer::DrawFrame)$/),
    beginMainFrameEvents: count(renderer, /^ProxyMain::BeginMainFrame$/),
  };
  if (!label.endsWith('-idle') || (observed.styleRecalc === 0 && observed.processCpuPercent < 1)) await rm(trace);
  else observed.tracePath = trace;
  return observed;
}

function assertIdle(observed) {
  assert.equal(observed.layout, 0, JSON.stringify(observed));
  assert.equal(observed.styleRecalc, 0, JSON.stringify(observed));
  assert.equal(observed.fontShapingEvents, 0, JSON.stringify(observed));
  assert.equal(observed.paintEvents, 0, JSON.stringify(observed));
  assert.equal(observed.gpuDrawEvents, 0, JSON.stringify(observed));
  assert.ok(observed.processCpuPercent !== null && observed.processCpuPercent < 1, JSON.stringify(observed));
}

async function applyTheme(page, theme) {
  await page.evaluate(value => { document.documentElement.dataset.theme = value; }, theme);
}

export async function auditAdr152Renderer({ app, page, report, directory, classicFixture, themes = ['light', 'dark'] }) {
  const samples = {};
  report.adr152Renderer = {
    samples, idleMs, gpu: 'Chromium compositor draw events, not hardware counters',
    font: 'Chromium font shaping events in the selected trace categories',
    cpu: 'Electron OS process CPU seconds / elapsed seconds, as percent of one core',
    precision: 'Report retains Electron CPU counter precision and elapsed milliseconds',
    preview: 'Production ArtifactList in an isolated fixture window',
  };
  const composer = page.locator('.bot-composer textarea');
  const thread = page.locator('.bot-thread');
  for (const theme of themes) {
    await applyTheme(page, theme);
    await composer.fill('');
    await composer.focus();
    const before = await thread.evaluate(node => ({ top: node.scrollTop, extent: node.scrollHeight }));
    const draft = '长对话输入性能实测'.repeat(5);
    const active = await sample(app, page, `history-${theme}-active`, directory, () => composer.pressSequentially(draft, { delay: 16 }));
    assert.equal(await composer.inputValue(), draft);
    const rendered = await thread.evaluate(node => ({
      top: node.scrollTop,
      extent: node.scrollHeight,
      rows: node.querySelectorAll('[data-conversation-row]').length,
      viewport: node.clientHeight,
      background: getComputedStyle(node).getPropertyValue('--paper-base').trim(),
    }));
    assert.deepEqual({ top: rendered.top, extent: rendered.extent }, before);
    assert.ok(rendered.rows <= 80 && rendered.extent > rendered.viewport);
    assert.ok(active.paintEvents > 0 && active.layout > 0, JSON.stringify(active));
    await page.screenshot({ path: resolve(directory, `long-conversation-${theme}.png`) });
    // A focused caret blinks by design. Sample idle after the user leaves the
    // composer, preserving the draft and the reading position.
    await composer.evaluate(node => node.blur());
    await page.waitForTimeout(1200);
    const idleDom = await page.evaluate(() => ({
      focus: document.activeElement?.tagName,
      animations: document.getAnimations().filter(animation => animation.playState === 'running').map(animation => ({
        id: 'animationName' in animation ? animation.animationName : animation.id,
        target: animation.effect?.target?.className?.toString(),
      })),
    }));
    const idle = await sample(app, page, `history-${theme}-idle`, directory, () => page.waitForTimeout(idleMs));
    samples[theme] = { active, idle, rendered, idleDom };
  }
  if (themes.length === 2) assert.notEqual(samples.light.rendered.background, samples.dark.rendered.background);

  const url = await buildLegacyComponentFixture({ captureDirectory: directory, classicFixture });
  const opened = app.waitForEvent('window');
  await app.evaluate(({ app, BrowserWindow }, { url, modulePath }) => {
    const { setupElectronFixtureWindows } = process.getBuiltinModule('module').createRequire(modulePath)(modulePath);
    const createWindow = setupElectronFixtureWindows(app, BrowserWindow);
    const window = createWindow({ width: 1280, height: 780, show: false,
      webPreferences: { sandbox: true, contextIsolation: true, nodeIntegration: false, backgroundThrottling: false } });
    void window.loadURL(url);
  }, { url, modulePath: electronTestWindowPath });
  const previewPage = await opened;
  try {
    const disclosure = previewPage.locator('.task-artifacts-summary');
    const anchor = previewPage.locator('.task-artifact-name').first();
    const portal = previewPage.locator('.task-artifact-preview-portal');
    await disclosure.press('Enter');
    for (const theme of themes) {
      await applyTheme(previewPage, theme);
      await anchor.hover();
      await portal.waitFor();
      await portal.evaluate(async node => {
        const transitions = node.getAnimations({ subtree: true });
        await Promise.allSettled(transitions.map(animation => animation.finished));
      });
      const style = await portal.evaluate(node => {
        const box = node.getBoundingClientRect();
        const surface = getComputedStyle(node, '::before');
        return {
          visible: box.width > 0 && box.height > 0 && box.right <= innerWidth && box.bottom <= innerHeight,
          background: surface.backgroundColor,
          backdropFilter: surface.backdropFilter,
          opacity: getComputedStyle(node).opacity,
        };
      });
      assert.ok(style.visible);
      assert.equal(style.backdropFilter, 'none');
      assert.equal(style.opacity, '1');
      await previewPage.screenshot({ path: resolve(directory, `artifact-preview-${theme}.png`) });
      await previewPage.waitForTimeout(800);
      const idle = await sample(app, previewPage, `preview-${theme}-idle`, directory, () => previewPage.waitForTimeout(idleMs));
      samples[theme].preview = { style, idle };
    }
    if (themes.length === 2) assert.notEqual(samples.light.preview.style.background, samples.dark.preview.style.background);
  } finally {
    await previewPage.close();
  }
  for (const { idle, preview } of Object.values(samples)) {
    assertIdle(idle);
    assertIdle(preview.idle);
  }
}
