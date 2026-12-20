import { useCallback, useLayoutEffect, useRef, useState } from 'react';
import { auxiliaryNavigator, RESOURCE_AUXILIARY_MIN_WIDTH, type ResourceNavigator } from './resourceNavigationState';
import type { WorkbenchTabId } from './workbenchTabState';

/** Changes geometry only; the existing file tree and Browser DOM never move or remount. */
export function useResourceNavigation(owner: string | undefined, tab: WorkbenchTabId, setTab: (tab: WorkbenchTabId) => void) {
  const ref = useRef<HTMLElement>(null);
  const widthRef = useRef(0);
  const [wideEnough, setWideEnough] = useState(false);
  const [choice, setChoice] = useState<{ owner: string | undefined; mode: ResourceNavigator | null }>({ owner, mode: null });
  useLayoutEffect(() => setChoice({ owner, mode: null }), [owner]);
  const requested = choice.owner === owner ? choice.mode : null;
  const requestedRef = useRef(requested);
  requestedRef.current = requested;
  // Pass either RESOURCE_AUXILIARY_MIN_WIDTH or 0 based on the threshold boolean;
  // auxiliaryNavigator only tests width >= RESOURCE_AUXILIARY_MIN_WIDTH.
  const mode = owner ? auxiliaryNavigator(requested, tab, wideEnough ? RESOURCE_AUXILIARY_MIN_WIDTH : 0) : null;
  useLayoutEffect(() => {
    const node = ref.current; if (!node) return;
    const measure = () => {
      if (!node.isConnected) return;
      const next = node.clientWidth;
      widthRef.current = next;
      const nextWide = next >= RESOURCE_AUXILIARY_MIN_WIDTH;
      // Avoid triggering a Frame-2 WorkbenchPanel re-render on open/close when no auxiliary pane is requested.
      if (requestedRef.current !== null) {
        setWideEnough(current => current === nextWide ? current : nextWide);
      }
      // A hidden pane reports 0. Skip focus work until it has a real width.
      if (next <= 0 || nextWide) return;
      if (node.contains(document.activeElement) && document.activeElement?.closest('.resource-aux-pane')) {
        node.querySelector<HTMLElement>('[data-navigator][aria-pressed="true"]')?.focus({ preventScroll: true });
      }
    };
    measure(); const observer = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(measure);
    observer?.observe(node); window.addEventListener('resize', measure);
    return () => { observer?.disconnect(); window.removeEventListener('resize', measure); };
  }, []);
  const close = useCallback(() => {
    setChoice({ owner, mode: null });
    if (mode) ref.current?.querySelector<HTMLElement>(`[data-navigator="${mode}"]`)?.focus({ preventScroll: true });
  }, [owner, mode]);
  return { ref, mode, close, toggle: (next: ResourceNavigator) => {
    if (!owner) return;
    const currentWidth = ref.current?.clientWidth ?? widthRef.current;
    widthRef.current = currentWidth;
    const isWide = currentWidth >= RESOURCE_AUXILIARY_MIN_WIDTH;
    setWideEnough(isWide);
    if (auxiliaryNavigator(next, tab, currentWidth)) setChoice({ owner, mode: requested === next ? null : next });
    else { setChoice({ owner, mode: null }); setTab(next); }
  } };
}
