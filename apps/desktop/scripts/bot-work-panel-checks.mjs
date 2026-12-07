import assert from 'node:assert/strict';
import path from 'node:path';
import { installMotionCapture } from './motion-capture.mjs';

export async function openWorkPanel(page) {
  // A closing resource pane changes the work panel's wide/compact preference.
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  await page.waitForFunction(() => !document.querySelector('.bot-resource-layout')?.getAnimations({ subtree: true }).some(a =>
    a.playState === 'running' && Number.isFinite(a.effect?.getComputedTiming().endTime)), null, { timeout: 5000 });
  const toggle = page.locator('.bot-work-panel-toggle');
  if (await toggle.getAttribute('aria-expanded') !== 'true') await toggle.click();
  await page.locator('.bot-work-panel[aria-hidden=false]').waitFor({ timeout: 5000 }).catch(async error => {
    const state = await page.locator('.bot-work-layout').evaluate(node => {
      const trigger = document.querySelector('.bot-work-panel-toggle');
      const panel = document.getElementById(trigger?.getAttribute('aria-controls') ?? '');
      return { layout: { ...node.dataset }, panel: panel?.outerHTML.slice(0, 450), trigger: trigger?.outerHTML.slice(0, 400) };
    });
    throw new Error(error.message + JSON.stringify(state));
  });
  await waitForWorkPanelMotion(page);
}

export async function closeCompactWorkPanel(page) {
  const overlay = page.locator('.bot-work-panel[data-work-panel-wide="false"][aria-hidden="false"]');
  if (await overlay.count()) await overlay.locator('.matter-icon-button').click();
}

/** Closes a panel a sidebar task open left over the thread. A dismiss stays dismissed. */
async function dismissWorkPanel(page) {
  const toggle = page.locator('.bot-main-head .bot-work-panel-toggle');
  for (let attempt = 0; attempt < 4; attempt += 1) {
    await closeCompactWorkPanel(page);
    const openPanel = page.locator('.bot-work-panel[aria-hidden="false"]');
    if (await openPanel.count() && await toggle.count() && await toggle.getAttribute('aria-expanded') === 'true') await toggle.click();
    const blocking = page.locator('.bot-work-panel-scrim[data-motion-open="true"], .bot-work-panel[aria-hidden="false"]');
    if (!await blocking.count()) return;
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  }
}

export async function openWorkHistory(page) {
  await openWorkPanel(page);
  const archive = page.locator('.bot-work-panel .bot-work-panel-archive');
  if (await archive.getAttribute('open') === null) {
    await page.locator('.bot-work-panel').getByRole('button', { name: '历史', exact: true }).click();
  }
  await archive.getByRole('searchbox', { name: '搜索历史事项', exact: true }).waitFor();
  return archive;
}

export async function taskEntry(page, session, { source = 'active' } = {}) {
  await closeCompactWorkPanel(page);
  if (source === 'history') return workPanelSessionEntry(page, session, { source });
  // The retired composer summary opened the task workspace. A decision row in the
  // work panel locates that decision instead, so the sidebar subtask is the opener.
  const selector = `.bot-sidebar-tasks button[data-session-id=${JSON.stringify(session.sessionId)}]`;
  const row = page.locator(selector);
  if (!await row.count()) {
    const more = page.locator('.bot-sidebar-task-more');
    if (await more.count() && await more.getAttribute('aria-expanded') !== 'true') await more.click();
  }
  await row.waitFor();
  return new Proxy(row, {
    get(target, prop, receiver) {
      if (prop === 'then') return undefined;
      if (prop === 'click') {
        return async (options) => {
          await target.click(options);
          // The retired summary opened the task without leaving the ledger over the thread.
          await dismissWorkPanel(page);
        };
      }
      const value = Reflect.get(target, prop, receiver);
      return typeof value === 'function' ? value.bind(target) : value;
    },
  });
}

export async function workPanelSessionEntry(page, session, { source = 'active' } = {}) {
  if (source === 'active') await openWorkPanel(page);
  const scope = source === 'history' ? await openWorkHistory(page) : page.locator('.bot-work-panel');
  const rowSelector = `button.bot-work-panel-row[data-session-id=${JSON.stringify(session.sessionId)}]`;
  const row = scope.locator(source === 'history' ? rowSelector : `[data-group] ${rowSelector}`);
  if (!await row.count()) {
    const more = scope.locator('.bot-work-panel-more:visible');
    for (const button of await more.all()) {
      if (!await row.count()) await button.click();
    }
  }
  await row.waitFor();
  return row;
}

