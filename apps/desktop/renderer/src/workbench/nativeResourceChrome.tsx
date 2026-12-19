import { createContext, useCallback, useContext, useEffect, useMemo, useState, type ReactNode, type RefCallback } from 'react';

/** Portal targets for the single native header. Elements are owned by the header, not by each view. */
export interface NativeResourceChromeSlots {
  readonly center: HTMLElement | null;
  readonly actions: HTMLElement | null;
  readonly notices: HTMLElement | null;
}

const NativeResourceChromeContext = createContext<NativeResourceChromeSlots>({
  center: null,
  actions: null,
  notices: null,
});

export function NativeResourceChromeProvider({
  center,
  actions,
  notices,
  children,
}: NativeResourceChromeSlots & { readonly children: ReactNode }) {
  const value = useMemo(() => ({ center, actions, notices }), [center, actions, notices]);
  return <NativeResourceChromeContext.Provider value={value}>{children}</NativeResourceChromeContext.Provider>;
}

export function useNativeResourceChrome() {
  return useContext(NativeResourceChromeContext);
}

/** Callback ref that publishes the node once. Identical nodes do not schedule another render. */
export function useChromeSlot(): readonly [HTMLElement | null, RefCallback<HTMLElement>] {
  const [node, setNode] = useState<HTMLElement | null>(null);
  const ref = useCallback((next: HTMLElement | null) => {
    setNode(current => (current === next ? current : next));
  }, []);
  return [node, ref];
}

export interface NativeWindowFrameApi {
  readonly platform?: string;
  readonly onFullscreenChange?: (listener: (fullscreen: boolean) => void) => () => void;
}

/** Darwin traffic-light inset is CSS-gated. Fullscreen comes from the host, not the :fullscreen pseudo. */
export function useNativeWindowFrame(api: NativeWindowFrameApi | undefined) {
  useEffect(() => {
    if (api?.platform === 'darwin') document.documentElement.dataset.os = 'darwin';
    else if (api?.platform) document.documentElement.dataset.os = 'other';
    if (!api?.onFullscreenChange) return undefined;
    return api.onFullscreenChange(fullscreen => {
      if (fullscreen) document.documentElement.dataset.fullscreen = 'true';
      else delete document.documentElement.dataset.fullscreen;
    });
  }, [api]);
}
