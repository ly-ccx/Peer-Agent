import { isUiSenderReady } from './main-window-recovery.mjs';
import { randomUUID } from 'node:crypto';
import { realpath, stat, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { bindBrowserSelectionFeedback, createDesignPicker } from './browser-selection-feedback.mjs';
import { allowedGuestCommand } from './embedded-browser-commands.mjs';
import { createBrowserCoreApplicationService } from './browser-core-application-service.mjs';
import { createBrowserWindowController } from './browser-window-controller.mjs';
import { createBrowserPanelRevealCoordinator } from './runtime-gateway/browser-panel-reveal-coordinator.mjs';
import {
  getActiveBrowserEntry, getBrowserEntry, registerBrowserWebContents,
  unregisterBrowserWebContents, getActiveWebContentsId,
} from './runtime-gateway/browser-control-registry.mjs';

const ownerKey = (o) => JSON.stringify([o.connection, o.bot, o.conversation, o.targetKey]);
const bounded = (v) => typeof v === 'string' && v.length > 0 && v.length <= 256;
const sameLease = (a, b) =>
  a && b && Object.keys(b).length === Object.keys(a).length && Object.keys(a).every((k) => a[k] === b[k]);
const summaryEvents = new Set([
  'Page.loadEventFired',
  'DOM.documentUpdated',
  'Page.frameResized',
  'Page.javascriptDialogClosed',
  'Page.navigatedWithinDocument',
  'Page.frameDetached',
]);

const fetchSettlements = new Set(['Fetch.continueRequest', 'Fetch.failRequest', 'Fetch.continueWithAuth']);

function eventParams(method, p, fetchEpoch) {
  if (summaryEvents.has(method)) return {};
  if (method === 'Page.javascriptDialogOpening') return { type: p.type, url: p.url };
  if (method === 'Page.frameNavigated') {
    const { id, parentId, loaderId, url } = p.frame;
    return { frame: { id, parentId, loaderId, url } };
  }
  if (method === 'Fetch.requestPaused' || method === 'Fetch.authRequired') {
    const requestId = typeof p.requestId === 'string' ? `${fetchEpoch}:${p.requestId}` : p.requestId;
    if (method === 'Fetch.authRequired') return { requestId, authChallenge: { source: p.authChallenge.source } };
    return { requestId, request: { url: p.request.url, method: p.request.method } };
  }
  if (['Network.requestWillBeSent', 'Network.loadingFinished', 'Network.loadingFailed'].includes(method))
    return { requestId: p.requestId };
  if (method === 'Log.entryAdded' && p.entry.level === 'error') return { entry: { level: 'error' } };
  return null;
}

// The private reverse RPC handlers are installed only on the authenticated Core channel.
// The UI can acknowledge a surface and request a control transition. It never selects a protocol method.
export function createEmbeddedBrowserHost({
  ensureGuest,
  isForeground,
  isOwned,
  publish,
  dataHome,
  recipientFor,
  checkObservation,
  revokeObservation,
  prepareFeedback,
  activeGuest,
  recordGoal,
  invalidateGoal,
}) {
  const entries = new Map();
  const pending = new Map();
  const current = (r) => !r.closed && !r.wc.isDestroyed() && isOwned(r.source, r.wc);
  function push(r, method, params, sessionId) {
    if (r.closed) return;
    r.events.push({ seq: ++r.seq, method, params, sessionId });
    if (r.events.length > 128) r.events.shift();
    r.wake?.();
  }
  function changed(r, action) {
    if (!r.goalActive) return;
    invalidateGoal?.(r.source.conversation, r.lease.generation, action);
    r.goalActive = false;
  }
  function close(r) {
    if (r.closed) return;
    changed(r, 'closed');
    r.closed = true;
    r.wc.removeListener('before-input-event', r.userInput);
    r.wc.removeListener('before-mouse-event', r.userInput);
    r.wc.removeListener('did-start-navigation', r.navigation);
    r.picker?.dispose();
    r.wake?.();
    entries.delete(r.lease.generation);
    r.wc.removeListener('destroyed', r.close);
    r.wc.removeListener('render-process-gone', r.close);
    r.wc.debugger.removeListener('message', r.message);
    r.wc.debugger.removeListener('detach', r.close);
    if (!r.wc.isDestroyed() && r.wc.debugger.isAttached()) r.wc.debugger.detach();
    publish(r.source, 'TargetClosed');
  }
  function message(r, method, params, session) {
    if (method === 'Overlay.inspectNodeRequested') {
      void r.picker?.inspect(params, session);
      return;
    }
    if (['Page.frameNavigated', 'Page.navigatedWithinDocument', 'Target.detachedFromTarget'].includes(method)) {
      r.lastObservation = null;
      r.picker?.invalidate();
    }
    if (
      [
        'Page.frameNavigated',
        'Page.navigatedWithinDocument',
        'DOM.documentUpdated',
        'Page.frameDetached',
      ].includes(method)
    )
      changed(r, 'document');
    const parent = session || r.lease.generation;
    if (!r.sessions.has(parent)) return;
    if (
      method === 'Fetch.authRequired' &&
      params.authChallenge?.source === 'Server' &&
      r.phase === 'AgentRunning'
    ) {
      r.phase = 'waiting_user';
      publish(r.source, r.phase);
    }
    if (
      [
        'Page.frameNavigated',
        'Page.navigatedWithinDocument',
        'DOM.documentUpdated',
        'Page.frameDetached',
        'Page.frameResized',
        'Target.detachedFromTarget',
        'Target.attachedToTarget',
      ].includes(method)
    )
      r.observation = null;
    if (method === 'Target.attachedToTarget') {
      const { targetInfo: info, sessionId } = params;
      if (info?.type !== 'iframe' || !bounded(sessionId) || !bounded(info.targetId)) return;
      r.sessions.set(sessionId, { targetId: info.targetId, parent, url: info.url });
      push(
        r,
        method,
        { sessionId, targetInfo: { type: 'iframe', targetId: info.targetId, url: info.url } },
        parent,
      );
    } else if (method === 'Target.detachedFromTarget') {
      if (!r.sessions.delete(params.sessionId)) return;
      push(r, method, { sessionId: params.sessionId }, parent);
    } else {
      const fields = eventParams(method, params, r.fetchEpoch);
      if (fields) push(r, method, fields, parent);
    }
  }
  async function acquire(o, signal) {
    const source = await ensureGuest(o, signal);
    signal.throwIfAborted();
    const wc = source?.wc;
    if (
      !wc ||
      !source.visible ||
      !isOwned(source, wc) ||
      !isForeground(o) ||
      (activeGuest && activeGuest() !== wc.id) ||
      wc.debugger.isAttached() ||
      wc.isDevToolsOpened()
    ) {
      throw Error('BROWSER_GUEST_UNAVAILABLE');
    }
    const generation = randomUUID();
    const lease = {
      connection: o.connection,
      bot: o.bot,
      conversation: o.conversation,
      targetKey: o.targetKey,
      tab: source.tab,
      guest: wc.id,
      generation,
    };
    const r = {
      lease,
      source,
      wc,
      profile: o.stagingProfile,
      closed: false,
      phase: 'AgentRunning',
      fetchEpoch: 0,
      sessions: new Map(),
      events: [],
      seq: 0,
      subscription: 0,
      high: 0,
      seen: new Set(),
      inflight: new Set(),
      scriptDisabled: new Set(),
      navigatingSessions: new Set(),
    };
    r.close = () => close(r);
    r.navigation = () => changed(r, 'navigate');
    r.userInput = (_event, input) => {
      if (['keyDown', 'mouseDown', 'mouseWheel'].includes(input.type)) changed(r, 'input');
    };
    r.message = (_e, method, params, session) => message(r, method, params, session);
    wc.debugger.attach('1.3');
    try {
      wc.on('before-input-event', r.userInput);
      wc.on('before-mouse-event', r.userInput);
      wc.on('did-start-navigation', r.navigation);
      wc.debugger.on('message', r.message);
      wc.debugger.once('detach', r.close);
      wc.once('destroyed', r.close);
      wc.once('render-process-gone', r.close);
      r.sessions.set(generation, { targetId: generation, parent: null, url: wc.getURL() });
      if (recipientFor && checkObservation && prepareFeedback && activeGuest) {
        r.picker = createDesignPicker({
          contents: wc,
          stillOwned: () =>
            current(r) && r.phase === 'UserTakeover' && isForeground(r.lease) && activeGuest() === wc.id,
          binding: () => {
            if (!r.lastObservation) return null;
            const recipient = recipientFor(lease.conversation);
            if (recipient?.workspaceId !== lease.bot) return null;
            return {
              ...r.lastObservation,
              recipient,
              conversation: lease.conversation,
              tab: lease.tab,
              generation,
              origin: new URL(wc.getURL()).origin,
            };
          },
          checkObservation: (b) =>
            checkObservation({
              connection: lease.connection,
              bot: lease.bot,
              conversation: lease.conversation,
              toolCallId: b.toolCallId,
              documentEpoch: b.documentEpoch,
              origin: b.origin,
            }),
          prepare: (feedback, isCurrent) =>
            prepareFeedback({
              sourceSender: source.sender,
              identity: { viewId: 'browser-' + wc.id, windowId: 'main-' + source.sender.id, generation },
              feedback,
              isCurrent,
            }),
          notice: (phase) => {
            if (current(r) && isUiSenderReady(source.sender)) {
              source.sender.send('resource-feedback:notice', {
                webContentsId: wc.id,
                conversationId: lease.conversation,
                browserTabId: lease.tab,
                phase,
              });
              publish(source, r.phase);
            }
          },
        });
      }
      entries.set(generation, r);
      publish(source, r.phase);
      return { lease, visible: true };
    } catch (e) {
      close(r);
      throw e;
    }
  }
  function validOwner(o, context) {
    return (
      bounded(context.connection) &&
      o.connection === context.connection &&
      [o.bot, o.conversation, o.targetKey].every(bounded)
    );
  }
  function attach(o, context) {
    if (!validOwner(o, context) || !/^managed-[a-zA-Z0-9]{16}$/.test(o.stagingProfile))
      throw Error('BROWSER_SCOPE_DENIED');
    const key = ownerKey(o);
    if (context.signal.aborted) throw Error('BROWSER_CANCELLED');
    let request = pending.get(key);
    if (!request) {
      if ([...entries.values()].some((r) => ownerKey(r.lease) === key)) throw Error('BROWSER_TARGET_BUSY');
      const controller = new AbortController();
      request = { connection: o.connection, profile: o.stagingProfile, controller, waiters: 0 };
      pending.set(key, request);
      request.promise = acquire(o, controller.signal).finally(() => {
        if (pending.get(key) === request) pending.delete(key);
      });
    }
    if (request.profile !== o.stagingProfile) throw Error('BROWSER_TARGET_BUSY');
    request.waiters++;
    return new Promise((resolve, reject) => {
      const abort = () => {
        if (--request.waiters === 0) {
          if (pending.get(key) === request) pending.delete(key);
          request.controller.abort();
        }
        reject(Error('BROWSER_CANCELLED'));
      };
      context.signal.addEventListener('abort', abort, { once: true });
      request.promise.then(resolve, reject).finally(() => context.signal.removeEventListener('abort', abort));
    });
  }
  function seed(r) {
    r.seq = 0;
    r.events = [];
    for (const [sessionId, { targetId, parent, url }] of r.sessions) {
      push(
        r,
        'Target.attachedToTarget',
        { sessionId, targetInfo: { targetId, type: parent ? 'iframe' : 'page', url } },
        parent,
      );
    }
  }
  async function events(r, { subscription, cursor }, signal) {
    if (
      !Number.isSafeInteger(subscription) ||
      subscription < 1 ||
      !Number.isSafeInteger(cursor) ||
      cursor < 0 ||
      subscription < r.subscription
    )
      throw Error('STALE');
    if (subscription > r.subscription) {
      if (cursor !== 0) throw Error('STALE');
      r.subscription = subscription;
      seed(r);
    }
    if (cursor === r.seq && !r.closed) {
      if (r.wake) throw Error('STALE');
      await new Promise((resolve) => {
        const done = () => {
          clearTimeout(timer);
          signal.removeEventListener('abort', done);
          r.wake = null;
          resolve();
        };
        const timer = setTimeout(done, 1200);
        r.wake = done;
        signal.addEventListener('abort', done, { once: true });
        if (signal.aborted) done();
      });
    }
    if (r.closed) throw Error('CLOSED');
    const lost = cursor < (r.events[0]?.seq ?? 1) - 1 || cursor > r.seq || subscription !== r.subscription;
    return { lost, events: lost ? [] : r.events.filter((e) => e.seq > cursor).slice(0, 64) };
  }
  async function fileAllowed(r, p) {
    if (
      !p ||
      Object.keys(p).sort().join() !== 'files,objectId' ||
      !bounded(p.objectId) ||
      !Array.isArray(p.files) ||
      p.files.length !== 1
    )
      return false;
    const file = p.files[0];
    if (typeof file !== 'string' || !path.isAbsolute(file)) return false;
    const root = path.join(dataHome, 'project-runtime/browser-profiles', r.profile);
    const canonicalRoot = await realpath(root);
    const actual = await realpath(file);
    const relative = path.relative(canonicalRoot, actual);
    const parts = relative.split(path.sep);
    // The user's data home can itself have an OS alias (e.g. /var vs /private/var).
    // Only accept the exact staged name below either spelling of the registered root.
    return (
      parts.length === 2 &&
      /^upload-[a-zA-Z0-9]+$/.test(parts[0]) &&
      [root, canonicalRoot].some((base) => path.join(base, relative) === file) &&
      (await stat(actual)).isFile()
    );
  }
  async function command(r, sessionId, payload, signal) {
    const { method, targetId } = payload;
    let params = payload.params;
    const session = r.sessions.get(sessionId);
    if (!session || targetId !== session.targetId) throw Error('STALE');
    const settlement = fetchSettlements.has(method);
    if (settlement) {
      // The supervisor echoes the opaque ID. A reply queued before Fetch.disable
      // must never be delivered into the next interception on the same guest.
      const prefix = r.fetchEpoch + ':';
      if (typeof params?.requestId !== 'string') throw Error('UNSUPPORTED');
      if (!params.requestId.startsWith(prefix)) throw Error('PAUSED');
      params = { ...params, requestId: params.requestId.slice(prefix.length) };
    }
    const valid =
      method === 'DOM.setFileInputFiles' ? await fileAllowed(r, params) : allowedGuestCommand(method, params);
    if (!valid) throw Error('UNSUPPORTED');
    if (!current(r) || signal.aborted) throw Error('CLOSED');
    const observationOnly =
      r.phase === 'ForceReobserve' &&
      r.observation &&
      ([
        'Page.getFrameTree',
        'Accessibility.getFullAXTree',
        'DOMSnapshot.captureSnapshot',
        'Page.createIsolatedWorld',
        'Runtime.evaluate',
        'Emulation.setScriptExecutionDisabled',
        'DOM.describeNode',
        'Runtime.releaseObject',
        'DOM.resolveNode',
        'Page.getLayoutMetrics',
        'Page.captureScreenshot',
      ].includes(method) ||
        (method === 'Runtime.callFunctionOn' &&
          params.functionDeclaration.startsWith('function(s){const a=document.querySelectorAll(s);')));
    const declineAuth =
      r.phase === 'waiting_user' &&
      method === 'Fetch.continueWithAuth' &&
      params.authChallengeResponse?.response === 'CancelAuth';
    const reobserveSettlement = r.phase === 'ForceReobserve' && settlement;
    if (r.phase !== 'AgentRunning' && !observationOnly && !reobserveSettlement && !declineAuth) throw Error('PAUSED');
    if (
      method === 'Page.navigate' ||
      method.startsWith('Input.') ||
      method === 'DOM.setFileInputFiles' ||
      method === 'Page.handleJavaScriptDialog'
    )
      changed(r, 'input');
    const physical = r.wc.debugger.sendCommand(
      method,
      params,
      sessionId === r.lease.generation ? undefined : sessionId,
    );
    r.inflight.add(physical);
    if (method === 'Page.navigate') r.navigatingSessions.add(sessionId);
    try {
      const result = await physical;
      if (method === 'Emulation.setScriptExecutionDisabled') {
        if (params.value) r.scriptDisabled.add(sessionId);
        else r.scriptDisabled.delete(sessionId);
      }
      return result;
    } catch {
      throw Error('UNKNOWN');
    } finally {
      r.inflight.delete(physical);
      if (method === 'Page.navigate') r.navigatingSessions.delete(sessionId);
    }
  }
  async function drain(r) {
    if (!current(r)) throw Error('CLOSED');
    r.observation = null;
    r.phase = 'PauseAndDrain';
    publish(r.source, r.phase);
    // A navigation can be waiting for Fetch authorization when admission closes.
    // Stop the load without releasing an unchecked request, then wait for its physical reply.
    const issued = [...r.inflight];
    for (const session of r.navigatingSessions) {
      issued.push(
        r.wc.debugger.sendCommand('Page.stopLoading', {}, session === r.lease.generation ? undefined : session),
      );
    }
    const results = await Promise.allSettled(issued);
    if (!current(r) || results.some((x) => x.status === 'rejected')) throw Error('UNKNOWN');
    for (const session of r.scriptDisabled) {
      await r.wc.debugger.sendCommand(
        'Emulation.setScriptExecutionDisabled',
        { value: false },
        session === r.lease.generation ? undefined : session,
      );
    }
    r.scriptDisabled.clear();
    // Stop interception before giving network and input back to the human.
    for (const sessionId of r.sessions.keys()) {
      await r.wc.debugger.sendCommand(
        'Fetch.disable',
        {},
        sessionId === r.lease.generation ? undefined : sessionId,
      );
    }
    if (!current(r)) throw Error('CLOSED');
    r.phase = 'UserTakeover';
    publish(r.source, r.phase);
    return { settled: true };
  }
  function bound(operation) {
    return async ({ address, payload }, context) => {
      const r = entries.get(address?.lease?.generation);
      if (!r || !current(r) || !validOwner(address.lease, context) || !sameLease(r.lease, address.lease))
        return { address, error: 'CLOSED' };
      const id = Number(address.requestId);
      if (
        !Number.isSafeInteger(id) ||
        id <= 0 ||
        String(id) !== address.requestId ||
        id <= r.high - 512 ||
        r.seen.has(id)
      )
        return { address, error: 'STALE' };
      r.high = Math.max(r.high, id);
      r.seen.add(id);
      for (const old of r.seen) if (old <= r.high - 512) r.seen.delete(old);
      try {
        return { address, result: await operation(r, address.sessionId, payload, context.signal) };
      } catch (e) {
        return {
          address,
          error: ['PAUSED', 'CLOSED', 'STALE', 'UNSUPPORTED'].includes(e.message) ? e.message : 'UNKNOWN',
        };
      }
    };
  }
  return {
    handlers: {
      'host.browser.foreground': (o, ctx) => ({ owner: o, foreground: validOwner(o, ctx) && isForeground(o) }),
      'host.browser.attach': attach,
      'host.browser.events': bound((r, _id, p, signal) => events(r, p, signal)),
      'host.browser.command': bound(command),
      'host.browser.observeBegin': bound((r) => {
        if (!['AgentRunning', 'ForceReobserve'].includes(r.phase)) throw Error('PAUSED');
        r.observation = randomUUID();
        return { token: r.observation };
      }),
      'host.browser.observeEnd': bound(async (r, _id, { token, toolCallId, documentEpoch, goal }) => {
        if (!token || token !== r.observation || !['AgentRunning', 'ForceReobserve'].includes(r.phase))
          throw Error('STALE');
        if (!bounded(toolCallId) || !Number.isSafeInteger(documentEpoch) || documentEpoch < 0)
          throw Error('STALE');
        let artifactRef;
        if (goal != null) {
          if (!recordGoal || !checkObservation || goal.sensitivity !== 'D2') throw Error('UNSUPPORTED');
          const origin = new URL(r.wc.getURL()).origin;
          const permitted = await checkObservation({
            connection: r.lease.connection,
            bot: r.lease.bot,
            conversation: r.lease.conversation,
            toolCallId,
            documentEpoch,
            origin,
          });
          if (!permitted || !current(r) || r.observation !== token || origin !== new URL(r.wc.getURL()).origin)
            throw Error('STALE');
          artifactRef = recordGoal({ goal, source: r.source, generation: r.lease.generation, documentEpoch, toolCallId });
          r.goalActive = true;
        }
        r.lastObservation = { toolCallId, documentEpoch };
        r.observation = null;
        if (r.phase === 'ForceReobserve') {
          r.phase = 'AgentRunning';
          publish(r.source, r.phase);
        }
        return { observed: true, ...(artifactRef ? { artifactRef } : {}) };
      }),
      'host.browser.drain': bound(drain),
      'host.browser.unbind': bound((r) => {
        close(r);
        return { unbound: true };
      }),
    },
    disconnect(connection) {
      for (const p of pending.values()) if (p.connection === connection) p.controller.abort();
      for (const r of entries.values()) if (r.lease.connection === connection) close(r);
    },
    async acceptsDesign(row, owner) {
      const record = entries.get(row?.selection?.guestGeneration);
      return !!record?.picker && (await record.picker.accepts(row, owner));
    },
    invalidatePicks() {
      for (const entry of entries.values()) entry.picker?.invalidate();
    },
    async control(sender, { tab, action }) {
      const r = [...entries.values()].find((r) => r.source.sender === sender && r.lease.tab === tab && current(r));
      if (!r || !isForeground(r.lease) || (activeGuest && activeGuest() !== r.wc.id)) return { ok: false };
      if (action === 'status') return { ok: true, phase: r.phase };
      if (action === 'revoke' && r.phase === 'UserTakeover' && r.lastObservation && revokeObservation) {
        const observation = r.lastObservation;
        const revoked = await revokeObservation({
          connection: r.lease.connection,
          bot: r.lease.bot,
          conversation: r.lease.conversation,
          ...observation,
          origin: new URL(r.wc.getURL()).origin,
        });
        if (revoked && r.lastObservation === observation) {
          r.lastObservation = null;
          r.picker?.invalidate();
          changed(r, 'document');
        }
        return { ok: revoked, phase: r.phase };
      }
      if (action === 'pick' && r.phase === 'UserTakeover')
        return { ok: (await r.picker?.start()) === true, phase: r.phase };
      if (action === 'takeover' && ['AgentRunning', 'waiting_user'].includes(r.phase)) {
        const receipt = await drain(r);
        return { ok: receipt.settled, phase: r.phase };
      }
      if (action === 'handback' && r.phase === 'UserTakeover') {
        r.picker?.invalidate();
        r.fetchEpoch++;
        r.phase = 'ForceReobserve';
        r.observation = null;
        push(r, 'Peer.forceReobserve', {}, r.lease.generation);
        for (const id of r.sessions.keys())
          await r.wc.debugger.sendCommand(
            'Fetch.enable',
            { handleAuthRequests: true },
            id === r.lease.generation ? undefined : id,
          );
        if (!current(r)) return { ok: false };
        publish(r.source, r.phase);
        return { ok: true, phase: r.phase };
      }
      return { ok: false };
    },
  };
}

/** Class A optional L1 embedded-browser subsystem for Electron desktop shell. */
export function createDesktopEmbeddedBrowserSubsystem({
  app, BrowserWindow, WebContentsView, dialog, nativeTheme, session, shell, webContents,
  dataHome, preloadPath, rendererLocation, trustedWindowRegistry, classicCoreBridge,
  getPeerCoreClient, getPeerAgentMainWindow, getOrdinaryBrowserContents, broadcastToAllWindows,
  rebuildAppMenu, feedbackRecipientForConversation, resourceFeedbackPreparation, popupResourceFeedback,
  getLocale, getAppearance, getViewingBotWorkspaceId, getActiveConversationId, getProjectAgentDirectory,
}) {
  const partitionCache = new Map();
  async function resolvePartitionFromCore(conversationId) {
    if (typeof conversationId !== 'string' || !conversationId || conversationId.length > 200 || !classicCoreBridge.isAvailable()) return null;
    try {
      const res = await classicCoreBridge.conversationBrowserPartition(conversationId);
      if (res?.owner && res?.partition) {
        const entry = { owner: res.owner, partition: res.partition };
        partitionCache.set(conversationId, entry);
        return entry;
      }
      partitionCache.delete(conversationId);
    } catch { /* ignore */ }
    return null;
  }
  const browserOwner = (id) => (typeof id === 'string' && id && id.length <= 200 ? (partitionCache.get(id)?.owner ?? null) : null);
  const browserPartition = (id) => partitionCache.get(id)?.partition ?? null;
  function isBrowserForeground(conversationId) {
    const win = getPeerAgentMainWindow();
    const owner = browserOwner(conversationId);
    if (!owner || !win?.isVisible() || win.isMinimized()) return false;
    return owner.startsWith('@classic-')
      ? (!getViewingBotWorkspaceId() && getActiveConversationId() === conversationId)
      : getViewingBotWorkspaceId() === owner;
  }
  const activeBrowserSession = () => {
    const wc = getOrdinaryBrowserContents(getActiveWebContentsId());
    if (!wc || wc.isDestroyed()) throw Error('browser_guest_unregistered');
    return wc.session;
  };
  const browserCoreApplicationService = createBrowserCoreApplicationService({
    matchesPartition: (wc, reg) => { const p = browserPartition(reg.conversationId); return Boolean(p && wc.session === session.fromPartition(p)); },
    bindSelectionFeedback: ({ contents, getRegistration, sourceSender }) => bindBrowserSelectionFeedback({
      contents,
      getBinding: () => {
        const owned = getRegistration(), reg = owned?.registration;
        const recipient = reg ? feedbackRecipientForConversation(reg.conversationId) : null;
        return owned?.sender === sourceSender && contents.hostWebContents === sourceSender && recipient
          ? { sourceSender, recipient, conversationId: reg.conversationId, browserTabId: reg.browserTabId }
          : null;
      },
      prepare: (req) => resourceFeedbackPreparation.prepare(req),
      isZh: () => getLocale()?.startsWith('zh'),
      popup: (item) => popupResourceFeedback(BrowserWindow.fromWebContents(sourceSender), item),
      report: (notice) => { if (isUiSenderReady(sourceSender)) sourceSender.send('resource-feedback:notice', notice); },
    }),
    getActiveWebContentsId,
    registerWebContents: (reg) => (getOrdinaryBrowserContents(Number(reg?.webContentsId)) ? registerBrowserWebContents(reg) : { ok: false, error: 'invalid_web_contents_id' }),
    unregisterWebContents: unregisterBrowserWebContents,
    rebuildMenu: rebuildAppMenu,
    getBrowserSession: activeBrowserSession,
    getWebContentsById: getOrdinaryBrowserContents,
    resolveWindowFromSender: (sender) => BrowserWindow.fromWebContents(sender),
    showSaveDialog: (win, options) => dialog.showSaveDialog(win, options),
    getDownloadsPath: () => app.getPath('downloads'),
    joinPath: (...parts) => path.join(...parts),
    now: () => new Date(), writeFile, openExternal: (url) => shell.openExternal(url),
  });
  let browserWindowController = null;
  const browserPanelRevealCoordinator = createBrowserPanelRevealCoordinator({
    broadcast: broadcastToAllWindows,
    visibleGuest: (payload, sender) => {
      const win = getPeerAgentMainWindow();
      if (!win?.isVisible() || win.isMinimized() || win.webContents !== sender || !isBrowserForeground(payload.conversationId)) return null;
      return browserCoreApplicationService.visibleGuest(payload, sender);
    },
    revealNative: (req) => browserWindowController?.reveal(req),
    isBrowserReady: (id) => {
      const wc = getActiveBrowserEntry(id)?.webContentsId ? webContents.fromId(getActiveBrowserEntry(id).webContentsId) : null;
      return Boolean(wc && !wc.isDestroyed());
    },
  });
  const embeddedBrowserHost = createEmbeddedBrowserHost({
    dataHome,
    recipientFor: feedbackRecipientForConversation,
    activeGuest: getActiveWebContentsId,
    prepareFeedback: resourceFeedbackPreparation.prepare,
    revokeObservation: async (req) => (await getPeerCoreClient()?.request('browser.host.revokeObservation', req))?.revoked === true,
    checkObservation: async (req) => (await getPeerCoreClient()?.request('browser.host.checkObservation', req))?.current === true,
    isForeground: (owner) => browserOwner(owner.conversation) === owner.bot && isBrowserForeground(owner.conversation),
    ensureGuest: async (owner, signal) => {
      const resolved = browserOwner(owner.conversation) || (await resolvePartitionFromCore(owner.conversation))?.owner || null;
      if (resolved !== owner.bot) throw Error('BROWSER_OWNER_MISMATCH');
      const guest = await browserPanelRevealCoordinator.ensureBrowserReady({ conversationId: owner.conversation, requireVisible: true, signal });
      return { ...guest, bot: owner.bot };
    },
    isOwned: (source, wc) => {
      const rec = browserCoreApplicationService.getOwnedGuest(wc.id);
      return rec?.wc === wc && rec.sender === source.sender && wc.hostWebContents === source.sender
        && rec.registration.conversationId === source.conversation && rec.registration.browserTabId === source.tab
        && browserOwner(source.conversation) === source.bot;
    },
    publish: (source, phase) => { if (isUiSenderReady(source.sender)) source.sender.send('browser:control-state', { tab: source.tab, phase }); },
  });
  browserWindowController = createBrowserWindowController({
    restoreSource(sender, id, conversationId, tab) {
      const rec = browserCoreApplicationService.getOwnedGuest(id);
      if (!rec || rec.sender !== sender || rec.wc.isDestroyed() || rec.wc.isCrashed()
        || rec.registration.conversationId !== conversationId || rec.registration.browserTabId !== tab
        || !rec.registration.claimForeground || !isBrowserForeground(conversationId) || getActiveWebContentsId() != null) return;
      browserCoreApplicationService.registerWebContents({ ...rec.registration, metadataOnly: false, active: true, claimForeground: true }, sender);
    },
    getFeedbackRecipient: feedbackRecipientForConversation,
    prepareFeedback: (req) => resourceFeedbackPreparation.prepare(req),
    popupFeedback: popupResourceFeedback,
    isZh: () => getLocale()?.startsWith('zh'),
    BrowserWindow, WebContentsView, trustedWindows: trustedWindowRegistry, rendererLocation, preloadPath,
    getWebContents: getOrdinaryBrowserContents,
    getEntry: (conversationId, tabId) => (tabId ? getBrowserEntry(conversationId, tabId) : getActiveBrowserEntry(conversationId)),
    register: registerBrowserWebContents, unregister: unregisterBrowserWebContents, rebuildMenu: rebuildAppMenu,
    getOwner: (conversationId) => {
      const meta = classicCoreBridge.getCachedConversationMeta(conversationId);
      if (meta?.archivedAt) return null;
      const workspaceId = getProjectAgentDirectory().workspaceIdForConversation(conversationId);
      return (meta || workspaceId || browserOwner(conversationId)) ? { conversationId, ...(workspaceId ? { workspaceId } : {}) } : null;
    },
    canFocus: (id) => Boolean(getViewingBotWorkspaceId() && getProjectAgentDirectory().workspaceIdForConversation(id) === getViewingBotWorkspaceId()),
    getAppearance, getLocale, nativeTheme,
  });
  return {
    browserCoreApplicationService,
    browserPanelRevealCoordinator,
    embeddedBrowserHost,
    browserWindowController,
    getActiveWebContentsId,
    preparePartition: async (sender, { conversationId }) => {
      if (trustedWindowRegistry.getRole(sender) !== 'main') return { partition: null };
      return { partition: (await resolvePartitionFromCore(conversationId))?.partition ?? null };
    },
  };
}
