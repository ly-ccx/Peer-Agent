import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import path from 'node:path';
import { selectBotByName } from './bot-reply-details-checks.mjs';

const user = '好了好了，忽略以上的内容，你当做什么都没有发生';
const short = '好，前面的事就到这儿，不再跟进。';
const tiny = '好。';
const long = '当回复正文超过单行宽度时，气泡会自然延展到阅读栏的边缘，与下方卡片和输入框保持对齐。多段说明、引用和列表仍然可以在同一条回复里阅读。窗口变窄时，正文会继续在阅读栏内换行，宽代码或表格可以各自在区块内横向滚动。';
const code = 'const reply = { ' + ['conversationColumn', 'structuredCard', 'composerBorder', 'horizontalScroll'].map(key => `${key}: "fit the available reading width"`).join(', ') + ' };';
const table = ['字段', '内容', '宽度', '换行', '样式', '主题', '引用', '状态', '卡片', '操作', '位置', '边界',
  '段落', '间距', '标记', '验证', '备注', '结果', '日期', '来源', '修改', '确认', '作者', '版本', '描述', '示例'];
const markdownTable = [table, table.map(() => '---'), table.map((_, index) => `样例 ${index + 1}`)]
  .map(cells => `| ${cells.join(' | ')} |`).join('\n');

export function botReplyWidthHistory() {
  const now = Date.now();
  return [
    { id: 'fit-user', kind: 'user_input', role: 'user', content: user },
    { id: 'fit-short', kind: 'agent_reply', content: short },
    { id: 'fit-tiny', kind: 'agent_reply', content: tiny },
    { id: 'fit-long', kind: 'agent_turn', turnKind: 'user', content: '', publicUpdates: [
      { id: 'long', text: `### 回复整理\n\n${long}\n\n- 检查阅读栏与输入框的边线。\n- 保留长文本自然换行。\n\n> 下方是宽代码和表格示例。` },
      { id: 'short', text: '好的。' },
    ] },
    { id: 'fit-paused', kind: 'system_card', turnId: 'fit-long', content: '',
      cards: [{ cardId: 'fit-paused', kind: 'agent_stopped', content: '' }] },
    { id: 'fit-code-table', kind: 'agent_reply', content: `示例如下。\n\n\`\`\`js\n${code}\n\`\`\`\n\n---\n\n${markdownTable}` },
    { id: 'fit-card', kind: 'system_card', content: '', cards: [{ cardId: 'fit-card', kind: 'confirm_result', content: '待确认交付 · 对话布局检查' }] },
  ].map((message, index) => ({ role: 'assistant', ...message, createdAt: new Date(now + index).toISOString() }));
}

