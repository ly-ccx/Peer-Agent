import assert from 'node:assert/strict';
import test from 'node:test';
import { openCraftFixture } from './craft-electron-fixture.mjs';

import { installBotLayout } from './bot-layout-fixture.mjs';

function composerGeometry() {
  const rect = selector => document.querySelector(selector).getBoundingClientRect();
  const controls = ['.bot-attach-button', '.bot-access-picker button', 'button.bot-branch-trigger',
    '.unified-runtime-trigger', '.bot-composer-actions button[type=submit]'];
  const overlaps = [];
  for (const [i, name] of controls.entries()) {
    const a = rect(name);
    for (const other of controls.slice(i + 1)) {
      const b = rect(other);
      if (a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top) overlaps.push([name, other]);
    }
  }
  return {
    sidebar: rect('.bot-column').width, stage: rect('.bot-main-thread').width,
    label: rect('.unified-runtime-trigger .model-selection-trigger-label').width, overlaps,
    overflow: document.documentElement.scrollWidth - innerWidth,
  };
}

test('BotListShell preserves the reading stage, composer controls and drawer focus at narrow widths', async t => {
  process.env.PEER_ELECTRON_SHOW_WINDOW = '0';
  const { app, page, open } = await openCraftFixture(t, "import './renderer/src/main.tsx';", installBotLayout,
    { width: 1040, height: 720, focusable: false, useContentSize: true });
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await page.emulateMedia({ reducedMotion: 'reduce' });
  const resize = async width => {
    await app.evaluate(({ BrowserWindow }, w) => BrowserWindow.getAllWindows()[0].setContentSize(w, 720), width);
    await page.waitForFunction(w => innerWidth === w, width);
  };
  const check = async () => {
    const geometry = await page.evaluate(composerGeometry);
    assert.deepEqual(geometry.overlaps, []);
    assert.ok(geometry.label >= 38);
    assert.equal(geometry.overflow, 0);
    return geometry;
  };
  for (const [width, sidebar] of [[1040, 240], [960, 240], [1040, 360], [960, 360]]) {
    await resize(width);
    await open(String(sidebar), 'dark');
    await page.getByText('peer-dev', { exact: true }).first().evaluate(b => b.click());
    await page.locator('.unified-runtime-trigger .model-selection-trigger-label').waitFor();
    await page.locator('button.bot-branch-trigger').waitFor();
    await page.locator('.bot-access-picker button').waitFor();
    const before = await check();
    assert.equal(before.sidebar, sidebar);
    const identity = page.locator('.bot-main-identity').first();
    const panel = page.locator('[data-drawer-cover="true"] .bot-drawer-panel');
    for (const dismissal of ['Escape', 'outside']) {
      await identity.click();
      await panel.waitFor();
      await page.waitForFunction(() => document.activeElement.closest('.bot-drawer-panel'));
      assert.equal(await page.locator('[role="dialog"], [aria-modal="true"]').count(), 0);
      assert.equal((await check()).stage, before.stage);
      assert.ok(await panel.evaluate(node => node.getBoundingClientRect().bottom
        <= document.querySelector('.bot-composer').getBoundingClientRect().top));
      if (dismissal === 'Escape') await page.keyboard.press('Escape');
      else await page.mouse.click(sidebar === 240 ? 100 : sidebar + 50, 200);
      await panel.waitFor({ state: 'detached' });
      await page.waitForFunction(() => document.activeElement.matches('.bot-main-identity'));
    }
  }
  const chrome = await page.evaluate(() => innerWidth - document.querySelector('.bot-main-thread').getBoundingClientRect().width);
  for (const stage of [360, 380, 400, 420, 440]) {
    await resize(Math.round(stage + chrome));
    assert.equal((await check()).stage, stage);
  }
  await resize(1280);
  await page.locator('.bot-main-identity').first().evaluate(b => b.click());
  await page.locator('.bot-drawer-dock.is-open').waitFor();
  assert.ok((await check()).stage >= 460);
  assert.deepEqual(errors, []);
});

