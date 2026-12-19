import { BOT_DETAIL_SURFACE, BOT_DETAIL_CLOSE } from './bot-detail-surface-selectors.mjs';
import { openWorkPanel, waitForWorkPanelMotion } from './bot-work-panel-checks.mjs';
import assert from 'node:assert/strict';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

/** Exercise the real composer without sending or mutating a model policy. */
export async function checkBotComposerLayout({ page, until, report, captureDirectory }) {
  if (await page.locator(BOT_DETAIL_SURFACE).count()) {
    await page.locator(BOT_DETAIL_CLOSE).click();
    await until(() => page.locator(BOT_DETAIL_SURFACE).count(), count => count === 0);
  }
  const composer = page.locator('.bot-composer');
  const input = composer.locator('textarea');
  const originalText = await input.inputValue();
  const viewport = page.viewportSize() ?? await page.evaluate(() => ({ width: innerWidth, height: innerHeight }));
  const theme = await page.evaluate(() => document.documentElement.dataset.theme);
  const workPanel = page.locator('.bot-work-panel-toggle');
  const panelWasOpen = await workPanel.getAttribute('aria-expanded') === 'true';
  const uncoverComposer = async () => {
    if (await workPanel.getAttribute('aria-expanded') === 'true') await workPanel.click();
    await waitForWorkPanelMotion(page);
  };
  await composer.locator('.unified-runtime-trigger').waitFor();
  const cases = [];
  const measure = () => composer.evaluate(node => {
    const box = el => { const { left, right, top, bottom, width, height } = el.getBoundingClientRect(); return { left, right, top, bottom, width, height }; };
    const rect = box(node), style = getComputedStyle(node), textarea = node.querySelector('textarea');
    const bar = node.querySelector('.bot-composer-bar');
    const leading = box(node.querySelector('.bot-composer-leading'));
    const actions = box(node.querySelector('.bot-composer-actions'));
    const attach = box(node.querySelector('.bot-attach-button'));
    const model = box(node.querySelector('.bot-model-toolbar'));
    const send = box(node.querySelector('button[type="submit"]'));
    const controls = [attach, model, send];
    const input = box(textarea);
    const wrapped = leading.bottom <= actions.top;
    const centered = (a, b) => Math.abs((a.top + a.bottom - b.top - b.bottom) / 2) < 1;
    return { width: rect.width, height: rect.height, inputHeight: input.height, inputWidth: input.width,
      fits: node.scrollWidth <= node.clientWidth && controls.every(b => b.left >= rect.left && b.right <= rect.right && b.top >= rect.top && b.bottom <= rect.bottom),
      grouped: (wrapped || leading.right <= actions.left) && model.right <= send.left,
      centered: centered(attach, leading) && centered(model, send) && (wrapped || centered(attach, send)),
      wrapped, wrapHeight: wrapped ? leading.height + parseFloat(getComputedStyle(bar).rowGap) : 0,
      radius: parseFloat(style.borderRadius), surface: style.backgroundColor,
      distinctSurface: style.backgroundColor !== getComputedStyle(node.closest('.bot-convo')).backgroundColor,
      scrolls: getComputedStyle(textarea).overflowY === 'auto' && textarea.scrollHeight > textarea.clientHeight,
      textInset: input.left - rect.left,
      bottomInset: rect.bottom - send.bottom,
      toolbarHeight: box(bar).height,
      controlSizes: [...bar.querySelectorAll('button')].map(el => ({
        className: el.className, height: box(el).height, padding: getComputedStyle(el).padding,
        sizing: getComputedStyle(el).boxSizing,
      })),
      sendFilled: getComputedStyle(node.querySelector('button[type="submit"]')).backgroundColor !== 'rgba(0, 0, 0, 0)',
    };
  });
  for (const width of [1280, 760]) {
    await page.setViewportSize({ width, height: 860 });
    await uncoverComposer();
    for (const appearance of ['dark', 'light']) {
      await page.evaluate(value => { document.documentElement.dataset.theme = value; }, appearance);
      await input.fill('');
      await until(measure, layout => layout.fits && layout.grouped && layout.centered);
      const layout = await measure();
      if (width === 1280) assert.equal(layout.wrapped, false, `the wide toolbar uses one row: ${JSON.stringify(layout)}`);
      assert.ok(layout.height <= 112 + layout.wrapHeight && layout.inputHeight <= 40, `empty composer stays compact: ${JSON.stringify(layout)}`);
      assert.ok(layout.distinctSurface && layout.sendFilled && layout.radius <= 18);
      assert.ok(layout.textInset >= 14 && layout.textInset <= 18 && layout.bottomInset >= 10 && layout.bottomInset <= 12);
      cases.push({ width, appearance, ...layout });
      if (width === 1280 || appearance === 'dark') await composer.screenshot({ animations: 'disabled', path: path.join(captureDirectory, `composer-empty-${width}-${appearance}.png`) });
      await input.fill('把这段说明整理得更清楚一些。');
      assert.equal(await composer.locator('button[type="submit"]').isEnabled(), true);
      const before = (await measure()).height;
      await input.fill(Array.from({ length: 14 }, (_, index) => `第 ${index + 1} 项：检查输入框的间距、模型菜单和附件，保持内容完整可读。`).join('\n'));
      await until(measure, layout => layout.inputHeight === 200 && layout.scrolls);
      assert.ok((await measure()).fits && (await measure()).height > before);
      if (width === 760 && appearance === 'light') await composer.screenshot({ animations: 'disabled', path: path.join(captureDirectory, 'composer-multiline-760-light.png') });
    }
  }
  // Leave enough width on the wide side with the floating work panel open and
  // with the fallback font on CI. The same draft must wrap before the next input.
  await page.setViewportSize({ width: 1600, height: 860 });
  await openWorkPanel(page);
  await input.fill('已有草稿在打开侧栏和改变窗口宽度时也应该自动换行并调整高度。'.repeat(4));
  const wideDraft = await measure();
  await page.setViewportSize({ width: 760, height: 860 });
  const narrowDraft = await until(measure, layout => layout.inputWidth < wideDraft.inputWidth && layout.inputHeight > wideDraft.inputHeight);
  await input.fill('');
  assert.equal(await composer.locator('button[type="submit"]').isDisabled(), true);
  await page.setViewportSize({ width: 1280, height: 860 });
  await uncoverComposer();
  await page.evaluate(() => { document.documentElement.dataset.theme = 'dark'; });
  await composer.locator('input[type="file"]').setInputFiles(fileURLToPath(new URL('../public/logo-dark.png', import.meta.url)));
  await until(() => composer.locator('.bot-attachment.image img').count(), count => count === 1);
  await until(() => composer.locator('button[type="submit"]').isEnabled(), Boolean);
  await input.fill('请看一下这个附件。');
  assert.ok((await measure()).fits);
  await composer.screenshot({ animations: 'disabled', path: path.join(captureDirectory, 'composer-attachment-1280-dark.png') });
  await composer.locator('.bot-attachment-remove').click();
  await input.fill('');
  await composer.locator('.bot-attach-button').focus();
  const model = composer.locator('.unified-runtime-trigger');
  // The branch pill sits between access and the engine trigger once git overview is ready.
  const tabStops = ['.bot-access-picker > button'];
  if (await composer.locator('button.bot-branch-trigger').count()) tabStops.push('button.bot-branch-trigger');
  tabStops.push('.unified-runtime-trigger');
  for (const selector of tabStops) {
    const control = composer.locator(selector);
    assert.equal(await control.isVisible(), true, selector);
    await page.keyboard.press('Tab');
    assert.equal(await control.evaluate(node => node === document.activeElement), true, selector);
  }
  await page.keyboard.press('Enter');
  const modelPanel = page.locator('.model-selection-panel');
  await modelPanel.waitFor();
  await page.keyboard.press('Escape');
  await modelPanel.waitFor({ state: 'hidden' });
  assert.equal(await model.evaluate(node => node === document.activeElement), true);
  await input.fill(originalText);
  await page.setViewportSize(viewport);
  if (panelWasOpen) await openWorkPanel(page);
  await page.evaluate(value => { document.documentElement.dataset.theme = value; }, theme);
  report.composerLayout = { cases, multilineScroll: true, widthReflow: true, attachmentFits: true, keyboard: true,
    draftReflow: { wide: [wideDraft.inputWidth, wideDraft.inputHeight], narrow: [narrowDraft.inputWidth, narrowDraft.inputHeight] },
    scope: 'Production composer, real draft and attachment admission in an isolated source Electron; no model message or permission change' };
}
