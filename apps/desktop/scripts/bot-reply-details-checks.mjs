import { BOT_DETAIL_SURFACE, BOT_DETAIL_CLOSE, BOT_DETAIL_TITLE } from './bot-detail-surface-selectors.mjs';
import { closeCompactWorkPanel } from './bot-work-panel-checks.mjs';
import assert from 'node:assert/strict';

const REPLY_DETAILS_BUTTON = '.bot-message-action-details, .bot-trace-inline, .bot-reply-context > button';

/** Search results can retain the previous snapshot while the new query loads. */
export async function selectBotByName(page, name) {
  const row = page.locator('.ws-pin[data-entry^="bot:"], .bot-row').filter({ has: page.getByText(name, { exact: true }) });
  if (!await row.count()) await (await openBotListSearch(page)).fill(name);
  await row.click();
  await page.waitForFunction(name => document.querySelector('.bot-composer textarea')?.getAttribute('placeholder')?.includes(name), name);
}

export async function openBotListSearch(page) {
  const input = page.locator('.bot-search');
  await page.keyboard.press('ControlOrMeta+f');
  await input.waitFor();
  return input;
}

export async function wheelBotConversation(page, deltaY) {
  const bounds = await page.locator('.bot-thread').boundingBox();
  assert.ok(bounds, 'conversation scroller must be visible');
  await page.mouse.move(bounds.x + Math.min(24, bounds.width / 2), bounds.y + bounds.height / 2);
  await page.mouse.wheel(0, deltaY);
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
}

async function settleBotLayout(page) {
  // Closing or resizing a side pane can still be remeasuring virtual rows after
  // its body becomes inert. Locate only after the actual finite layout settles.
  await page.waitForFunction(() => !document.querySelector('.bot-resource-layout')?.getAnimations({ subtree: true }).some(animation =>
    animation.playState === 'running' && Number.isFinite(animation.effect?.getComputedTiming().endTime)));
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
}

/** Reach an unmounted row through the real scroller; never disable virtualization. */
export async function scrollToBotMessage(page, message) {
  await settleBotLayout(page);
  if (!await message.count()) {
    const thread = page.locator('.bot-thread');
    // Numeric IDs belong to this ordered 10,000-message fixture, not production identity.
    // Stationary Agent rows expose the event that placed them as their source message.
    const match = /(?:#bot-msg-|data-source-message=\W*)rc-message-(\d+)/.exec(message.toString());
    const target = match ? Number(match[1]) : null;
    if (target === null) { await thread.focus(); await thread.press('Home'); }
    for (let step = 0; step < 240; step++) {
      await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
      if (await message.count()) break;
      const state = await thread.evaluate(node => ({ busy: node.getAttribute('aria-busy') === 'true', top: node.scrollTop,
        ids: [...node.querySelectorAll('[id^="bot-msg-rc-message-"], [data-source-message^="rc-message-"]')]
          .map(row => Number((row.dataset.sourceMessage ?? row.id).match(/(\d+)$/)?.[1])).filter(Number.isFinite) }));
      if (state.busy) { await page.locator('.bot-thread[aria-busy="false"]').waitFor(); continue; }
      const direction = target === null ? 1 : !state.ids.length || target < Math.min(...state.ids) ? -1 : 1;
      // Programmatic scrollTop changes are layout, not reading intent. A real
      // wheel gesture releases follow-latest before virtual rows are measured.
      const height = await thread.evaluate(node => node.clientHeight);
      await wheelBotConversation(page, direction * Math.max(80, height * 0.65));
      const moved = await thread.evaluate((node, before) => node.scrollTop !== before, state.top);
      if (!moved) {
        const older = page.locator('.bot-thread-older');
        if (direction < 0 && await older.count()) {
          // The compositor can still be applying the wheel or restoring the
          // reading anchor. Don't auto-scroll an offscreen paging control past it.
          if (await older.isEnabled() && await older.evaluate(button => {
            const rect = button.getBoundingClientRect();
            return button.contains(document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2));
          })) await older.click();
          else await thread.press('PageUp');
          continue;
        }
        break;
      }
    }
  }
  assert.ok(await message.count(), `message must mount after scrolling the real conversation: ${message}`);
  await message.scrollIntoViewIfNeeded();
}