export async function openTaskInspector(page) {
  const toggle = page.getByRole('button', { name: '任务详情', exact: true });
  if (await toggle.getAttribute('aria-expanded') !== 'true') await toggle.click();
  const inspector = page.getByRole('complementary', { name: '任务详情', exact: true });
  await inspector.waitFor();
  return inspector;
}

export async function readWorkPanelGeometry(page) {
  return page.locator('.bot-main-body').evaluate(body => {
    const main = body.closest('.bot-main'), header = main.querySelector('.bot-main-head');
    const sidebar = main.closest('.bot-shell').querySelector('.bot-column');
    const panel = body.querySelector('.bot-work-panel'), primary = body.querySelector('.bot-work-primary');
    const scrim = body.querySelector('.bot-work-panel-scrim'), foundation = panel.querySelector('.bot-work-panel-foundation');
    const rect = node => node.getBoundingClientRect().toJSON();
    const style = getComputedStyle(panel), cardStyle = getComputedStyle(main), scrimStyle = scrim && getComputedStyle(scrim);
    const overflows = [document.documentElement, main, body, primary, panel].map(node => node.scrollWidth - node.clientWidth);
    const card = rect(main);
    const panelRect = rect(panel);
    const thread = primary.querySelector('.bot-thread');
    const threadRect = thread && rect(thread);
    const visibleBubbles = threadRect ? [...thread.querySelectorAll('.bot-user-content')].map(rect)
      .filter(bubble => bubble.width > 0 && bubble.bottom > threadRect.top && bubble.top < threadRect.bottom) : [];
    const bubbleRight = visibleBubbles.length ? Math.max(...visibleBubbles.map(bubble => bubble.right)) : null;
    return { panel: panelRect, body: rect(body), primary: rect(primary), header: rect(header), sidebar: rect(sidebar),
      card, cardRadius: cardStyle.borderBottomRightRadius, cardOverflow: cardStyle.overflow, bodyOverflow: getComputedStyle(body).overflow,
      cardInnerRight: card.right - parseFloat(cardStyle.borderRightWidth),
      cardInnerBottom: card.bottom - parseFloat(cardStyle.borderBottomWidth),
      panelPosition: style.position, panelZ: style.zIndex, shadow: style.boxShadow, background: style.backgroundColor,
      radius: style.borderRadius, panelOverflow: style.overflow, borderToken: style.getPropertyValue('--ui-work-panel-border').trim(),
      borders: ['Top', 'Right', 'Bottom', 'Left'].map(side => [style[`border${side}Width`], style[`border${side}Style`], style[`border${side}Color`]]),
      panelHeader: rect(panel.querySelector('.bot-work-panel-head')),
      auxiliaryBottomGap: panelRect.bottom - parseFloat(style.borderBottomWidth) - rect(foundation).bottom,
      auxiliaryFlex: getComputedStyle(foundation).flex, visibleBubbleCount: visibleBubbles.length, bubbleRight,
      anchoredToBody: panel.offsetParent === body, scrim: scrimStyle?.display !== 'none' && scrim ? rect(scrim) : null,
      scrimMounted: Boolean(scrim), scrimPosition: scrimStyle?.position, scrimZ: scrimStyle?.zIndex, scrimColor: scrimStyle?.backgroundColor,
      scrimAnchoredToBody: scrim?.offsetParent === body, sidebarInert: Boolean(sidebar.closest('[inert]')),
      headerInert: Boolean(header.closest('[inert]')), modal: Boolean(panel.closest('[aria-modal="true"]')),
      horizontalOverflow: Math.max(...overflows), wide: body.dataset.workPanelWide === 'true' };
  });
}