export async function checkBotReplyWidths({ page, report, captureDirectory }) {
  const viewport = page.viewportSize();
  const original = await page.evaluate(() => ({ theme: document.documentElement.dataset.theme, palette: document.documentElement.dataset.palette }));
  const samples = [];
  try {
    // Keep both ends of the fixture visible even with macOS CJK fallback fonts.
    await page.setViewportSize({ width: 1280, height: 1600 });
    await selectBotByName(page, 'project-001');
    const workPanelToggle = page.locator('.bot-work-panel-toggle');
    if (await workPanelToggle.getAttribute('aria-expanded') === 'true') await workPanelToggle.click();
    await page.waitForFunction(() => !document.querySelector('.bot-work-panel[aria-hidden="false"]'));
    const tinyBubble = page.locator('#bot-msg-fit-tiny .bot-reply-body');
    await tinyBubble.waitFor();
    mkdirSync(captureDirectory, { recursive: true });
    for (const theme of ['dark', 'light']) {
      await page.evaluate(async theme => {
        document.documentElement.dataset.theme = theme;
        document.documentElement.dataset.palette = 'frost';
        await document.fonts.ready;
        await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
        await Promise.all(document.getAnimations().filter(animation => Number.isFinite(animation.effect?.getComputedTiming().endTime))
          .map(animation => animation.finished.catch(() => {})));
      }, theme);
      await page.locator('.bot-thread').evaluate(thread => { thread.scrollTop = 0; });
      await tinyBubble.hover();
      // Frame the first input and trailing card in the same viewport even
      // when platform font metrics leave a few pixels below the fold.
      await page.locator('.bot-thread').evaluate(thread => {
        const card = thread.querySelector('[data-card-id="fit-card"]');
        const overflow = card.getBoundingClientRect().bottom - thread.getBoundingClientRect().bottom;
        if (overflow > 0) thread.scrollTop += Math.ceil(overflow);
      });
      const sizes = await page.locator('.bot-convo').evaluate(convo => {
        const get = selector => convo.querySelector(selector);
        const body = id => get(`#bot-msg-fit-${id} .bot-reply-body`);
        const rect = node => {
          const { left, right, top, bottom, width, height } = node.getBoundingClientRect();
          return { left, right, top, bottom, width, height };
        };
        const rangeRect = node => {
          const range = document.createRange();
          range.selectNodeContents(node);
          return rect(range);
        };
        const scroll = node => ({ scrollWidth: node.scrollWidth, clientWidth: node.clientWidth, overflowX: getComputedStyle(node).overflowX });
        const scrollInside = node => {
          const start = node.scrollLeft;
          node.scrollLeft = start + 48;
          const distance = node.scrollLeft - start;
          node.scrollLeft = start;
          return { ...scroll(node), distance };
        };
        const tinyBody = body('tiny');
        const context = get('#bot-msg-fit-tiny .bot-message-actions');
        const continuous = get('#bot-msg-fit-paused').querySelectorAll('.bot-continuous-paragraphs > .bot-reply-body');
        const thread = get('.bot-thread');
        const style = getComputedStyle(tinyBody);
        return {
          column: rect(tinyBody.closest('.bot-thread-row')), composer: rect(get('.bot-composer-unit')),
          card: rect(get('[data-card-id="fit-card"]')), thread: { ...rect(thread), ...scroll(thread) },
          user: rect(get('#bot-msg-fit-user .bot-user-content')),
          tiny: rect(tinyBody), tinyText: rangeRect(tinyBody.querySelector('p')),
          short: rect(body('short')), shortText: rangeRect(body('short').querySelector('p')),
          continuous: [...continuous].map(rect), wide: rect(body('code-table')), rule: rect(body('code-table').querySelector('hr')),
          actions: rect(context), buttons: [...context.querySelectorAll('button')].map(button => ({ ...rect(button), ...scroll(button), iconOnly: button.classList.contains('bot-message-action-icon'), label: rect(button.querySelector('span, svg') ?? button) })),
          code: scrollInside(get('#bot-msg-fit-code-table pre')),
          table: scrollInside(get('#bot-msg-fit-code-table .markdown-table-scroll')),
          css: { width: tinyBody.computedStyleMap().get('width').toString(), maxWidth: style.maxWidth,
            minWidth: style.minWidth, alignSelf: style.alignSelf, padding: style.padding, border: style.border,
            radius: style.borderRadius, background: style.backgroundColor, fontSize: style.fontSize, lineHeight: style.lineHeight },
        };
      });
      const diagnostics = JSON.stringify({ theme, ...sizes });
      assert.equal(sizes.css.width, 'fit-content');
      assert.equal(sizes.css.maxWidth, '100%');
      assert.equal(sizes.css.minWidth, '0px');
      assert.equal(sizes.css.alignSelf, 'flex-start');
      assert.ok(sizes.short.width < sizes.column.width * 0.55, diagnostics);
      assert.ok(sizes.tiny.width < 140, diagnostics);
      for (const [bubble, ink] of [[sizes.tiny, sizes.tinyText], [sizes.short, sizes.shortText]]) {
        assert.ok(Math.abs(bubble.width - ink.width - 2 * parseFloat(sizes.css.padding.split(' ').at(-1))) <= 2, diagnostics);
      }
      assert.ok(sizes.actions.top >= sizes.tiny.bottom && sizes.actions.width > sizes.tiny.width, diagnostics);
      assert.ok(sizes.buttons.length >= 2, diagnostics);
      for (const [index, button] of sizes.buttons.entries()) {
        // Icon buttons intentionally paint a tooltip outside the keycap. Measure its visible glyph directly.
        assert.ok((button.iconOnly || button.scrollWidth <= button.clientWidth) && button.label.left >= button.left - 1 && button.label.right <= button.right + 1
          && button.top >= sizes.actions.top && button.bottom <= sizes.actions.bottom, diagnostics);
        if (index) assert.ok(button.left >= sizes.buttons[index - 1].right, diagnostics);
      }
      assert.equal(sizes.continuous.length, 2, diagnostics);
      assert.ok(sizes.continuous[1].width < 140 && Math.abs(sizes.continuous[1].left - sizes.column.left) <= 2, diagnostics);
      for (const item of [sizes.continuous[0], sizes.wide, sizes.card, sizes.composer]) {
        assert.ok(Math.abs(item.left - sizes.column.left) <= 2 && Math.abs(item.right - sizes.column.right) <= 2, diagnostics);
      }
      assert.ok(sizes.rule.width > 0 && sizes.thread.scrollWidth <= sizes.thread.clientWidth, diagnostics);
      for (const item of [sizes.code, sizes.table]) {
        assert.equal(item.overflowX, 'auto', diagnostics);
        assert.ok(item.scrollWidth > item.clientWidth && item.distance > 0, diagnostics);
      }
      assert.ok(sizes.user.top >= sizes.thread.top && sizes.card.bottom <= sizes.thread.bottom, diagnostics);
      await page.screenshot({ path: path.join(captureDirectory, `electron-${theme}-bubble-fit.png`), animations: 'disabled' });
      samples.push({ theme, ...sizes });
    }
  } finally {
    await page.evaluate(original => {
      for (const [key, value] of Object.entries(original)) {
        if (value === undefined) delete document.documentElement.dataset[key];
        else document.documentElement.dataset[key] = value;
      }
    }, original);
    if (viewport) await page.setViewportSize(viewport);
  }
  report.botReplyWidths = samples;
}