/** Enter the actual reply drawer by keyboard, never an inline disclosure. */
export async function openReplyDetails(page, message) {
  await closeCompactWorkPanel(page);
  await scrollToBotMessage(page, message);
  const history = message.locator('.bot-recovery-history');
  if (await history.count()) {
    if (!await history.evaluate(node => node.open)) {
      await history.locator(':scope > summary').focus(); await history.locator(':scope > summary').press('Enter');
    }
    const action = history.getByRole('button', { name: '回复详情', exact: true });
    await action.focus(); await action.press('Enter');
    await page.locator(BOT_DETAIL_SURFACE).locator('.bot-reply-details').waitFor({ state: 'visible' });
    await settleBotLayout(page);
    assert.equal(await page.locator(BOT_DETAIL_SURFACE).locator('.bot-reply-details').evaluate(node => Boolean(node.closest('.bot-drawer-body'))), true);
    return;
  }
  const button = message.locator(REPLY_DETAILS_BUTTON).first();
  const bar = message.locator('.bot-message-actions');
  const details = page.locator(BOT_DETAIL_SURFACE).locator('.bot-reply-details');
  if (await button.getAttribute('aria-expanded') === 'true') {
    await details.waitFor({ state: 'visible' });
    return details;
  }
  const traceInline = await button.evaluate(node => node.classList.contains('bot-trace-inline'));
  if (traceInline) {
    await button.focus();
    await button.press('Enter');
    await details.waitFor({ state: 'visible' });
    await settleBotLayout(page);
    assert.equal(await details.evaluate(node => Boolean(node.closest('.bot-drawer-body'))), true);
    assert.equal(await message.locator('.bot-turn-process, .bot-evidence-list, .bot-context-error').count(), 0);
    assert.equal(await page.locator(BOT_DETAIL_TITLE).innerText(), '回复详情');
    return details;
  }
  assert.equal(await message.locator(':is(.bot-message-actions, .bot-reply-context) :is(details, summary)').count(), 0);
  await page.locator('.bot-composer textarea').focus();
  await page.mouse.move(1, 1);
  const completed = await bar.count() > 0;
  // A new reply can take over as latest while the previous action bar fades.
  await page.waitForFunction(node => {
    const running = node.closest('.bot-reply-context')?.dataset.running === 'true';
    const expected = running ? '1' : node.dataset.latest === 'true' ? '0.78' : '0';
    return node.isConnected && getComputedStyle(node).opacity === expected;
  }, await (completed ? bar : button).elementHandle());
  // A pushed drawer's body can disappear before its width transition finishes.
  // Let the actual finite layout animations finish before choosing a pointer position.
  await page.waitForFunction(() => {
    const shell = document.querySelector('.bot-shell');
    return shell && !shell.getAnimations({ subtree: true }).some(animation => animation.playState === 'running'
      && Number.isFinite(animation.effect?.getComputedTiming().endTime) && animation.effect?.target?.checkVisibility());
  });
  await scrollToBotMessage(page, message);
  const placement = await button.evaluate(node => {
    const action = node.getBoundingClientRect(), footer = node.parentElement.getBoundingClientRect();
    const bubbles = [...node.closest('.bot-reply, .bot-system').querySelectorAll(
      ':scope > .bot-reply-body, :scope > .bot-continuous-paragraphs > .bot-reply-body, :scope > .bot-narration:not(.bot-continuous-paragraphs) .markdown-content > *, '
      + ':scope > .bot-cards > .bot-stopped-reply > .bot-reply-body, '
      + ':scope > .bot-cards > .bot-unavailable-reply > .bot-reply-body')];
    const bubble = bubbles.findLast(element => element.getBoundingClientRect().width > 0);
    if (node.matches('.bot-message-action-details')) {
      return { left: Math.abs(footer.left - (bubble?.getBoundingClientRect().left ?? footer.left)), bubbleLeft: null, height: action.height };
    }
    const style = bubble ? getComputedStyle(bubble) : null;
    const textLeft = bubble ? bubble.getBoundingClientRect().left + parseFloat(style.paddingLeft) + parseFloat(style.borderLeftWidth) : null;
    const anchor = (node.querySelector('svg') ?? node.querySelector('span') ?? node).getBoundingClientRect();
    return { left: Math.abs(anchor.left - footer.left), bubbleLeft: textLeft === null ? null : Math.abs(anchor.left - textLeft), height: action.height };
  });
  assert.ok(placement.left <= 2 && placement.height >= 28, 'reply actions align with the reply bubble');
  if (placement.bubbleLeft !== null) assert.ok(placement.bubbleLeft <= 2, 'details starts on the current bubble text column');
  await hoverBotReply(page, message, button);
  await page.mouse.move(1, 1);
  await button.focus(); await button.press('Enter');
  await details.waitFor({ state: 'visible' });
  await settleBotLayout(page);
  assert.equal(await details.evaluate(node => Boolean(node.closest('.bot-drawer-body'))), true);
  assert.equal(await message.locator('.bot-turn-process, .bot-evidence-list, .bot-context-error').count(), 0);
  assert.equal(await page.locator(BOT_DETAIL_TITLE).innerText(), '回复详情');
  return details;
}

