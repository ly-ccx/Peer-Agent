/** Browser-side validation only: bounded trusted input, then a full observation
 * interval. DOM state and CSS remain the measured facts, never timer-derived.
 * Self-contained so Playwright can serialize this function into the renderer. */
export function installMotionCapture(node, { kind, expectedClicks, scaleFactor = 1, holdPanelForReverse = false }) {
  let resolveReverseStart;
  if (holdPanelForReverse) node.__rcMotionReverseStart = new Promise(resolve => { resolveReverseStart = resolve; });
  node.__rcMotionCapture = new Promise(resolve => {
    const samples = [], transitions = [], seen = new WeakSet(), start = performance.now();
    const panel = kind === 'panel' ? document.querySelector('.bot-work-panel') : null;
    const primary = panel?.parentElement.querySelector('.bot-work-primary');
    const triggers = panel ? [node, panel.querySelector('.matter-icon-button')]
      : [node.querySelector(':scope > summary')];
    let clicks = 0, lastClick = null, raf = 0, finished = false, deadline;
    let previousSettledOpen;
    const finish = timeoutPhase => {
      if (finished) return;
      finished = true;
      clearTimeout(deadline); cancelAnimationFrame(raf);
      resolveReverseStart?.(null);
      for (const trigger of triggers) trigger.removeEventListener('click', mark);
      const end = performance.now();
      resolve({ samples, transitions, clicks, timedOut: timeoutPhase !== null, timeoutPhase,
        lastClickAt: lastClick === null ? null : lastClick - start,
        observationMs: lastClick === null ? null : end - lastClick });
    };
    const mark = () => {
      lastClick = performance.now(); clicks += 1;
      previousSettledOpen = undefined;
      // Keep the6s deadline for all intended input. Only its completion starts
      // a separate bounded observation; an extra click cannot extend the cap.
      if (clicks === expectedClicks) {
        clearTimeout(deadline);
        deadline = setTimeout(() => finish('observation'), 6000);
      }
    };
    const frame = now => {
      let transitioning = false;
      if (kind === 'disclosure') {
        const style = getComputedStyle(node, '::details-content');
        samples.push({ at: Math.round(now - start), height: node.getBoundingClientRect().height,
          opacity: style.opacity, visibility: style.contentVisibility, open: node.open,
          arrow: getComputedStyle(node.querySelector(':scope > summary > svg:last-child')).transform });
      } else {
        const scrim = panel.parentElement.querySelector('.bot-work-panel-scrim');
        if (resolveReverseStart && clicks === 1) {
          const transitions = [panel, scrim, primary].flatMap(element => element?.getAnimations() ?? [])
            .filter(animation => animation.transitionProperty && animation.playState === 'running');
          const fade = transitions.find(animation => animation.effect.target === panel && animation.transitionProperty === 'opacity');
          if (fade) {
            // Hold the real CSS transitions in the renderer before the test runner
            // schedules its second trusted click. CSS still computes the reversal.
            const currentTime = fade.effect.getComputedTiming().duration / 4;
            for (const animation of transitions) {
              animation.pause();
              animation.currentTime = currentTime;
            }
            const heldStyle = getComputedStyle(panel);
            const heldTransform = new DOMMatrixReadOnly(heldStyle.transform);
            resolveReverseStart({ opacity: Number(heldStyle.opacity), translateX: heldTransform.m41, scale: heldTransform.a });
            resolveReverseStart = undefined;
          }
        }
        const style = getComputedStyle(panel), scrimStyle = scrim && getComputedStyle(scrim);
        const transform = new DOMMatrixReadOnly(style.transform === 'none' ? undefined : style.transform);
        samples.push({ at: Math.round(now - start), click: clicks, panelOpacity: Number(style.opacity),
          scrimOpacity: scrim ? Number(scrimStyle.opacity) : 0, scrimPointerEvents: scrimStyle?.pointerEvents ?? 'none',
          translateX: panel.hidden ? null : transform.m41, scale: panel.hidden ? null : transform.a,
          primaryMargin: primary ? parseFloat(getComputedStyle(primary).marginRight) : 0,
          open: panel.dataset.motionOpen === 'true', inert: panel.inert, hidden: panel.hidden, pointerEvents: style.pointerEvents });
        for (const [target, element] of [['panel', panel], ['scrim', scrim], ['primary', primary]]) {
          for (const animation of element?.getAnimations() ?? []) {
            const property = animation.transitionProperty;
            if (property && (animation.pending || animation.playState === 'running' || animation.playState === 'paused')) transitioning = true;
            if (!property || seen.has(animation) || !animation.effect) continue;
            seen.add(animation);
            const frames = animation.effect.getKeyframes();
            const key = property === 'margin-right' ? 'marginRight' : property;
            const value = frame => {
              if (property !== 'transform') return frame[key];
              // Chromium uses the native backing scale for keyframes, even with an emulated viewport.
              const matrix = new DOMMatrixReadOnly(frame[key]);
              return { translateX: matrix.m41 / scaleFactor, scale: Number(matrix.a.toFixed(6)) };
            };
            transitions.push({ click: clicks, target, property, duration: animation.effect.getComputedTiming().duration,
              easing: animation.effect.getTiming().easing, from: value(frames[0]), to: value(frames.at(-1)) });
          }
        }
      }
      // CSS can finish before BotWorkPanel's preserved frame and React's hidden
      // commit. Confirm the same committed state on two consecutive idle frames.
      let settled = true;
      if (panel) {
        const { open, hidden, inert } = samples.at(-1);
        const committed = !transitioning && hidden === !open && inert === !open;
        settled = committed && previousSettledOpen === open;
        previousSettledOpen = committed ? open : undefined;
      }
      if (clicks >= expectedClicks && now - lastClick >= 480 && settled) finish(null);
      else raf = requestAnimationFrame(frame);
    };
    deadline = setTimeout(() => finish('input'), 6000);
    for (const trigger of triggers) trigger.addEventListener('click', mark);
    raf = requestAnimationFrame(frame);
  });
}