export function assertWorkPanelGeometry(bounds, appearance) {
  assert.equal(bounds.wide, bounds.body.width >= 740);
  assert.equal(bounds.cardOverflow, 'hidden');
  assert.equal(bounds.bodyOverflow, 'hidden');
  assert.equal(bounds.panelOverflow, 'hidden');
  assert.ok(parseFloat(bounds.cardRadius) > 0);
  assert.equal(bounds.panel.top - bounds.body.top, 10);
  assert.equal(bounds.panel.top - bounds.header.bottom, 10);
  assert.equal(bounds.body.right - bounds.panel.right, 10);
  assert.equal(bounds.body.bottom - bounds.panel.bottom, 10);
  assert.equal(bounds.cardInnerRight - bounds.panel.right, 10);
  assert.equal(bounds.cardInnerBottom - bounds.panel.bottom, 10);
  assert.ok(bounds.panel.left >= bounds.sidebar.right);
  assert.equal(bounds.panelHeader.height, 46);
  assert.ok(bounds.auxiliaryBottomGap >= 0);
  assert.equal(bounds.horizontalOverflow, 0);
  assert.equal(bounds.background, appearance === 'dark' ? 'rgb(33, 33, 37)' : 'rgb(255, 255, 255)');
  const border = appearance === 'dark' ? 'rgba(255, 255, 255, 0.09)' : 'rgba(15, 15, 22, 0.09)';
  assert.ok(bounds.borderToken, 'the Frost border token must resolve');
  assert.deepEqual(bounds.borders, Array.from({ length: 4 }, () => ['1px', 'solid', border]));
  assert.equal(bounds.radius, '14px');
  assert.equal(bounds.panelPosition, 'absolute');
  assert.equal(bounds.panelZ, '16');
  assert.equal(bounds.anchoredToBody, true);
  assert.equal(bounds.shadow, appearance === 'dark'
    ? 'rgba(0, 0, 0, 0.48) 0px 16px 40px 0px, rgba(0, 0, 0, 0.24) 0px 2px 8px 0px'
    : 'rgba(15, 15, 22, 0.1) 0px 12px 32px 0px, rgba(15, 15, 22, 0.04) 0px 2px 6px 0px');
  assert.equal(bounds.sidebarInert || bounds.headerInert || bounds.modal, false);
  const { body, panel, primary, scrim } = bounds;
  assert.equal(panel.width, Math.min(352, body.width - 20));
  assert.equal(primary.left, body.left);
  if (bounds.wide) {
    assert.equal(primary.width, body.width - 372);
    assert.equal(panel.left - primary.right, 10);
    if (bounds.bubbleRight !== null) assert.ok(bounds.bubbleRight <= panel.left);
    assert.equal(bounds.scrimMounted, false);
  } else {
    assert.equal(primary.width, body.width);
    assert.equal(bounds.scrimAnchoredToBody, true);
    assert.equal(bounds.scrimPosition, 'absolute');
    assert.equal(bounds.scrimZ, '15');
    assert.deepEqual(scrim, body);
    assert.ok(scrim.left >= bounds.sidebar.right && scrim.top >= bounds.header.bottom);
    assert.equal(bounds.scrimColor, appearance === 'dark' ? 'rgba(0, 0, 0, 0.18)' : 'rgba(18, 18, 22, 0.06)');
  }
}

export async function waitForWorkPanelMotion(page) {
  await page.waitForFunction(() => ![...document.querySelectorAll('.bot-work-primary, .bot-work-panel, .bot-work-panel-scrim')].some(node =>
    node.getAnimations().some(animation => animation.playState === 'running')),
  null, { timeout: 5000 });
}

