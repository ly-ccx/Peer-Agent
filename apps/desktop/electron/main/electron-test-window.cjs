// Desktop launchers set this only on their isolated Electron child. CI keeps
// the existing native window behavior, including its Xvfb compositor paths.
const visibility = process.env.PEER_ELECTRON_SHOW_WINDOW;
const keepTestWindowsVisible = visibility === '1' || (visibility !== '0' && process.env.CI === 'true');
const electronTestWindowMode = keepTestWindowsVisible ? undefined : process.env.PEER_ELECTRON_TEST_WINDOW;
const silentElectronTest = electronTestWindowMode === 'hidden' || electronTestWindowMode === 'inactive';

function hideElectronTestDock(app) {
  if (!keepTestWindowsVisible) app.dock?.hide();
}

function electronTestWindowOptions(options) {
  if (process.env.PEER_ELECTRON_SHOW_WINDOW === '1') return { ...options, show: true };
  if (keepTestWindowsVisible) return options;
  return {
    ...options,
    show: false,
    paintWhenInitiallyHidden: true,
    webPreferences: { ...options.webPreferences, backgroundThrottling: false },
  };
}

function setupElectronFixtureWindows(app, BrowserWindow) {
  hideElectronTestDock(app);
  return (options) => new BrowserWindow(electronTestWindowOptions(options));
}

// Some tests exercise a native capture or a production isVisible() gate. Map
// those windows without activating the app. Window opacity is native and leaves
// the Chromium surface and its screenshot pixels intact.
function mapElectronTestWindow(window) {
  if (window.isVisible()) return;
  if (process.platform !== 'linux') window.setOpacity(0);
  window.showInactive();
}

function handleElectronTestWindowReveal(window, nativeSurface = false) {
  if (!silentElectronTest) return false;
  if (nativeSurface || electronTestWindowMode === 'inactive') mapElectronTestWindow(window);
  return true;
}

module.exports = {
  silentElectronTest,
  hideElectronTestDock,
  setupElectronFixtureWindows,
  mapElectronTestWindow,
  handleElectronTestWindowReveal,
};
