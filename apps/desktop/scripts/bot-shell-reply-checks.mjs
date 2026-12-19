import { BOT_DETAIL_SURFACE } from './bot-detail-surface-selectors.mjs';
import { BOT_DETAIL_TITLE } from './bot-detail-surface-selectors.mjs';
import { openReplyDetails, closeReplyDetails, scrollToBotMessage, hoverBotReply, wheelBotConversation } from './bot-reply-details-checks.mjs';
import assert from 'node:assert/strict';
import path from 'node:path';

async function assertQuoteInsideColumn(quote) {
  const fit = await quote.evaluate(node => {
    const column = node.closest('.bot-thread-row')?.getBoundingClientRect();
    const box = node.getBoundingClientRect();
    const excerpt = node.querySelector('.bot-reply-bar-excerpt');
    const excerptBox = excerpt?.getBoundingClientRect();
    const style = excerpt ? getComputedStyle(excerpt) : null;
    return {
      inside: Boolean(column) && box.left >= column.left - 1 && box.right <= column.right + 1,
      excerptInside: Boolean(excerptBox) && excerptBox.left >= box.left - 1 && excerptBox.right <= box.right + 1,
      ellipsis: style?.whiteSpace === 'nowrap' && style.textOverflow === 'ellipsis' && (style.overflowX === 'hidden' || style.overflowX === 'clip'),
    };
  });
  assert.deepEqual(fit, { inside: true, excerptInside: true, ellipsis: true });
}

async function selectReplyBody(page, reply) {
  await wheelBotConversation(page, -1);
  await scrollToBotMessage(page, reply);
  const body = reply.locator('.bot-reply-text');
  // End composer focus through the real UI before creating a body selection.
  await body.locator('p').first().click();
  return body.evaluate(node => {
    const range = document.createRange(); range.selectNodeContents(node);
    const selection = window.getSelection(); selection.removeAllRanges(); selection.addRange(range);
    node.dispatchEvent(new MouseEvent('mouseup', { bubbles: true }));
    return selection.toString().trim();
  });
}