test('entity links reclaim the work panel after reply details and navigation', async t => {
  process.env.PEER_ELECTRON_SHOW_WINDOW = '0';
  process.env.PEER_ELECTRON_TEST_WINDOW = 'hidden';
  const { app, page, open, capture } = await openCraftFixture(t, "import './renderer/src/main.tsx';", installBotLayout,
    { width: 1280, height: 840, focusable: false, useContentSize: true });
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await page.emulateMedia({ reducedMotion: 'reduce' });
  const click = selector => page.locator(selector).first().click();
  const link = id => click('.markdown-entity-link[data-entity-id="' + id + '"]');
  const back = '.matter-ledger-bar nav button';
  const history = '.bot-util-nav button:nth-child(2)';
  const forward = '.bot-util-nav button:nth-child(3)';
  const controls = '.resource-workspace-controls button';
  const heading = '.resource-detail-heading';
  const verify = async id => {
    await page.locator('.matter-ledger-bar nav').filter({ hasText: '#' + id }).waitFor();
    await page.waitForFunction(() => !document.querySelector('.bot-work-panel').getAnimations().length);
    const metrics = await page.evaluate(() => {
      const chat = document.querySelector('.bot-work-primary');
      const work = document.querySelector('.bot-work-panel');
      const rect = el => {
        const { x, y, width, height } = el.getBoundingClientRect();
        return { x, y, width, height };
      };
      // Composite translucent message and header fills before measuring text.
      const ctx = document.createElement('canvas').getContext('2d', { willReadFrequently: true });
      const paint = color => {
        ctx.fillStyle = color;
        ctx.fillRect(0, 0, 1, 1);
        const linear = Array.from(ctx.getImageData(0, 0, 1, 1).data, n => n / 255)
          .map(c => c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4);
        return linear[0] * .2126 + linear[1] * .7152 + linear[2] * .0722;
      };
      const contrast = node => {
        const layers = [];
        for (let el = node; el; el = el.parentElement) layers.unshift(getComputedStyle(el).backgroundColor);
        let bg = paint('white');
        for (const layer of layers) bg = paint(layer);
        const fg = paint(getComputedStyle(node).color);
        return (Math.max(fg, bg) + .05) / (Math.min(fg, bg) + .05);
      };
      return {
        theme: document.documentElement.dataset.theme, width: innerWidth,
        chatRect: rect(chat), workPanelRect: rect(work),
        details: document.querySelectorAll('.resource-detail-heading, .bot-reply-details-slot').length,
        scrims: document.querySelectorAll('.bot-work-panel-scrim').length,
        overflow: Math.max(...[document.documentElement, chat, work, work.querySelector('.matter-detail-layer')]
          .map(el => el.scrollWidth - el.clientWidth)),
        contrast: Math.min(...[...document.querySelectorAll('.markdown-entity-link,.matter-ledger-bar nav button,.matter-ledger-bar nav span:last-child')].map(contrast)),
      };
    });
    console.log(JSON.stringify(metrics));
    assert.equal(metrics.details, 0);
    assert.equal(metrics.scrims, 0);
    assert.ok(metrics.chatRect.width > 0 && metrics.workPanelRect.width > 0);
    assert.ok(metrics.chatRect.x + metrics.chatRect.width <= metrics.workPanelRect.x);
    assert.equal(metrics.overflow, 0);
    assert.ok(metrics.contrast >= 4.5);
  };
  for (const theme of ['dark', 'light']) {
    for (const width of [1280, 960]) {
      await app.evaluate(({ BrowserWindow }, w) => BrowserWindow.getAllWindows()[0].setContentSize(w, 840), width);
      await open('reclick', theme);
      await page.getByText('peer-dev', { exact: true }).first().evaluate(b => b.click());
      await page.waitForFunction(theme => document.documentElement.dataset.theme === theme, theme);
      await link(58);
      await click(back);
      await link(58);
      await verify(58);
      await click('.matter-ledger-tools [aria-label="关闭面板"]');
      await page.locator('.bot-work-panel[aria-hidden="true"]').waitFor({ state: 'hidden' });
      await click('.bot-message-action-details');
      await page.locator('.bot-reply-details[data-reply-id="r"]').waitFor();
      await click(controls + ':first-child');
      await page.locator(controls + '[aria-pressed="true"]').waitFor();
      await click(controls + ':last-child');
      await page.locator(heading).waitFor({ state: 'detached' });
      await link(58);
      for (const id of [58, 59, 58]) {
        await click(back);
        await page.locator('.bot-work-panel[data-matter-phase="overview"][aria-hidden="false"]').waitFor();
        await link(id);
        await verify(id);
      }
      await capture('item-517-reclick-fix-' + theme + (width === 960 ? '-narrow' : '') + '.png');
      await click(history);
      await page.locator(back).waitFor({ state: 'detached' });
      await click(forward);
      await verify(58);
      await click(history);
      await link(58);
      await verify(58);
      await click(history);
      await link(59);
      await verify(59);
      await click('.matter-ledger-tools [aria-label="关闭面板"]');
      await link(58);
      await verify(58);
      await click('.bot-message-action-details');
      await page.locator('.bot-reply-details[data-reply-id="r"]').waitFor();
      await link(59);
      await verify(59);
    }
  }
  assert.equal(await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows().some(w => w.isVisible())), false);
  assert.deepEqual(errors, []);
});

