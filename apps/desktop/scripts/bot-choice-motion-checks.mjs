import assert from 'node:assert/strict';
import path from 'node:path';
import { wheelBotConversation } from './bot-reply-details-checks.mjs';

/** Frame evidence comes from the actual button, receipt, DOM identity and scroll position. */
export async function checkBotChoiceMotion({ page, ask, canonical, until, report, captureDirectory }) {
  const viewport = page.viewportSize();
  const theme = await page.evaluate(() => document.documentElement.dataset.theme);
  const cases = [];
  try {
    for (const [width, appearance, reduced] of [[1280, 'dark', false], [760, 'light', false], [760, 'light', true]]) {
      await page.setViewportSize({ width, height: 780 });
      await page.emulateMedia({ reducedMotion: reduced ? 'reduce' : 'no-preference' });
      await page.evaluate(value => { document.documentElement.dataset.theme = value; }, appearance);
      const { card, replyId } = await ask();
      // The scroll assertion measures a person reading the card, including
      // while a new reply arrives below. Enter that mode through a real gesture.
      await wheelBotConversation(page, -48);
      await page.getByRole('button', { name: '回到最新消息', exact: true }).waitFor();
      await card.scrollIntoViewIfNeeded();
      await page.evaluate(async () => { await new Promise(resolve => setTimeout(resolve, 300)); });
      const button = card.getByRole('button', { name: '其它工具里的工作记录', exact: true });
      if (!reduced) await page.screenshot({ path: path.join(captureDirectory, `choice-send-${width}-${appearance}-before.png`), animations: 'disabled' });
      await button.evaluate(node => {
        const card = node.closest('.bot-question'), thread = node.closest('.bot-thread');
        const known = new Set([...thread.querySelectorAll('.bot-user')].map(item => item.dataset.inputId));
        window.rcChoiceFrames = null;
        node.addEventListener('click', () => {
          const frames = [], started = performance.now(); let firstInput = null, continuous = true, resolvedAt = null;
          const sample = () => {
            const elapsed = performance.now() - started;
            const resolved = !card.isConnected || card.hasAttribute('inert');
            if (resolved && resolvedAt === null) resolvedAt = elapsed;
            const input = [...thread.querySelectorAll('.bot-user')].find(item => !known.has(item.dataset.inputId)
              && item.querySelector('.bot-user-text')?.textContent === node.textContent);
            if (input && !firstInput) firstInput = input;
            if (firstInput && firstInput !== input) continuous = false;
            const bubble = input?.querySelector('.bot-user-content'), style = bubble && getComputedStyle(bubble);
            frames.push({ time: elapsed, resolved, height: card.isConnected ? card.getBoundingClientRect().height : 0,
              inputId: input?.dataset.inputId, opacity: style ? Number(style.opacity) : null,
              inputAnimation: Boolean(bubble?.getAnimations().some(animation => animation.playState === 'running')),
              cardAnimation: card.isConnected && card.getAnimations().some(animation => animation.playState === 'running'),
              cardOwnsFocus: card.contains(document.activeElement), documentFocused: document.hasFocus(),
              scrollTop: thread.scrollTop });
            // Host receipt latency is separate from the existing 650ms close
            // observation. Keep the click-to-receipt frames and a bounded wait;
            // only the rendered resolved fact starts the close window.
            if (elapsed < 12_000 && (resolvedAt === null || elapsed - resolvedAt < 650)) requestAnimationFrame(sample);
            else window.rcChoiceFrames = { frames, continuous, resolvedAt,
              timedOut: resolvedAt === null || elapsed - resolvedAt < 650 };
          };
          sample();
        }, { once: true });
      });
      await button.click();
      const result = await page.waitForFunction(() => window.rcChoiceFrames).then(handle => handle.jsonValue());
      const frames = result.frames;
      cases.push({ width, theme: appearance, reduced, continuous: result.continuous, resolvedAtMs: result.resolvedAt,
        closeWindowMs: 650, timedOut: result.timedOut, oneReceipt: false, frames });
      report.choiceSendMotion = { cases, focusRestored: false };
      assert.equal(result.timedOut, false, 'a real resolution and the complete close window must arrive within the bound');
      assert.ok(result.continuous, 'provisional input must not remount at durable receipt');
      assert.ok(frames.some(frame => frame.inputId));
      assert.equal(frames.at(-1).height, 0);
      // The card closes on enqueue. The same operation is written to the
      // canonical conversation after the host consumes that queued answer.
      const inputs = await until(() => canonical().filter(row => row.kind === 'user_input'
        && row.answerTo === `card:question:reply:${replyId}`), rows => rows.length > 0);
      assert.equal(inputs.length, 1);
      assert.equal(inputs[0].content, '其它工具里的工作记录');
      const opacity = frames.filter(frame => frame.opacity !== null).map(frame => frame.opacity);
      if (reduced) {
        assert.equal(frames.some(frame => frame.cardAnimation || frame.inputAnimation), false);
      } else {
        assert.ok(frames.some(frame => frame.cardAnimation));
        assert.ok(frames.some(frame => frame.height > 1 && frame.height < frames[0].height - 1));
        assert.ok(frames.some(frame => frame.inputAnimation));
        assert.ok(Math.min(...opacity) < 0.95 && opacity.at(-1) === 1);
        const deltas = frames.slice(1).map((frame, index) => Math.abs(frame.scrollTop - frames[index].scrollTop));
        assert.ok(Math.max(...deltas) < 80, `send must not jump by a large frame: ${Math.max(...deltas)}`);
        await page.screenshot({ path: path.join(captureDirectory, `choice-send-${width}-${appearance}-after.png`), animations: 'disabled' });
      }
      const focusReturn = await page.locator('.bot-composer textarea').evaluate(node => ({
        composer: node === document.activeElement, tag: document.activeElement?.tagName,
        className: document.activeElement?.className, documentFocused: document.hasFocus(), hidden: document.hidden,
      }));
      cases.at(-1).focusReturn = focusReturn;
      assert.equal(focusReturn.composer, true, `question focus handoff: ${JSON.stringify(focusReturn)}`);
      cases.at(-1).oneReceipt = true;
    }
    report.choiceSendMotion = { cases, focusRestored: true };
  } finally {
    await page.setViewportSize(viewport);
    await page.evaluate(value => { document.documentElement.dataset.theme = value; }, theme);
    await page.emulateMedia({ reducedMotion: 'no-preference' });
  }
}
