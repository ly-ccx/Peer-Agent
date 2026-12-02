import type { UpdaterDownloadStage } from '@peer-agent/protocol';
import { useLayoutEffect, useRef, useState, useSyncExternalStore } from 'react';

const query = '(prefers-reduced-motion: reduce)';
const timeConstant = 190;
const epsilon = 0.08;

function subscribeToMotionPreference(onChange: () => void) {
  const preference = window.matchMedia(query);
  preference.addEventListener('change', onChange);
  return () => preference.removeEventListener('change', onChange);
}

function motionIsReduced() {
  return window.matchMedia(query).matches;
}

export function useSmoothedUpdateProgress(
  rawPercent: number | undefined,
  stage: UpdaterDownloadStage | undefined,
  totalBytes: number | undefined,
  active: boolean,
  isFallbackFull?: boolean,
): number {
  const reduceMotion = useSyncExternalStore(subscribeToMotionPreference, motionIsReduced, () => false);
  const target = stage === 'verifying' ? 100
    : Number.isFinite(rawPercent) ? Math.min(100, Math.max(0, rawPercent ?? 0)) : 0;
  const [display, setDisplay] = useState(target);
  const current = useRef(target);
  const previous = useRef({ totalBytes, active, isFallbackFull });
  const newAttempt = active && (stage === 'connecting' || !previous.current.active);
  const largerTotal = totalBytes !== undefined && previous.current.totalBytes !== undefined
    && totalBytes > previous.current.totalBytes * 1.15;
  const fallback = largerTotal || (isFallbackFull && !previous.current.isFallbackFull);
  const snap = !active || reduceMotion || stage === 'verifying' || newAttempt || (fallback && target < display);

  useLayoutEffect(() => {
    previous.current = { totalBytes, active, isFallbackFull };
    if (snap || Math.abs(target - current.current) < epsilon) {
      current.current = target;
      setDisplay(target);
      return;
    }

    let frame: number;
    let lastTime = performance.now();
    function tick(time: number) {
      const elapsed = Math.min(64, Math.max(0, time - lastTime));
      lastTime = time;
      const next = current.current + (target - current.current) * (1 - Math.exp(-elapsed / timeConstant));
      const settled = Math.abs(target - next) < epsilon;
      current.current = settled ? target : next;
      setDisplay(current.current);
      if (!settled) frame = requestAnimationFrame(tick);
    }
    frame = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(frame);
  }, [target, snap, totalBytes, active, isFallbackFull]);

  return snap ? target : display;
}