/** Sample real CSS transitions and compositor values from trusted input. */
export async function recordPanelMotion(page, toggle, open, { scaleFactor, wide = false, reverse = false }) {
  const panel = page.locator('.bot-work-panel');
  await waitForWorkPanelMotion(page);
  assert.equal(await toggle.getAttribute('aria-expanded'), String(!open));
  if (open) await panel.waitFor({ state: 'hidden' });
  const hit = reverse ? await toggle.boundingBox() : null;
  await toggle.evaluate(installMotionCapture, { kind: 'panel', expectedClicks: reverse ? 2 : 1, scaleFactor, holdPanelForReverse: reverse });
  let reverseStart;
  try {
    if (hit) {
      const x = hit.x + hit.width / 2, y = hit.y + hit.height / 2;
      await page.mouse.click(x, y);
      reverseStart = await toggle.evaluate(button => button.__rcMotionReverseStart);
      assert.ok(reverseStart, 'work panel opacity transition did not start');
      await page.mouse.click(x, y);
    } else {
      await (open ? toggle : panel.locator('.matter-icon-button')).click();
    }
    const capture = await toggle.evaluate(button => button.__rcMotionCapture);
    assert.equal(capture.timedOut, false, capture.timeoutPhase);
    assert.equal(capture.clicks, reverse ? 2 : 1);

    const expectTransitions = (click, entering) => {
      const transitions = capture.transitions.filter(row => row.click === click);
      const get = (target, property) => {
        const match = transitions.find(row => row.target === target && row.property === property);
        assert.ok(match, `missing ${target} ${property}, click ${click}: ${JSON.stringify(capture.transitions)}`);
        return match;
      };
      const slide = get('panel', 'transform'), fade = get('panel', 'opacity');
      const easing = entering ? 'cubic-bezier(0.22, 1, 0.36, 1)' : 'cubic-bezier(0.4, 0, 1, 1)';
      for (const [transition, duration] of [[slide, entering ? 220 : 170], [fade, entering ? 200 : 170]]) {
        assert.equal(transition.easing, easing);
        if (click === 1) assert.equal(transition.duration, duration);
        else assert.ok(transition.duration > 0 && transition.duration <= duration);
      }
      assert.equal(Number(fade.to), Number(entering));
      if (click === 1) assert.equal(Number(fade.from), Number(!entering));
      else assert.ok(Number(fade.from) > 0 && Number(fade.from) < 1
        && Math.abs(Number(fade.from) - reverseStart.opacity) < 0.001,
      `reverse fade starts at current opacity: ${JSON.stringify({ reverseStart, fade })}`);
      assert.deepEqual(slide.to, entering ? { translateX: 0, scale: 1 } : { translateX: 14, scale: 0.988 });
      if (click === 1) assert.deepEqual(slide.from, entering ? { translateX: 18, scale: 0.985 } : { translateX: 0, scale: 1 });
      else assert.ok(slide.from.translateX > 0 && slide.from.translateX < (entering ? 14 : 18)
        && slide.from.scale > (entering ? 0.988 : 0.985) && slide.from.scale < 1
        && Math.abs(slide.from.translateX - reverseStart.translateX) < 0.01
        && Math.abs(slide.from.scale - reverseStart.scale) < 0.0001, 'reverse slide starts at current transform');
      const companion = wide ? get('primary', 'margin-right') : get('scrim', 'opacity');
      if (click === 1) assert.equal(companion.duration, entering ? (wide ? 220 : 200) : 170);
      assert.equal(companion.easing, easing);
      assert.equal(companion.to, wide ? (entering ? '372px' : '0px') : String(Number(entering)));
    };
    expectTransitions(1, open);
    if (reverse) expectTransitions(2, !open);
    const frames = capture.samples.filter(row => row.click > 0);
    assert.ok(frames.some(row => row.translateX > 0 && row.translateX < 14 && row.scale < 1));
    assert.ok(frames.some(row => row.panelOpacity > 0 && row.panelOpacity < 1));
    assert.ok(frames.some(row => wide ? row.primaryMargin > 0 && row.primaryMargin < 372 : row.scrimOpacity > 0 && row.scrimOpacity < 1));
    assert.ok(frames.filter(row => !row.open).every(row => row.inert && row.pointerEvents === 'none' && row.scrimPointerEvents === 'none'));
    const settledOpen = reverse ? !open : open;
    const last = frames.at(-1);
    assert.equal(last.open, settledOpen);
    assert.equal(last.inert, !settledOpen);
    assert.equal(last.hidden, !settledOpen);
    assert.equal(last.translateX, settledOpen ? 0 : null);
    assert.equal(last.panelOpacity, Number(settledOpen));
    assert.equal(last.primaryMargin, wide && settledOpen ? 372 : 0);
    assert.equal(last.scrimOpacity, !wide && settledOpen ? 1 : 0);
    return reverse ? { ...capture, reverseStart } : capture;
  } finally {
    await toggle.evaluate(button => { delete button.__rcMotionCapture; delete button.__rcMotionReverseStart; });
  }
}