test('post-decision handoff shows progress, failed chip and one linked conclusion', async t => {
  process.env.PEER_ELECTRON_SHOW_WINDOW = '0';
  process.env.PEER_ELECTRON_TEST_WINDOW = 'hidden';
  const { app, page, open, capture } = await openCraftFixture(t, "import './renderer/src/main.tsx';", installBotLayout,
    { width: 1200, height: 840, focusable: false, useContentSize: true });
  page.on('pageerror', error => console.error(error.message));
  for (const theme of ['dark', 'light']) {
    await page.emulateMedia({ reducedMotion: 'reduce' });
    await open('post-decision', theme);
    await page.locator('.brand-startup-loader').waitFor({ state: 'detached' });
    await page.getByText('peer-dev', { exact: true }).first().evaluate(b => b.click());
    await page.locator('#bot-msg-reply-final').waitFor();
    await page.locator('.bot-thread-row:has(#bot-msg-reply-final) .projection-rail.is-anchored').waitFor();
    assert.equal(await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows().some(w => w.isVisible() || w.isFocused())), false);
    await page.waitForFunction(() => {
      const el = document.querySelector('#bot-msg-reply-final');
      const rect = el.getBoundingClientRect();
      return el.contains(document.elementFromPoint(rect.left + 10, rect.top + 10)) && !document.getAnimations().some(a => a.effect?.getTiming().iterations !== Infinity && a.playState === 'running');
    });
    await capture('item-523-post-decision-' + theme + '.png');
    assert.ok(await page.evaluate(() => window.reads.length && !window.reads.some(p => p.includeQuietFeed)));
    assert.equal(await page.locator('.bot-thread .projection-entry[data-result]').count(), 0);
    const thread = await page.locator('.bot-thread').first().innerText();
    assert.match(thread, /已拍板[\s\S]*404[\s\S]*已汇报的事件 \(1\)[\s\S]*已检查七项交付报告/);
    assert.equal(await page.locator('.bot-inline-worker-status').first().innerText(), '核对未通过');
    const anchoredRail = page.locator('.bot-thread-row:has(#bot-msg-reply-final) .projection-rail.is-anchored');
    await anchoredRail.locator('button').click();
    assert.equal(await anchoredRail.locator('[data-result="r"]').count(), 1);
    const metrics = await page.locator('#bot-msg-reply-final').evaluate(el => {
      const rgb = color => color.match(/[\d.]+/g).map(Number);
      const lum = color => rgb(color).slice(0, 3).map(v => v / 255).map(c => c <= .04045 ? c / 12.92 : ((c + .055) / 1.055) ** 2.4)
        .reduce((s, n, i) => s + n * [.2126, .7152, .0722][i], 0);
      let bg = el;
      while (bg.parentElement && getComputedStyle(bg).backgroundColor === 'rgba(0, 0, 0, 0)') bg = bg.parentElement;
      const a = lum(getComputedStyle(el).color), b = lum(getComputedStyle(bg).backgroundColor);
      return { contrast: (Math.max(a,b)+.05)/(Math.min(a,b)+.05), background: getComputedStyle(bg).backgroundColor,
        overflow: Math.max(0, ...[el, el.querySelector('.bot-reply-body'), ...document.querySelectorAll('.projection-rail'), ...document.querySelectorAll('.projection-rail *')].filter(Boolean).map(node => node.scrollWidth - node.clientWidth)) };
    });
    console.log(theme, metrics);
    assert.equal(metrics.overflow, 0);
    assert.ok(metrics.contrast >= 4.5);
    await page.locator('#bot-msg-reply-final .markdown-entity-link[data-entity-id="58"]').evaluate(b => b.click());
    await page.locator('.matter-ledger-bar nav').filter({ hasText: '#58' }).waitFor({ timeout: 5000 });
  }
});