export async function closeReplyDetails(page) {
  await closeCompactWorkPanel(page);
  const replyId = await page.locator(BOT_DETAIL_SURFACE).locator('.bot-reply-details').getAttribute('data-reply-id');
  const mountedTrigger = await page.evaluate(({ replyId, selector }) => {
    const reply = document.getElementById(`bot-msg-${replyId}`)?.closest('.bot-reply, .bot-system');
    return Boolean(reply?.querySelector(`${selector}, .bot-recovery-history-body > button`));
  }, { replyId, selector: REPLY_DETAILS_BUTTON });
  await page.locator(BOT_DETAIL_CLOSE).click();
  await page.locator(BOT_DETAIL_SURFACE).waitFor({ state: 'hidden' });
  await settleBotLayout(page);
  // Cancelling work in the scrolled tail can unmount the original reply. The
  // existing drawer contract then returns focus to the thread with preventScroll.
  const restored = await page.evaluate(({ mounted, selector }) => {
    const focused = document.activeElement;
    const ok = Boolean(focused?.matches(`${selector}, .bot-recovery-history-body > button`)
      || !mounted && focused?.matches('.bot-thread'));
    const description = focused instanceof Element
      ? `${focused.tagName}.${focused.className}#${focused.id}`
      : String(focused);
    return { ok, description, mounted };
  }, { mounted: mountedTrigger, selector: REPLY_DETAILS_BUTTON });
  assert.equal(restored.ok, true, `close restores the current details button, or the thread when its original reply was virtualized away (mounted=${restored.mounted} active=${restored.description})`);
}

/** Reveal through real pointer movement after virtual-row and footer measurement. */
export async function hoverBotReply(page, message, button = message.locator(REPLY_DETAILS_BUTTON).first()) {
  // Move the pointer over the visible reply. Locator.hover() would first center
  // the whole element with scrollIntoView, scrolling the document at narrow widths.
  const visibleHoverPoint = () => message.evaluate(node => {
    const thread = node.closest('.bot-thread').getBoundingClientRect();
    // The floating "latest reply" control may cover the center of a short reply.
    const areas = [...node.querySelectorAll('.bot-reply-body'), node];
    for (const area of areas) {
      const rect = area.getBoundingClientRect();
      const left = Math.max(rect.left, 0), right = Math.min(rect.right, innerWidth);
      const top = Math.max(rect.top, thread.top, 0), bottom = Math.min(rect.bottom, thread.bottom, innerHeight);
      if (right <= left || bottom <= top) continue;
      const inset = Math.min(12, (right - left) / 4, (bottom - top) / 4);
      for (const [x, y] of [[(left + right) / 2, (top + bottom) / 2], [left + inset, top + inset], [right - inset, top + inset]]) {
        if (node.contains(document.elementFromPoint(x, y))) return { x, y, visible: true };
      }
    }
    return { visible: false };
  });
  // Virtual row measurements may still move a reply after its CSS animations
  // finish. Recompute real pointer coordinates until Chromium confirms :hover;
  // do not retry the scenario or force the details button visible.
  const deadline = Date.now() + 15000;
  let revealed = false;
  let pointer;
  while (!revealed && Date.now() < deadline) {
    let point = await visibleHoverPoint();
    if (!point.visible && await message.evaluate(node =>
      node.getBoundingClientRect().bottom <= node.closest('.bot-thread').getBoundingClientRect().top)) {
      // Virtual overscan keeps older replies mounted even while the thread follows the latest.
      // Scroll as a reader before locating that same reply after the composer was focused.
      await wheelBotConversation(page, -80);
      await scrollToBotMessage(page, message);
      point = await visibleHoverPoint();
    }
    pointer = point;
    assert.equal(point.visible, true, 'the reply is visible before a real pointer hovers it');
    await page.mouse.move(1, 1);
    await page.mouse.move(point.x, point.y, { steps: 2 });
    // Keep the actual pointer still while its opacity transition finishes.
    // Moving out every 50ms repeatedly restarted the 120ms transition on Linux.
    await page.waitForFunction(node => [node, node.parentElement].every(element => element.getAnimations().every(animation => animation.playState !== 'running'
      || !Number.isFinite(animation.effect?.getComputedTiming().endTime))), await button.elementHandle(), { timeout: 15000 });
    revealed = await button.evaluate(node => getComputedStyle(node.closest('.bot-message-actions') ?? node).opacity === '1'
      && node.closest('.bot-reply, .bot-system').matches(':hover'));
    if (!revealed) await page.waitForTimeout(50);
  }
  assert.equal(revealed, true, 'a real pointer over the current reply reveals its details');
  assert.equal(await button.evaluate(node => getComputedStyle(node.closest('.bot-message-actions') ?? node).opacity), '1', 'hovering the reply reveals its details');
  return pointer;
}