export async function checkScopedOverlayDismissal(page) {
  const toggle = page.locator('.bot-main-head .bot-work-panel-toggle');
  const close = page.locator('.bot-work-panel .matter-icon-button');
  const thread = page.locator('.bot-thread');
  const getScroll = () => thread.evaluate(node => node.scrollTop);
  const origin = page.locator('.bot-row.is-open');
  const originalRow = page.locator(`#${await origin.getAttribute('id')}`);
  const other = page.locator('.bot-row:not(.is-open)').first();
  const otherRow = page.locator(`#${await other.getAttribute('id')}`);
  const cases = {};
  await page.waitForFunction(() => document.querySelector('.bot-thread')?.scrollTop > 0);
  for (const action of ['header', 'closeButton', 'escape', 'scrim']) {
    await openWorkPanel(page);
    await waitForWorkPanelMotion(page);
    assert.equal(await toggle.getAttribute('aria-expanded'), 'true');
    const before = await getScroll();
    assert.ok(before > 0, 'focus restoration must preserve a nonzero conversation scroll offset');
    if (action === 'header') await toggle.click();
    if (action === 'closeButton') await close.click();
    if (action === 'escape') await close.press('Escape');
    if (action === 'scrim') {
      const bounds = await readWorkPanelGeometry(page);
      const x = (bounds.scrim.left + bounds.panel.left) / 2, y = (bounds.scrim.top + bounds.scrim.bottom) / 2;
      assert.equal(await page.evaluate(({ x, y }) => document.elementFromPoint(x, y).className, { x, y }), 'bot-work-panel-scrim');
      await page.mouse.click(x, y);
    }
    assert.equal(await toggle.getAttribute('aria-expanded'), 'false');
    assert.equal(await toggle.evaluate(button => document.activeElement === button), true);
    await waitForWorkPanelMotion(page);
    await page.locator('.bot-work-panel-scrim').waitFor({ state: 'detached' });
    const after = await getScroll();
    assert.equal(after, before, action);
    cases[action] = { before, after, focusRestored: true };
  }
  await openWorkPanel(page);
  await otherRow.click();
  await otherRow.and(page.locator('.is-open')).waitFor();
  assert.equal(await toggle.getAttribute('aria-expanded'), 'false');
  cases.sidebar = { from: await originalRow.getAttribute('id'), to: await otherRow.getAttribute('id'), clicks: 1 };
  await originalRow.click();
  await originalRow.and(page.locator('.is-open')).waitFor();
  return cases;
}

/** Opening, closing and responsive reflow retain the actual composer node and draft. */
export async function checkWorkPanelLayout({ page, report, captureDirectory }) {
  const viewport = page.viewportSize(), theme = await page.evaluate(() => document.documentElement.dataset.theme);
  const input = page.locator('.bot-composer textarea'), original = await input.inputValue();
  const handle = await input.elementHandle();
  const toggle = page.locator('.bot-work-panel-toggle');
  const cases = report.workPanelLayout = [];
  await input.fill('面板开合和窗口变化应保留这份草稿。');
  try {
    for (const width of [1600, 1280, 760]) {
      await page.setViewportSize({ width, height: 860 });
      for (const appearance of ['dark', 'light']) {
        await page.evaluate(value => { document.documentElement.dataset.theme = value; }, appearance);
        for (const expanded of [false, true]) {
          if ((await toggle.getAttribute('aria-expanded') === 'true') !== expanded) {
            if (expanded) await openWorkPanel(page);
            else await page.locator('.bot-work-panel .matter-icon-button').click();
          }
          await page.waitForFunction(open => document.querySelector('.bot-work-panel').getAttribute('aria-hidden') === String(!open), expanded);
          await waitForWorkPanelMotion(page);
          await page.waitForFunction(() => document.querySelector('.bot-work-panel').getAnimations({ subtree: true }).every(a =>
            a.playState !== 'running' || !Number.isFinite(a.effect?.getComputedTiming().endTime)), null, { timeout: 5000 });
          const bounds = await page.locator('.bot-work-layout').evaluate((node, expanded) => {
            const panel = document.querySelector('.bot-work-panel'), primary = node.querySelector('.bot-work-primary');
            const composer = node.querySelector('.bot-composer').getBoundingClientRect(), region = primary.getBoundingClientRect();
            const rect = panel.getBoundingClientRect();
            return { aligned: composer.left >= region.left && composer.right <= region.right + 1,
              contentFits: primary.scrollWidth <= primary.clientWidth + 1,
              panelFits: !expanded || rect.left >= 0 && rect.right <= innerWidth + 1 && rect.bottom <= innerHeight + 1
                && panel.scrollWidth <= panel.clientWidth + 1,
              inert: panel.inert, wide: node.dataset.workPanelWide === 'true' };
          }, expanded);
          const continuity = await input.evaluate((node, previous) => node === previous, handle)
            && await input.inputValue() === '面板开合和窗口变化应保留这份草稿。';
          assert.ok(bounds.aligned && bounds.contentFits && bounds.panelFits && continuity, JSON.stringify({ width, appearance, expanded, ...bounds }));
          assert.equal(bounds.inert, !expanded);
          if (expanded) {
            await waitForWorkPanelMotion(page);
            assertWorkPanelGeometry(await readWorkPanelGeometry(page), appearance);
          }
          cases.push({ width, appearance, expanded, ...bounds, continuity });
          if (expanded && (width === 1600 && appearance === 'dark' || width === 760 && appearance === 'light'))
            await page.screenshot({ animations: 'disabled', path: path.join(captureDirectory, `work-panel-${width}-${appearance}.png`) });
        }
      }
    }
    await page.locator('.bot-work-panel-head .matter-icon-button').focus(); await page.keyboard.press('Escape');
    assert.equal(await toggle.getAttribute('aria-expanded'), 'false');
    assert.equal(await toggle.evaluate(node => node === document.activeElement), true);
  } finally {
    await input.fill(original); await handle.dispose();
    await page.setViewportSize(viewport); await page.evaluate(value => { document.documentElement.dataset.theme = value; }, theme);
  }
  report.workSurfaces.push('work panel fits 1600/1280/760px in both themes; opening, closing and reflow preserve the composer node and draft');
}

