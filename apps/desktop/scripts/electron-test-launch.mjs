import { fileURLToPath } from 'node:url';
import { _electron } from 'playwright-core';

export const electronTestWindowModule = new URL('../electron/main/electron-test-window.cjs', import.meta.url);
export const electronTestWindowPath = fileURLToPath(electronTestWindowModule);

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

export function launchElectronTest({ env, ...options }, windowMode) {
  return _electron.launch({ ...options, env: electronTestEnvironment(env, windowMode) });
}
