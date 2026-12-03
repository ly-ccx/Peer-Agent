import { randomUUID } from 'node:crypto';

const DEFAULT_TIMEOUT_MS = 8_000;
const DEFAULT_RETRY_INTERVAL_MS = 250;

/**
 * Main-owned request/ack bridge for revealing a conversation-bound Browser workbench.
 * The renderer owns visible Workbench state, while the main-process browser registry is
 * the source of truth for whether the requested conversation is actually controllable.
 */
export function createBrowserPanelRevealCoordinator({
  broadcast,
  revealNative = () => null,
  isBrowserReady = () => true,
  visibleGuest,
  timeoutMs = DEFAULT_TIMEOUT_MS,
  retryIntervalMs = DEFAULT_RETRY_INTERVAL_MS,
} = {}) {
  if (typeof broadcast !== 'function') throw new TypeError('broadcast must be a function');
  if (typeof isBrowserReady !== 'function') throw new TypeError('isBrowserReady must be a function');
  const pending = new Map();
  const pendingByConversation = new Map();

  function join(request, signal) {
    if (!signal) {
      request.hasUncancelledCaller = true;
      return request.promise;
    }
    request.waiters++;
    return new Promise((resolve, reject) => {
      const abort = () => {
        if (!pending.has(request.requestId)) return;
        if (--request.waiters === 0 && !request.hasUncancelledCaller) {
          request.clear();
          request.reject(Error('BROWSER_CANCELLED'));
        }
        reject(Error('BROWSER_CANCELLED'));
      };
      signal.addEventListener('abort', abort, { once: true });
      request.promise.then(resolve, reject).finally(() => signal.removeEventListener('abort', abort));
    });
  }

  function ensureBrowserReady({ conversationId, focus = true, requireVisible = false, signal, timeoutMs: requestTimeoutMs } = {}) {
    if (signal?.aborted) return Promise.reject(Error("BROWSER_CANCELLED"));
    if (requireVisible && !visibleGuest) return Promise.reject(Error("BROWSER_HOST_UNAVAILABLE"));
    if (typeof conversationId !== 'string' || !conversationId.trim()) {
      return Promise.reject(new Error('conversationId is required'));
    }
    try { const native = !requireVisible && revealNative({ conversationId, focus }); if (native) return Promise.resolve(native); }
    catch (error) { return Promise.reject(error); }
    const key = JSON.stringify([conversationId, requireVisible]);
    const existing = pendingByConversation.get(key);
    if (existing) return join(existing, signal);
    const requestId = randomUUID();
    const effectiveTimeout = Math.max(100, Number(requestTimeoutMs) || timeoutMs);
    let resolveRequest;
    let rejectRequest;
    const promise = new Promise((resolve, reject) => {
      resolveRequest = resolve;
      rejectRequest = reject;
    });
    const request = {
      requestId,
      conversationId,
      focus: focus !== false,
      requireVisible,
      accepted: false,
      acceptedPayload: null,
      resolve: resolveRequest,
      reject: rejectRequest,
      timeoutTimer: null,
      retryTimer: null,
      promise,
      hasUncancelledCaller: false,
      waiters: 0,
    };

    const clearRequest = () => {
      clearTimeout(request.timeoutTimer);
      clearInterval(request.retryTimer);
      pending.delete(requestId);
      if (pendingByConversation.get(key) === request) pendingByConversation.delete(key);
    };

    const finishIfReady = () => {
      if (requireVisible) {
        let guest;
        try {
          guest = request.accepted && visibleGuest(request.acceptedPayload, request.sender);
        } catch {
          clearRequest();
          request.reject(Error('BROWSER_GUEST_UNREGISTERED'));
          return true;
        }
        if (!guest) return false;
        clearRequest(); request.resolve(guest); return true;
      }
      try { const native = revealNative({ conversationId, focus: request.focus });
        if (native) { clearRequest(); request.resolve(native); return true; }
      } catch (error) { clearRequest(); request.reject(error); return true; }
      if (!request.accepted || !isBrowserReady(conversationId)) return false;
      clearRequest();
      const payload = request.acceptedPayload || {};
      request.resolve({
        status: payload.status || 'opened',
        sessionId: payload.sessionId || null,
        focused: payload.focused !== false,
      });
      return true;
    };
    const sendReveal = () => {
      if (finishIfReady()) return;
      try {
        broadcast('browser:panel-reveal-request', {
          requestId,
          conversationId,
          focus: request.focus,
          sessionPolicy: 'reuse-or-create',
          ...(requireVisible ? { requireVisible: true } : {}),
        });
      } catch {
        clearRequest();
        request.reject(Error('BROWSER_HOST_UNAVAILABLE'));
      }
    };

    request.timeoutTimer = setTimeout(() => {
      clearRequest();
      rejectRequest(new Error(requireVisible ? 'BROWSER_GUEST_UNREGISTERED' : 'Timed out while opening the Browser workspace'));
    }, effectiveTimeout);
    request.retryTimer = setInterval(sendReveal, Math.max(25, Number(retryIntervalMs) || DEFAULT_RETRY_INTERVAL_MS));
    request.finishIfReady = finishIfReady;
    request.clear = clearRequest;
    pending.set(requestId, request);
    pendingByConversation.set(key, request);
    const caller = join(request, signal);
    sendReveal();
    return caller;
  }

  function acknowledge(payload = {}, sender) {
    const requestId = typeof payload.requestId === 'string' ? payload.requestId : '';
    const request = pending.get(requestId);
    if (!request) return false;
    if (payload.conversationId !== request.conversationId) return false;
    if (payload.ok === false) {
      request.clear();
      request.reject(new Error(payload.error || 'Renderer could not open the Browser workspace'));
      return true;
    }
    if (request.requireVisible && payload.visible !== true) return false;
    request.sender = sender;
    request.accepted = true;
    request.acceptedPayload = payload;
    request.finishIfReady();
    return true;
  }

  function dispose() {
    for (const request of pending.values()) {
      request.clear();
      request.reject(new Error('Browser workspace reveal service stopped'));
    }
    pending.clear();
    pendingByConversation.clear();
  }

  return Object.freeze({ ensureBrowserReady, acknowledge, dispose });
}
