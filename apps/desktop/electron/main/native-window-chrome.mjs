import { isUiSenderReady } from './main-window-recovery.mjs';
/** macOS hiddenInset chrome for native resource and browser windows.
 * Traffic-light y is the top of the 12px lights: 18 + 6 = 24, the center of the 48px header.
 * Cold-start color matches Paper / Obsidian `--paper-sheet` so the inset bar does not flash white.
 */
export function nativeInsetChrome(platform, appearance, nativeTheme) {
  if (platform !== 'darwin') return {};
  const mode = appearance?.mode;
  const dark = mode === 'dark' || (mode !== 'light' && nativeTheme?.shouldUseDarkColors === true);
  return {
    titleBarStyle: 'hiddenInset',
    trafficLightPosition: { x: 16, y: 18 },
    backgroundColor: dark ? '#19191C' : '#FAFAFB',
  };
}

/** Read-only fullscreen signal. Reuses the main-window channel; no new capability port. */
export function bindNativeFullscreen(win) {
  const send = () => {
    if (win.isDestroyed?.() || !isUiSenderReady(win.webContents)) return;
    win.webContents.send('window:fullscreen-changed', { fullscreen: !!win.isFullScreen?.() });
  };
  win.on?.('enter-full-screen', send);
  win.on?.('leave-full-screen', send);
  win.webContents?.on?.('did-finish-load', send);
}
