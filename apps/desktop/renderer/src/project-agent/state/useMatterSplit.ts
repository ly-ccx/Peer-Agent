import { useCallback, useMemo, useRef, useState, type Dispatch, type SetStateAction } from 'react';
import type { PageMatterRef } from '@peer-agent/protocol';
import {
  currentNavigationView, dismissWorkMatter, navigateBack, navigateTo, type MatterTarget, type NavigationState,
} from './botNavigationState';

type StandaloneMatter = PageMatterRef & Partial<MatterTarget>;

/** Chat selections live in shell history. Group and directory previews stay local to their host. */
export function useMatterSplit(nav: NavigationState, setNav: Dispatch<SetStateAction<NavigationState>>) {
  const trigger = useRef<HTMLElement | null>(null);
  const [standalone, setStandalone] = useState<StandaloneMatter | null>(null);
  const [full, setFull] = useState(false);
  const [splitRun, setSplitRun] = useState(false);
  const active = currentNavigationView(nav);
  const parent = splitRun && active?.kind === 'task' ? nav.stack[nav.index - 1] : active;
  const split = useMemo(() => parent?.kind === 'workMatter'
    ? { ...parent.matter, workspaceId: parent.workspaceId } : standalone, [parent, standalone]);

  const resetSplit = useCallback(() => {
    setStandalone(null);
    setFull(false);
    setSplitRun(false);
  }, []);
  const dismissSplit = useCallback(() => {
    resetSplit();
    setNav(dismissWorkMatter);
  }, [resetSplit, setNav]);
  function rememberTrigger() {
    trigger.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    resetSplit();
  }
  function showMatter(target: StandaloneMatter) {
    rememberTrigger();
    setNav(dismissWorkMatter);
    setStandalone(target);
  }
  function showChatMatter(workspaceId: string, matter: MatterTarget) {
    rememberTrigger();
    setNav(current => navigateTo(current, { kind: 'workMatter', workspaceId, matter }));
  }
  function returnToSplit() {
    setSplitRun(false);
    if (!split) return;
    setNav(current => parent?.kind === 'workMatter' ? navigateBack(current)
      : navigateTo(current, { kind: 'bot', workspaceId: split.workspaceId }));
  }
  function closeMatter() {
    dismissSplit();
    const source = trigger.current;
    trigger.current = null;
    requestAnimationFrame(() => {
      if (document.activeElement === document.body && source?.isConnected && !source.closest('[inert], [hidden]')) {
        source.focus({ preventScroll: true });
      }
    });
  }
  return { split, full, setFull, splitRun, setSplitRun, showMatter, showChatMatter, resetSplit, dismissSplit, returnToSplit, closeMatter };
}
