import { fileURLToPath } from 'node:url';
import { _electron } from 'playwright-core';

export const electronTestWindowModule = new URL('../electron/main/electron-test-window.cjs', import.meta.url);
export const electronTestWindowPath = fileURLToPath(electronTestWindowModule);

// Under headless Linux Xvfb (e.g. CI xvfb-run), there is no physical GPU and
// /dev/shm is constrained. Force software compositing and disable the GPU
// sandbox/watchdog so multi-window Playwright tests and screenshots never stall
// or abort on SwiftShader GPU process crashes (matching bot-shell-electron-smoke).
const LINUX_XVFB_SAFE_ARGS = [
  '--disable-dev-shm-usage',
  '--disable-gpu',
  '--disable-gpu-compositing',
  '--disable-gpu-sandbox',
  '--disable-gpu-watchdog',
];

export function electronTestArgs(args = []) {
  if (process.platform !== 'linux' || process.env.PEER_ELECTRON_KEEP_GPU === '1') return args;
  const list = Array.isArray(args) ? args : [];
  const missing = LINUX_XVFB_SAFE_ARGS.filter(flag => !list.includes(flag));
  return [...missing, ...list];
}

// Tests are quiet by default. Set PEER_ELECTRON_SHOW_WINDOW=1 to watch a run.
export function electronTestEnvironment(env = process.env, windowMode = 'hidden') {
  return {
    ...env,
    ...(process.env.CI === 'true' ? { CI: 'true' } : {}),
    ...(env.PEER_ELECTRON_SHOW_WINDOW === undefined && process.env.PEER_ELECTRON_SHOW_WINDOW === '1'
      ? { PEER_ELECTRON_SHOW_WINDOW: '1' } : {}),
    PEER_ELECTRON_TEST_WINDOW: windowMode,
  };
}

export function launchElectronTest({ env, args, ...options }, windowMode) {
  return _electron.launch({
    ...options,
    args: electronTestArgs(args),
    env: electronTestEnvironment(env, windowMode),
  });
}