/** Independent task rows navigate by session identity instead of impersonating a task group. */
export async function checkParallelPanelTasks({ page, until, report, captureDirectory, change, initial }) {
  const rows = page.locator('.bot-work-panel button.bot-work-panel-row[data-session-id]');
  const parallel = { ...initial.sessions[0], sessionId: 'rc-independent-work', title: '三处界面改动一起提交到当前分支',
    origin: { ...initial.sessions[0].origin, anchorMessageId: 'rc-message-9498' } };
  const viewport = page.viewportSize(), theme = await page.evaluate(() => document.documentElement.dataset.theme);
  const workspace = page.locator('.bot-task-workspace');
  const parent = page.locator('.bot-crumb-parent');
  const cases = [];
  try {
    change([initial.sessions[0], parallel]);
    await until(() => rows.count(), count => count === 2);
    for (const [width, appearance] of [[1280, 'dark'], [760, 'light']]) {
      await page.setViewportSize({ width, height: 860 });
      await page.evaluate(value => { document.documentElement.dataset.theme = value; }, appearance);
      await workPanelSessionEntry(page, initial.sessions[0]);
      const ids = await rows.evaluateAll(nodes => nodes.map(node => node.dataset.sessionId));
      assert.equal(new Set(ids).size, 2);
      const bounds = await rows.evaluateAll(nodes => nodes.map(node => ({ left: node.getBoundingClientRect().left,
        right: node.getBoundingClientRect().right, parent: node.parentElement.className })));
      assert.ok(Math.abs(bounds[0].left - bounds[1].left) <= 1 && bounds[0].parent === bounds[1].parent);
      assert.ok(bounds.every(row => row.left >= 0 && row.right <= width + 1));
      await page.screenshot({ animations: 'disabled', path: path.join(captureDirectory, `parallel-work-${width}-${appearance}.png`) });
      for (const session of [initial.sessions[0], parallel]) {
        await rows.filter({ has: page.getByText(session.title, { exact: true }) }).click();
        await page.locator('.bot-main-head').getByRole('heading', { name: session.title, exact: true }).waitFor();
        await workspace.waitFor();
        await parent.click();
        await workspace.waitFor({ state: 'hidden' });
        await workPanelSessionEntry(page, initial.sessions[0]);
      }
      cases.push({ width, appearance, sameLevel: true, uniqueRows: true, independentNavigation: true });
    }
    report.parallelWork = { unifiedList: true, taskWorkspace: true, cases };
  } finally {
    if (await parent.isVisible()) await parent.click();
    await page.setViewportSize(viewport); await page.evaluate(value => { document.documentElement.dataset.theme = value; }, theme);
    change(initial.sessions); await until(() => rows.count(), count => count === 1);
  }
}