/** Production reply rendering and callbacks; no model, tool or Evidence claims. */
export async function checkBotShellReply({ app, page, until, report, captureDirectory, workspaceId, openLiveBot }) {
  const checks = report.replyInteraction = [];
  const reply = page.locator('#bot-msg-rc-message-9999');
  await scrollToBotMessage(page, reply);
  const quote = reply.locator('.bot-reply-source');
  // The 10k archive and the writable Bot have independent renderer caches.
  // Load the real source in this Bot before checking the loaded quote.
  if (await quote.locator('.bot-reply-bar-label').textContent() === '引用') {
    const anchor = page.locator('#bot-msg-rc-message-9500.is-anchored');
    const retry = page.locator('.bot-thread-feedback').getByRole('button', { name: '重新读取', exact: true });
    await quote.click();
    for (let batch = 0; batch < 2; batch++) {
      await until(async () => await anchor.isVisible() || await retry.isVisible(), Boolean);
      if (await anchor.isVisible()) break;
      await retry.click();
    }
    await anchor.waitFor();
    await page.getByRole('button', { name: '回到最新消息', exact: true }).click();
    await scrollToBotMessage(page, reply);
  }
  assert.equal(await quote.evaluate(node => Boolean(node.closest('.bot-reply-body'))), true,
    'reply reference must belong to the reply bubble, rather than a detached short-text card');
  assert.ok((await quote.textContent()).includes('请帮我梳理项目现状'));
  assert.equal(await quote.locator('svg').count(), 2);
  assert.equal(await quote.locator('.bot-reply-bar-icon').count(), 1);
  assert.equal(await quote.locator('.bot-reply-bar-arrow').count(), 1);
  assert.equal(await quote.locator('.bot-reply-bar-label').textContent(), '你');
  await assertQuoteInsideColumn(quote);
  const accessible = await quote.getAttribute('aria-label');
  assert.ok(accessible.startsWith('查看原消息: 你'));
  assert.match(accessible, /\d{1,2}:\d{2}/);
  assert.ok((await quote.getAttribute('title')).endsWith('原文结束标记'));
  assert.equal(await reply.getByRole('button', { name: /通知方式/ }).count(), 0);
  assert.equal(await reply.locator('.bot-reply-delivery').count(), 0);
  await openReplyDetails(page, reply);
  assert.equal(await page.locator('.bot-reply-details .bot-reply-delivery').textContent(), '通知方式：即时提醒');
  await closeReplyDetails(page);
  checks.push('loaded quote renders a 30px single-line pill naming its author, preserves source time and full text in its accessible name and tooltip, and exposes reply + arrowUpRight SVG cues; delivery stays readonly');

  // Single-line compact quote pill sits above the body inside the bubble; the new body remains separate.
  // Secondary actions stay quiet; restore theme and disclosure after samples.
  const originalTheme = await page.evaluate(() => ({ theme: document.documentElement.dataset.theme, palette: document.documentElement.dataset.palette }));
  const context = reply.locator('.bot-message-actions');
  assert.equal(await context.getAttribute('open'), null);
  assert.equal(await reply.locator('.bot-reply-delivery').isVisible(), false);
  await openReplyDetails(page, reply);
  report.replyStyles = [];
  for (const theme of ['dark', 'light']) {
    await page.evaluate(theme => { document.documentElement.dataset.theme = theme; document.documentElement.dataset.palette = 'frost'; }, theme);
    await reply.evaluate(async node => { await Promise.race([Promise.all(node.getAnimations({ subtree: true }).filter(animation => animation.effect?.getComputedTiming().iterations !== Infinity).map(animation => animation.finished.catch(() => {}))), new Promise(resolve => setTimeout(resolve, 500))]); });
    const sample = await reply.evaluate(node => {
      const read = selector => {
        const item = node.querySelector(selector) ?? document.querySelector(`.bot-reply-details ${selector}`), style = getComputedStyle(item);
        return { background: style.backgroundColor, color: style.color, border: style.borderTopWidth, borderStyle: style.borderTopStyle, edge: style.borderInlineStartWidth, shadow: style.boxShadow, height: item.getBoundingClientRect().height, width: item.getBoundingClientRect().width, font: style.fontSize, whiteSpace: style.whiteSpace, textOverflow: style.textOverflow };
      };
      return { quote: read('.bot-reply-source'), source: read('.bot-reply-bar-label'), excerpt: read('.bot-reply-bar-excerpt'), action: read('.bot-message-action-copy'), delivery: read('.bot-reply-delivery') };
    });
    report.replyStyles.push({ theme, ...sample });
    assert.equal(sample.quote.border, '0px');
    assert.notEqual(sample.quote.background, 'rgba(0, 0, 0, 0)');
    assert.equal(sample.quote.edge, '0px');
    assert.equal(sample.quote.shadow, 'none');
    assert.ok(sample.quote.height >= 28 && sample.quote.height <= 34, String(sample.quote.height));
    const geometry = await quote.evaluate(node => {
      const quote = node.getBoundingClientRect(), bubble = node.closest('.bot-reply-body').getBoundingClientRect();
      const source = node.querySelector('.bot-reply-bar-label').getBoundingClientRect();
      const excerpt = node.querySelector('.bot-reply-bar-excerpt').getBoundingClientRect();
      const arrow = node.querySelector('.bot-reply-bar-arrow').getBoundingClientRect();
      const text = node.closest('.bot-reply-body').querySelector('.bot-reply-text').getBoundingClientRect();
      const mid = box => box.top + box.height / 2;
      return { inside: quote.left >= bubble.left && quote.right <= bubble.right && quote.top >= bubble.top,
        inline: excerpt.left > source.right && arrow.left > excerpt.right
          && Math.abs(mid(source) - mid(excerpt)) < 2 && Math.abs(mid(excerpt) - mid(arrow)) < 2,
        aboveBody: quote.bottom < text.top, aligned: Math.abs(quote.left - text.left) < 1 };
    });
    assert.ok(Object.values(geometry).every(Boolean), JSON.stringify(geometry));
    assert.equal(sample.source.font, '12px'); assert.equal(sample.excerpt.font, '12px');
    assert.equal(sample.excerpt.whiteSpace, 'nowrap'); assert.equal(sample.excerpt.textOverflow, 'ellipsis');
    assert.equal(sample.action.background, 'rgba(0, 0, 0, 0)');
    assert.equal(sample.action.shadow, 'none');
    assert.ok(sample.action.height >= 27);
    assert.equal(sample.delivery.border, '0px');
    await closeReplyDetails(page);
    if (captureDirectory) await reply.locator('..').screenshot({ path: path.join(captureDirectory, `reply-${theme}.png`), animations: 'disabled' });
    await openReplyDetails(page, reply);
  }
  await page.evaluate(original => {
    for (const key of ['theme', 'palette']) if (original[key] === undefined) delete document.documentElement.dataset[key]; else document.documentElement.dataset[key] = original[key];
  }, originalTheme);
  assert.notEqual(report.replyStyles[0].excerpt.color, report.replyStyles[1].excerpt.color);
  checks.push('dark/light references render one inline 30px source pill with ellipsized excerpt inside the reply bubble, aligned with its text, with no border, shadow or leading vertical edge');

  await closeReplyDetails(page);
  await checkShortReplyQuote({ page, report, captureDirectory });

  const process = reply.getByRole('button', { name: '回复详情', exact: true });
  await quote.focus();
  assert.equal(await quote.evaluate(node => node === document.activeElement), true);
  await quote.press('Enter');
  await page.locator('#bot-msg-rc-message-9500.is-anchored').waitFor();
  await page.getByRole('button', { name: '回到最新消息', exact: true }).click();
  // Return to Latest pins the tail. Wheel upward as a reader before locating
  // the older reply, which can stay mounted in the virtual list's overscan.
  await wheelBotConversation(page, -180);
  await page.locator('.bot-thread-latest').waitFor({ state: 'visible' });
  await scrollToBotMessage(page, reply);
  await quote.focus();
  await quote.press('Tab');
  const taskReferences = reply.locator('.bot-reply-task-references button[data-session-id]');
  for (let index = 0; index < await taskReferences.count(); index++) {
    assert.equal(await taskReferences.nth(index).evaluate(node => node === document.activeElement), true,
      'task references follow the original-message quote in keyboard order');
    await page.keyboard.press('Tab');
  }
  assert.equal(await reply.locator('.bot-message-action-copy').first().evaluate(node => node === document.activeElement), true);
  // Source navigation can virtualize this reply out and remount its closed
  // disclosure. Reopen through the UI before testing the nested action.
  assert.equal(await context.locator('details, summary').count(), 0);
  await process.focus();
  report.replyFocus = await process.evaluate(node => ({ active: node === document.activeElement, visible: node.matches(':focus-visible'), outline: getComputedStyle(node).outlineStyle, width: getComputedStyle(node).outlineWidth, actualActive: document.activeElement?.outerHTML, documentFocused: document.hasFocus() }));
  assert.equal(report.replyFocus.active, true);
  assert.equal(report.replyFocus.outline, 'solid');
  assert.equal(report.replyFocus.width, '2px');
  await page.getByRole('button', { name: '机器人设置', exact: true }).hover();
  await process.evaluate(async node => { await Promise.all(node.getAnimations().map(animation => animation.finished.catch(() => {}))); });
  const normal = await process.evaluate(node => getComputedStyle(node).color);
  await until(() => process.evaluate(node => {
    const box = node.getBoundingClientRect();
    return node.contains(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2));
  }), Boolean);
  await process.hover();
  await until(() => process.evaluate(node => getComputedStyle(node).color), color => color !== normal);
  await process.press('Enter');
  await page.locator(BOT_DETAIL_SURFACE).locator('.bot-reply-details').waitFor();
  assert.equal(await page.locator('.bot-reply-details .bot-turn-process').count(), 0, 'ordinary fixture has no fabricated execution record');
  assert.equal(await page.locator(BOT_DETAIL_TITLE).innerText(), '回复详情');
  await closeReplyDetails(page);
  checks.push('process action has hover and visible keyboard focus; Enter opens the existing process drawer');

  await openReplyDetails(page, reply);
  const memoryPolicy = await page.evaluate(id => window.peerAgent.projectMemoryPolicy({ workspaceId: id }), workspaceId);
  report.replyMemoryPolicy = memoryPolicy;
  assert.equal(memoryPolicy.policy?.useMemory, true, 'the seeded memory must remain available to this reply');
  await page.locator('.bot-reply-details .bot-memory-chip button').click();
  const memory = page.locator('.bot-reply-details .bot-memory-chip li');
  await memory.waitFor();
  const beforeRefresh = await memory.elementHandle();
  // Invalidate the policy through the host notification. Access and contents still come from real IPC.
  await app.evaluate(({ BrowserWindow }, { url, workspaceId }) => {
    BrowserWindow.getAllWindows().find(win => win.webContents.getURL() === url).webContents
      .send('project-agent:changed', { workspaceIds: [workspaceId], memoryPolicyChanged: true });
  }, { url: page.url(), workspaceId });
  await beforeRefresh.waitForElementState('hidden');
  await beforeRefresh.dispose();
  await memory.waitFor();
  assert.ok((await memory.textContent()).includes('Synthetic memory 123'));
  assert.equal(await page.locator('.bot-reply-details .bot-memory-chip button').getAttribute('aria-expanded'), 'true');
  await page.locator('.bot-reply-details .bot-memory-chip button').click();
  assert.equal(await page.locator('.bot-reply-details .bot-memory-chip li').count(), 0);
  await closeReplyDetails(page);
  checks.push('memory disclosure retrieves the canonical memory and collapses without a nested status pill');

  // The explicit reply action quotes this reply without selecting text or losing a draft.
  const directComposer = page.locator('.bot-composer textarea');
  await directComposer.fill('直接引用时保留草稿');
  await hoverBotReply(page, reply);
  await reply.getByRole('button', { name: '引用回复', exact: true }).click();
  const directQuote = page.locator('.bot-quote-chip');
  await directQuote.waitFor();
  assert.equal(await directComposer.inputValue(), '直接引用时保留草稿');
  assert.equal(await directComposer.evaluate(node => node === document.activeElement), true);
  assert.equal(await directQuote.locator('.bot-reply-bar-label').textContent(), 'project-000');
  assert.ok((await directQuote.locator('.bot-reply-bar-excerpt').textContent()).trim().length > 0);
  await directQuote.getByRole('button', { name: '取消引用', exact: true }).click();
  await directComposer.fill('');
  checks.push('direct reply quote keeps the current draft, identifies the bot and focuses the composer');

  // Select an actual rendered range then exercise the product mouse-up handler.
  const selected = await selectReplyBody(page, reply);
  await page.locator('.bot-selection-quote').click();
  const composerQuote = page.locator('.bot-quote-chip');
  assert.equal(selected.includes('原文结束标记'), false, 'selecting the new reply must not capture its quoted source');
  const selectedPreview = selected.replace(/\s+/g, ' ').trim();
  assert.equal(await composerQuote.locator('.bot-reply-bar-excerpt').textContent(), selectedPreview);
  assert.ok((await composerQuote.getAttribute('title')).endsWith(selected));
  assert.equal(await composerQuote.locator('.bot-reply-bar-label').textContent(), 'project-000');
  assert.equal(await composerQuote.evaluate(node => getComputedStyle(node).borderInlineStartWidth), '0px');
  const composer = page.locator('.bot-composer textarea');
  await composer.fill('保留我的草稿');
  const originalViewport = page.viewportSize() ?? await page.evaluate(() => ({ width: innerWidth, height: innerHeight }));
  await page.setViewportSize({ width: 760, height: 780 });
  await scrollToBotMessage(page, reply);
  assert.equal(await page.locator('.bot-convo').evaluate(node => node.scrollWidth <= node.clientWidth), true);
  const quoteLayout = await composerQuote.evaluate(node => ({ width: node.clientWidth, overflow: node.scrollWidth, height: node.getBoundingClientRect().height }));
  assert.ok(quoteLayout.overflow <= quoteLayout.width); assert.ok(quoteLayout.height >= 32 && quoteLayout.height <= 38, String(quoteLayout.height));
  if (captureDirectory) await page.screenshot({ animations: 'disabled', path: path.join(captureDirectory, 'reply-narrow-quote.png') });
  const cancel = composerQuote.getByRole('button', { name: '取消引用', exact: true });
  await cancel.focus(); await page.keyboard.press('Tab'); await page.keyboard.press('Shift+Tab');
  assert.equal(await cancel.evaluate(node => node === document.activeElement && getComputedStyle(node).outlineStyle === 'solid'), true);
  await cancel.press('Enter'); await composerQuote.waitFor({ state: 'detached' });
  assert.equal(await composer.inputValue(), '保留我的草稿');
  await composer.fill('');
  // Seeded history is read-only. Quote a real v10 reply on the registered logical chat.
  const live = await openLiveBot();
  await page.locator('.bot-thread[aria-busy="false"]').waitFor();
  const submit = async text => {
    await composer.fill(text);
    await until(() => page.evaluate(async ({ workspaceId, text }) => {
      const draft = await window.peerAgent.projectAgentReadInputDraft({ workspaceId, surface: 'desktop' });
      return draft?.ok && draft.snapshot.draft.text === text && draft.snapshot.pending.length === 0;
    }, { workspaceId: live.workspaceId, text }), Boolean);
    await composer.press('Enter');
  };
  await submit('RC_QUOTE_SOURCE');
  const liveReply = page.locator('article[data-kind="agent_reply"]').filter({
    has: page.getByText('RC scripted reply: RC_QUOTE_SOURCE', { exact: true }),
  });
  await liveReply.waitFor();
  const sourceId = await liveReply.getAttribute('id');
  assert.ok(sourceId);
  const liveSelection = await selectReplyBody(page, liveReply);
  await page.locator('.bot-selection-quote').click();
  const explicitText = '针对这段原文补充说明';
  await submit(explicitText);
  await composerQuote.waitFor({ state: 'detached' });
  const explicit = page.locator('.bot-user').filter({ has: page.getByText(explicitText, { exact: true }) });
  const explicitQuote = explicit.locator('.bot-user-quote');
  await explicitQuote.waitFor();
  assert.equal(await explicitQuote.locator('.bot-reply-bar-label').textContent(), 'Wave Five');
  assert.equal(await explicitQuote.locator('.bot-reply-bar-excerpt').textContent(), liveSelection);
  assert.ok((await explicitQuote.getAttribute('title')).endsWith(liveSelection));
  assert.notEqual(await explicitQuote.evaluate(node => getComputedStyle(node).backgroundColor), 'rgba(0, 0, 0, 0)');
  assert.equal(await explicitQuote.evaluate(node => getComputedStyle(node).borderInlineStartWidth), '0px');
  assert.equal(await page.locator('.bot-convo').evaluate(node => node.scrollWidth <= node.clientWidth), true);
  await assertQuoteInsideColumn(explicitQuote);
  if (captureDirectory) await page.screenshot({ animations: 'disabled', path: path.join(captureDirectory, 'reply-narrow-sent.png') });
  // Measure the older action bar only after the new quoted reply has reached the timeline.
  await page.locator('article[data-kind="agent_reply"] .bot-reply-text')
    .getByText(`RC scripted reply: ${explicitText}`, { exact: true }).waitFor();
  await page.setViewportSize({ width: 1280, height: 780 });
  await explicit.scrollIntoViewIfNeeded();
  await openReplyDetails(page, liveReply);
  await assertQuoteInsideColumn(explicitQuote);
  await closeReplyDetails(page);
  for (const theme of ['dark', 'light']) {
    await page.evaluate(theme => { document.documentElement.dataset.theme = theme; document.documentElement.dataset.palette = 'frost'; }, theme);
    await explicit.scrollIntoViewIfNeeded();
    await explicit.evaluate(async node => { await Promise.race([Promise.all(node.getAnimations({ subtree: true }).filter(animation => animation.effect?.getComputedTiming().iterations !== Infinity).map(animation => animation.finished.catch(() => {}))), new Promise(resolve => setTimeout(resolve, 500))]); });
    assert.equal(await explicit.evaluate(node => node.scrollWidth <= node.clientWidth), true);
    await assertQuoteInsideColumn(explicitQuote);
    if (captureDirectory) await page.screenshot({ path: path.join(captureDirectory, `quote-sent-1280-${theme}.png`), animations: 'disabled' });
  }
  await page.evaluate(original => {
    for (const key of ['theme', 'palette']) if (original[key] === undefined) delete document.documentElement.dataset[key]; else document.documentElement.dataset[key] = original[key];
  }, originalTheme);
  await explicitQuote.press('Enter');
  await page.locator(`[id="${sourceId}"].is-anchored`).waitFor();
  await page.getByRole('button', { name: '回到最新消息', exact: true }).click();
  if (originalViewport) await page.setViewportSize(originalViewport);
  checks.push('selected quote shows its actual source, fits a 760px viewport and cancels by keyboard without losing the draft');
  checks.push('explicit quote leaves the composer on send, names the real bot source inside the user bubble and navigates to that source by keyboard');
}

