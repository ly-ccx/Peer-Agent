import assert from 'node:assert/strict';
import path from 'node:path';

/** The disposable main entry replaces only the network download response, never downloads a release. */
export async function checkUpdaterMinimize({ page, app, emitUpdaterEvent, report, captureDirectory, injectFrameGap = false }) {
  const viewport = page.viewportSize() ?? await page.evaluate(() => ({ width: innerWidth, height: innerHeight }));
  const theme = await page.evaluate(() => document.documentElement.dataset.theme);
  await emitUpdaterEvent(null, { operation: 'install-download-fixture' });
  const cases = [];
  try {
    for (const [width, appearance, reduced] of [[1280, 'dark', false], [760, 'light', false], [760, 'light', true]]) {
      await page.setViewportSize({ width, height: 780 });
      await page.emulateMedia({ reducedMotion: reduced ? 'reduce' : 'no-preference' });
      await page.evaluate(value => { document.documentElement.dataset.theme = value; }, appearance);
      await emitUpdaterEvent({ type: 'update-available', version: '0.1.0-rc.99' });
      const trigger = page.locator('.ws-footer-version .bot-upgrade');
      await trigger.click();
      const dialog = page.locator('.updater-modal');
      await dialog.waitFor();
      await page.waitForTimeout(250);
      if (!reduced) await page.screenshot({ path: path.join(captureDirectory, `updater-minimize-${width}-${appearance}-before.png`) });
      const button = dialog.getByRole('button', { name: '更新', exact: true });
      await button.evaluate((node, injectFrameGap) => {
        const panel = node.closest('.updater-modal');
        window.rcUpdateFrames = null;
        node.addEventListener('click', () => {
          const frames = [], started = performance.now();
          const sampleFrame = event => {
            const box = panel.isConnected ? panel.getBoundingClientRect() : null;
            const bar = document.querySelector('.ws-footer-version .bot-upgrade.is-progress');
            const target = bar?.getBoundingClientRect();
            frames.push({ time: performance.now() - started, connected: panel.isConnected,
              event,
              panel: box && { left: box.left, top: box.top, width: box.width, height: box.height },
              target: target && { left: target.left, top: target.top, width: target.width, height: target.height },
              progress: bar?.querySelector('.update-progress-ring')?.getAttribute('data-percent'), animation: panel.isConnected && panel.getAnimations().some(animation => animation.playState === 'running'),
              animations: panel.getAnimations().map(animation => ({ name: animation.animationName,
                state: animation.playState, pending: animation.pending, currentTime: animation.currentTime,
                endTime: animation.effect?.getComputedTiming().endTime })) });
          };
          // React removes the panel in its animationend handler. A RAF observer
          // can see a near-final frame followed by a detached node and miss the
          // actual endpoint entirely. Capture before React's bubble handler;
          // this keeps the real geometry assertion, including premature exits.
          const completed = event => {
            if (event.target === panel && event.animationName === 'motion-exit-to-target') sampleFrame('animationend');
          };
          panel.addEventListener('animationend', completed, { capture: true });
          let inspected = false;
          const inspectMidpoint = event => {
            if (inspected || event.target !== panel || event.animationName !== 'motion-exit-to-target') return;
            inspected = true;
            const animation = panel.getAnimations().find(item => item.animationName === event.animationName);
            const duration = animation?.effect?.getComputedTiming().duration;
            if (!animation || typeof duration !== 'number' || duration <= 0) return;
            // Inspect real CSS geometry at a fixed animation time. Restore its
            // clock synchronously; endpoint/unmount checks still run naturally.
            // Trace capture can otherwise skip the whole middle of a 320ms exit.
            const time = animation.currentTime, startTime = animation.startTime;
            animation.pause(); animation.currentTime = duration / 2;
            sampleFrame('animation-midpoint');
            animation.currentTime = time; animation.play();
            if (startTime !== null) animation.startTime = startTime;
            // Retain the CI failure as renderer load in the narrow-window case.
            if (injectFrameGap) setTimeout(() => {
              const end = performance.now() + 360;
              while (performance.now() < end) { /* isolated renderer stall */ }
            }, 20);
          };
          panel.addEventListener('animationstart', inspectMidpoint, { capture: true });
          const sample = () => {
            sampleFrame('raf');
            // Native animationend is sampled before React commits its close.
            // Under a stalled frame, observe that following commit as well;
            // the real midpoint/endpoint assertions below remain mandatory.
            if (performance.now() - started < 850 || panel.isConnected && performance.now() - started < 2000) requestAnimationFrame(sample);
            else {
              panel.removeEventListener('animationend', completed, { capture: true });
              panel.removeEventListener('animationstart', inspectMidpoint, { capture: true });
              window.rcUpdateFrames = frames;
            }
          };
          sample();
        }, { once: true });
      }, injectFrameGap && width === 760 && !reduced);
      await button.click();
      const frames = await page.waitForFunction(() => window.rcUpdateFrames).then(handle => handle.jsonValue());
      const active = frames.filter(frame => frame.connected && frame.target);
      const original = frames[0].panel;
      cases.push({ width, appearance, reduced, frames });
      report.updaterMinimize = { cases };
      assert.equal(frames.at(-1).connected, false, 'dialog must close after its exit completes');
      if (!reduced) {
        assert.ok(active.some(frame => frame.event === 'animation-midpoint'), 'native CSS midpoint must be inspectable before unmount');
        assert.ok(active.some(frame => (frame.animations.find(item => item.name === 'motion-exit-to-target')?.currentTime ?? 0) > 30 && frame.panel.width < original.width * 0.9
          && frame.panel.width > frame.target.width + 10), 'dialog must stay mounted while shrinking toward the footer control');
        const distance = (rect, target) => ({
          x: Math.abs(rect.left + rect.width / 2 - target.left - target.width / 2),
          y: Math.abs(rect.top + rect.height / 2 - target.top - target.height / 2),
        });
        assert.ok(active.some(({ panel, target, event }) => {
          const before = distance(original, target), during = distance(panel, target);
          return event === 'animation-midpoint' && during.x < before.x - 15 && during.y < before.y - 15;
        }), 'midpoint must approach the measured progress control on both axes');
        assert.ok(active.some(frame => Math.abs(frame.panel.left - frame.target.left) < 20
          && Math.abs(frame.panel.top - frame.target.top) < 20), 'modal must arrive at the measured progress destination');
        assert.ok(active.some(frame => frame.animation));
      } else assert.equal(frames.slice(1).some(frame => frame.animation), false);
      const progress = page.locator('.ws-footer-version .bot-upgrade.is-progress');
      await page.waitForFunction(() => document.querySelector('.bot-upgrade.is-progress .update-progress-ring')?.getAttribute('data-percent') === '42');
      assert.equal(await progress.locator('.bot-upgrade-value').textContent(), '42');
      assert.ok(frames.some(frame => frame.progress === '0'), 'download starts at zero while the modal closes');
      const ring = await progress.boundingBox();
      assert.ok(ring && Math.abs(ring.width - ring.height) <= 6 && ring.width >= 24 && ring.width <= 34,
        'footer must show a circular progress control');
      assert.equal(await trigger.evaluate(node => document.activeElement === node), true);
      if (!reduced) await page.screenshot({ path: path.join(captureDirectory, `updater-minimize-${width}-${appearance}-after.png`) });
      cases.at(-1).passed = true;
    }
    // A completion may arrive before the outgoing modal finishes; keep its captured content stable.
    await emitUpdaterEvent({ type: 'update-available', version: '0.1.0-rc.99' });
    await page.emulateMedia({ reducedMotion: 'no-preference' });
    await page.locator('.ws-footer-version .bot-upgrade').click();
    const completionButton = page.locator('.updater-modal').getByRole('button', { name: '更新', exact: true });
    // Observe the transient exit before dispatch. Inspector/trace latency can
    // outlast the animation, so a post-click DOM query cannot prove retention.
    await completionButton.evaluate(node => {
      const panel = node.closest('.updater-modal');
      const changelog = panel.querySelector('.updater-modal-changelog');
      if (!changelog) throw Error('update content must exist before the exit starts');
      const initialContent = changelog.textContent;
      window.rcUpdateCompletionFrames = null;
      node.addEventListener('click', () => {
        const frames = [], started = performance.now();
        const sample = () => {
          frames.push({ time: performance.now() - started, connected: panel.isConnected,
            minimizing: panel.classList.contains('is-minimizing'),
            downloaded: Boolean(document.querySelector('.ws-footer-version .bot-upgrade.is-install')),
            contentRetained: panel.querySelector('.updater-modal-changelog')?.textContent === initialContent });
          if (performance.now() - started < 650) requestAnimationFrame(sample);
          else window.rcUpdateCompletionFrames = frames;
        };
        sample();
      }, { once: true });
    });
    // Arm host delivery before the real click. Waiting for Playwright's click
    // round trip can otherwise deliver completion after the entire exit.
    const completed = emitUpdaterEvent({ type: 'update-downloaded', version: '0.1.0-rc.99' }, { afterDownloadCall: 4 });
    const [, completionReceipt] = await Promise.all([completionButton.click(), completed]);
    assert.equal(completionReceipt.downloadCalls, 4, 'the completion fixture waits for the actual fourth download invocation');
    const completionFrames = await page.waitForFunction(() => window.rcUpdateCompletionFrames).then(handle => handle.jsonValue());
    report.updaterMinimize.completionFrames = completionFrames;
    const exitingFrames = completionFrames.filter(frame => frame.connected && frame.minimizing);
    assert.ok(exitingFrames.length > 0, 'fast completion must preserve an observable outgoing modal');
    assert.ok(exitingFrames.some(frame => frame.downloaded), 'completion actually arrives while the outgoing modal is still mounted');
    assert.ok(exitingFrames.every(frame => frame.contentRetained), 'outgoing modal retains its captured content until exit finishes');
    assert.equal(completionFrames.at(-1).connected, false, 'fast completion still closes the modal');
    await page.locator('.updater-modal').waitFor({ state: 'detached' });
    await page.locator('.ws-footer-version .bot-upgrade.is-install').waitFor();
    const finalReceipt = await emitUpdaterEvent(null, { operation: 'download-count' });
    assert.equal(finalReceipt.downloadCalls, 4, 'each update click dispatches once');
    report.updaterMinimize.fastCompletion = true;
    await emitUpdaterEvent({ type: 'error', message: 'RC synthetic download interrupted' });
    assert.equal(await page.locator('.ws-footer-version .bot-upgrade.is-progress').count(), 0);
    await page.locator('.ws-footer-version .bot-upgrade').click();
    await page.getByText('更新出错：RC synthetic download interrupted', { exact: true }).waitFor();
    await page.keyboard.press('Escape');
    await page.locator('.updater-modal').waitFor({ state: 'detached' });
    report.updaterMinimize.errorRecoverable = true;
  } finally {
    await page.setViewportSize(viewport);
    await page.evaluate(value => { document.documentElement.dataset.theme = value; }, theme);
    await page.emulateMedia({ reducedMotion: 'no-preference' });
  }
}
