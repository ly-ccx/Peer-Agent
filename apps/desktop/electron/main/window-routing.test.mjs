import assert from 'node:assert/strict';
import test from 'node:test';

import { getMainWindowWebContents, getOAuthWindowWebContents } from './window-routing.mjs';

function windowStub({ main = false, destroyed = false, name }) {
  return {
    __peerAgentMainWindow: main,
    isDestroyed: () => destroyed,
    webContents: { name },
  };
}

test('routes Goal Runner stream events to the tagged main window when utility windows exist', () => {
  const resource = windowStub({ name: 'resource' });
  const browser = windowStub({ name: 'browser-resource' });
  const main = windowStub({ main: true, name: 'main' });

  assert.equal(getMainWindowWebContents([resource, browser, main]), main.webContents);
});

test('does not fall back to a utility window when the main window is unavailable', () => {
  const resource = windowStub({ name: 'resource' });
  const destroyedMain = windowStub({ main: true, destroyed: true, name: 'main' });

  assert.equal(getMainWindowWebContents([resource, destroyedMain]), null);
});

test('routes OAuth events to the renderer that initiated the IPC request', () => {
  const sender = { isDestroyed: () => false, name: 'settings' };
  const main = windowStub({ main: true, name: 'main' });

  assert.equal(getOAuthWindowWebContents(sender, [main]), sender);
});

test('falls back to the tagged main window when the OAuth IPC sender is destroyed', () => {
  const sender = { isDestroyed: () => true, name: 'closed-settings' };
  const resource = windowStub({ name: 'resource' });
  const main = windowStub({ main: true, name: 'main' });

  assert.equal(getOAuthWindowWebContents(sender, [resource, main]), main.webContents);
});