async function checkShortReplyQuote({ page, report, captureDirectory }) {
  const viewport = page.viewportSize() ?? await page.evaluate(() => ({ width: innerWidth, height: innerHeight }));
  const theme = await page.evaluate(() => document.documentElement.dataset.theme);
  const reply = page.locator('#bot-msg-rc-message-9996');
  const quote = reply.locator('.bot-reply-source');
  report.shortReplyQuote = [];
  for (const width of [1280, 760]) for (const appearance of ['dark', 'light']) {
    await page.setViewportSize({ width, height: 860 });
    await page.evaluate(value => { document.documentElement.dataset.theme = value; }, appearance);
    await scrollToBotMessage(page, reply.locator('..'));
    assert.equal(await quote.locator('.bot-reply-bar-excerpt').innerText(), '熟悉仓库');
    const shape = await quote.evaluate(node => {
      const row = node.getBoundingClientRect(), body = node.closest('.bot-reply-body')?.getBoundingClientRect();
      const source = node.querySelector('.bot-reply-bar-label').getBoundingClientRect();
      const excerpt = node.querySelector('.bot-reply-bar-excerpt').getBoundingClientRect();
      const mid = box => box.top + box.height / 2;
      return { inside: Boolean(body && row.left >= body.left && row.right <= body.right && row.top >= body.top),
        inline: excerpt.left > source.right && Math.abs(mid(source) - mid(excerpt)) < 2,
        compact: row.height >= 28 && row.height <= 34, fits: node.scrollWidth <= node.clientWidth };
    });
    assert.ok(Object.values(shape).every(Boolean), JSON.stringify(shape));
    if (captureDirectory) await page.screenshot({ path: path.join(captureDirectory, `quote-reply-${width}-${appearance}.png`), animations: 'disabled' });
    report.shortReplyQuote.push({ width, appearance, ...shape });
  }
  await page.setViewportSize(viewport);
  await page.evaluate(value => { document.documentElement.dataset.theme = value; }, theme);
  await scrollToBotMessage(page, page.locator('#bot-msg-rc-message-9999'));
}
