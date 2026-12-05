// Runs in Electron Main with an isolated BrowserWindow and two real partitioned webviews.
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { once } from 'node:events';
import { createBrowserCoreApplicationService } from '../electron/main/browser-core-application-service.mjs';
import { createEmbeddedBrowserHost } from '../electron/main/embedded-browser-host.mjs';
import { createBrowserPanelRevealCoordinator } from '../electron/main/runtime-gateway/browser-panel-reveal-coordinator.mjs';
import {
  getActiveWebContentsId,
  registerBrowserWebContents,
  unregisterBrowserWebContents,
} from '../electron/main/runtime-gateway/browser-control-registry.mjs';

export async function verifyEmbeddedLifecycle({ win, electron }) {
  const { webContents, session } = electron;
  const sender = win.webContents;
  let explicitExternalOpens = 0;
  const service = createBrowserCoreApplicationService({
    getActiveWebContentsId,
    registerWebContents: registerBrowserWebContents,
    unregisterWebContents: unregisterBrowserWebContents,
    getWebContentsById: (id) => webContents.fromId(id),
    matchesPartition: (wc, registration) => wc.session === session.fromPartition(registration.conversationId),
    openExternal: () => {
      explicitExternalOpens++;
    },
    rebuildMenu() {},
    getBrowserSession() {},
    resolveWindowFromSender() {},
    showSaveDialog() {},
    getDownloadsPath() {},
    joinPath() {},
    now: Date.now,
    writeFile() {},
  });
  let request,
    requestedTabs = 0;
  const coordinator = createBrowserPanelRevealCoordinator({
    broadcast: (_event, payload) => {
      if (request?.requestId !== payload.requestId) requestedTabs++;
      request = payload;
    },
    visibleGuest: (payload, sender) => service.visibleGuest(payload, sender),
    timeoutMs: 1000,
  });
  const context = { connection: 'fixture', signal: new AbortController().signal };
  const host = createEmbeddedBrowserHost({
    ensureGuest: async (owner, signal) => ({
      ...(await coordinator.ensureBrowserReady({
        conversationId: owner.conversation,
        requireVisible: true,
        signal,
      })),
      bot: owner.bot,
    }),
    isForeground: () => win.isVisible(),
    isOwned: (record, wc) => service.getOwnedGuest(wc.id)?.wc === wc && record.sender === sender,
    publish() {},
  });
  let navigations = 0;
  const server = createServer((req, res) => {
    if (req.url === '/fixture') navigations++;
    res.setHeader('Content-Type', 'text/html');
    res.end('<title>Offline station</title><input aria-label="Notes">');
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const url = 'http://127.0.0.1:' + server.address().port + '/fixture';
  async function guest(conversation) {
    const id = await sender.executeJavaScript(`new Promise(resolve => {
      const guest = document.createElement('webview');
      guest.partition = ${JSON.stringify(conversation)};
      guest.addEventListener('dom-ready', () => resolve(guest.getWebContentsId()), { once: true });
      guest.src = 'about:blank';
      document.querySelector('main').append(guest);
    })`);
    return {
      webContentsId: id,
      conversationId: conversation,
      browserTabId: 'tab-' + conversation,
      active: true,
      claimForeground: true,
    };
  }
  try {
    const params = {
      connection: context.connection,
      bot: 'bot-a',
      conversation: 'chat-a',
      targetKey: 'workbench',
      stagingProfile: 'managed-1234567890abcdef',
    };
    const first = host.handlers['host.browser.attach'](params, context);
    const second = host.handlers['host.browser.attach'](params, context);
    const a = await guest(params.conversation);
    const wcA = webContents.fromId(a.webContentsId);
    assert.equal(requestedTabs, 1);
    assert.equal(coordinator.acknowledge({ ...request, ...a, visible: false }, sender), false);
    assert.equal(
      coordinator.acknowledge({ ...request, ...a, conversationId: 'other', visible: true }, sender),
      false,
    );
    assert.ok(service.registerWebContents(a, sender).ok);
    assert.equal(service.visibleGuest(a, wcA), null);
    assert.ok(coordinator.acknowledge({ ...request, ...a, visible: true }, sender));
    const [{ lease }, duplicate] = await Promise.all([first, second]);
    assert.deepEqual(duplicate.lease, lease);
    let sequence = 0;
    function navigate(destination, addressLease = lease) {
      return host.handlers['host.browser.command'](
        {
          address: { lease: addressLease, requestId: String(++sequence), sessionId: lease.generation },
          payload: { method: 'Page.navigate', params: { url: destination }, targetId: lease.generation },
        },
        context,
      );
    }
    const loaded = once(wcA, 'did-finish-load');
    assert.equal((await navigate(url)).result.errorText, undefined);
    await loaded;
    assert.equal(navigations, 1);
    const b = await guest('chat-b');
    const wcB = webContents.fromId(b.webContentsId);
    await wcB.loadURL(url);
    assert.notEqual(wcA.session, wcB.session);
    await wcA.executeJavaScript("sessionStorage.setItem('nonce','A')");
    await wcB.executeJavaScript("sessionStorage.setItem('nonce','B')");
    assert.equal(await wcA.executeJavaScript("sessionStorage.getItem('nonce')"), 'A');
    assert.equal(await wcB.executeJavaScript("sessionStorage.getItem('nonce')"), 'B');
    assert.ok(service.registerWebContents(b, sender).ok);
    assert.equal(service.registerWebContents(a, wcB).ok, false);
    await wcA.executeJavaScript("document.title='Background station'");
    assert.ok(service.registerWebContents({ ...a, metadataOnly: true, title: wcA.getTitle() }, sender).ok);
    assert.equal(service.visibleGuest(a, sender), null);
    assert.equal(service.visibleGuest(b, sender).wc.id, wcB.id);
    assert.equal((await navigate(url, { ...lease, generation: 'previous' })).error, 'CLOSED');
    const cancelled = new AbortController();
    const cancelledCall = coordinator.ensureBrowserReady({
      conversationId: 'cancelled',
      requireVisible: true,
      signal: cancelled.signal,
    });
    cancelled.abort();
    await assert.rejects(cancelledCall, /BROWSER_CANCELLED/);
    assert.equal(coordinator.acknowledge({ ...request, visible: true }, sender), false);
    const missing = coordinator.ensureBrowserReady({
      conversationId: 'missing',
      requireVisible: true,
      timeoutMs: 100,
    });
    await assert.rejects(missing, /BROWSER_GUEST_UNREGISTERED/);
    await new Promise((resolve) => server.close(resolve));
    assert.match((await navigate(url)).result.errorText, /CONNECTION_REFUSED/);
    assert.equal(explicitExternalOpens, 0);
    assert.ok(service.unregisterWebContents(a, sender).ok);
    assert.equal(service.visibleGuest(b, sender).wc.id, wcB.id);
    assert.ok(service.unregisterWebContents(b, sender).ok);
    console.log(
      'B07/B08/B09/B10: 1 coalesced tab and navigation, cancellation, stopped origin, visible owner, two isolated same-URL guests, stale generation and background metadata verified.',
    );
  } finally {
    host.disconnect(context.connection);
    coordinator.dispose();
    if (server.listening) await new Promise((resolve) => server.close(resolve));
    await sender.executeJavaScript("document.querySelector('main').replaceChildren()");
  }
}
