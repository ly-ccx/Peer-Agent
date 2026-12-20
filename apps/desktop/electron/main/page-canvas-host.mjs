import { randomUUID } from 'node:crypto';

const owners = new WeakMap();
const prefix = 'peer-page-canvas-';
const policy =
  "default-src 'none'; connect-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; img-src data:; base-uri 'none'; form-action 'none'; object-src 'none'; frame-src 'none'";

function isolatedCleanup(entry) {
  if (!entry.session) return;
  const isolated = entry.session;
  isolated.removeListener('will-download', entry.denyDownload);
  isolated.webRequest.onBeforeRequest(null);
  isolated.setPermissionCheckHandler(null);
  isolated.setPermissionRequestHandler(null);
  isolated.setDevicePermissionHandler(null);
  isolated.setDisplayMediaRequestHandler(null);
  void Promise.allSettled([isolated.clearStorageData(), isolated.clearCache(), isolated.closeAllConnections()]);
}

export function installPageCanvasHost(sender, sessions) {
  const prepared = new Map();
  const release = (entry) => {
    clearTimeout(entry.timeout);
    prepared.delete(entry.partition);
  };
  owners.set(sender, (content) => {
    const partition = prefix + randomUUID();
    const entry = { partition, content };
    entry.timeout = setTimeout(() => release(entry), 30_000);
    prepared.set(partition, entry);
    return partition;
  });

  sender.on('will-attach-webview', (event, prefs, params) => {
    if (!params.partition?.startsWith(prefix)) return;
    const entry = prepared.get(params.partition);
    if (!entry || entry.session || params.src !== 'about:blank') return event.preventDefault();
    const isolated = sessions.fromPartition(entry.partition, { cache: false });
    clearTimeout(entry.timeout);
    entry.session = isolated;
    delete prefs.preload;
    Object.assign(prefs, {
      sandbox: true,
      contextIsolation: true,
      nodeIntegration: false,
      nodeIntegrationInSubFrames: false,
      webviewTag: false,
      webSecurity: true,
      allowRunningInsecureContent: false,
      navigateOnDragDrop: false,
      plugins: false,
      devTools: false,
    });
    isolated.webRequest.onBeforeRequest((request, respond) =>
      respond({
        cancel: !(
          request.url === 'about:blank' ||
          request.url === 'about:srcdoc' ||
          (request.resourceType === 'image' && request.url.startsWith('data:image/'))
        ),
      }),
    );
    isolated.setPermissionRequestHandler((_wc, _permission, respond) => respond(false));
    isolated.setPermissionCheckHandler(() => false);
    isolated.setDevicePermissionHandler(() => false);
    isolated.setDisplayMediaRequestHandler((_request, respond) => respond({}));
    entry.denyDownload = (event) => event.preventDefault();
    isolated.on('will-download', entry.denyDownload);
  });
  sender.on('did-attach-webview', (_event, guest) => {
    const entry = [...prepared.values()].find((candidate) => candidate.session === guest.session);
    if (!entry) return;
    release(entry);
    const deny = (event) => event.preventDefault();
    guest.on('will-navigate', deny);
    guest.on('will-redirect', deny);
    guest.on('will-frame-navigate', deny);
    guest.on('will-attach-webview', deny);
    guest.setWindowOpenHandler(() => ({ action: 'deny' }));
    guest.once('destroyed', () => {
      isolatedCleanup(entry);
    });
    guest.once('dom-ready', () => {
      const source = '<meta http-equiv="Content-Security-Policy" content="' + policy + '">' + entry.content;
      void guest
        .executeJavaScript(
          `(() => {
        document.documentElement.style.height = '100%';
        document.body.style.cssText = 'height:100%;margin:0;overflow:hidden';
        const frame = document.createElement('iframe');
        frame.title = 'Page Canvas';
        frame.setAttribute('sandbox', 'allow-scripts');
        frame.setAttribute('referrerpolicy', 'no-referrer');
        frame.style.cssText = 'display:block;width:100%;height:100%;border:0';
        frame.srcdoc = ${JSON.stringify(source)};
        document.body.replaceChildren(frame);
      })()`,
        )
        .catch(() => {
          if (!guest.isDestroyed()) guest.close();
        });
    });
  });
  sender.once('destroyed', () => {
    owners.delete(sender);
    for (const entry of prepared.values()) {
      release(entry);
      isolatedCleanup(entry);
    }
  });
}

export async function preparePageCanvas(event, request, read) {
  const prepare = owners.get(event.sender);
  if (!prepare || event.senderFrame !== event.sender.mainFrame) return { ok: false, code: 'SCOPE_DENIED' };
  if (typeof request?.pageId !== 'string' || !Number.isSafeInteger(request.revision) || request.revision < 1) {
    return { ok: false, code: 'INVALID_INPUT' };
  }
  const result = await read({
    method: 'page.get',
    params: { pageId: request.pageId, revision: request.revision },
  });
  if (!result.ok) return result;
  if (
    result.record?.archived ||
    result.version?.revision !== request.revision ||
    result.version?.format !== 'html_canvas' ||
    typeof result.content !== 'string' ||
    Buffer.byteLength(result.content) > 512 * 1024 ||
    !owners.has(event.sender)
  ) {
    return { ok: false, code: 'PAGE_UNAVAILABLE' };
  }
  return { ok: true, partition: prepare(result.content) };
}
