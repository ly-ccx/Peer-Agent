import { randomUUID } from 'node:crypto';
import { normalizeResourceFeedback, normalizeBrowserWindowUrl, RESOURCE_FEEDBACK_EXCERPT_LIMIT } from '@peer-agent/protocol';
const equal = (a, b) => JSON.stringify(a) === JSON.stringify(b);
/** Reads only Electron's user context-menu selection facts. Never executes page JavaScript. */
export function bindBrowserSelectionFeedback({ contents, getBinding, prepare, popup, report = () => {}, isZh = () => false, createId = randomUUID }) {
  let disposed = false, topDocument = createId(), lastAttempt = null;
  const frames = new Map();
  const frameKey = frame => { try { return frame && !frame.detached ? `${frame.processId}:${frame.routingId}:${frame.frameToken}` : null; } catch { return null; } };
  const navigation = details => {
    if (details?.isMainFrame) { topDocument = createId(); frames.clear(); }
    const key = frameKey(details?.frame);
    if (key) { frames.delete(key); frames.set(key, createId()); }
    else { topDocument = createId(); frames.clear(); }
    while (frames.size > 256) frames.delete(frames.keys().next().value);
  };
  const onMenu = (event, params) => {
    if (disposed || typeof params?.selectionText !== 'string' || !params.selectionText.trim()) return;
    let binding, pageUrl, frame, url;
    try {
      binding = getBinding(); if (!binding?.sourceSender || !binding.recipient) return;
      pageUrl = normalizeBrowserWindowUrl(contents.getURL()); frame = params.frame;
      url = normalizeBrowserWindowUrl(frame?.url || params.frameURL || params.pageURL || pageUrl);
    } catch { return; }
    const key = frameKey(frame);
    const enabled = !!pageUrl && !!url && !!key && params.selectionText.length <= RESOURCE_FEEDBACK_EXCERPT_LIMIT;
    const zh = isZh();
    if (key && !frames.has(key)) { frames.set(key, createId()); while (frames.size > 256) frames.delete(frames.keys().next().value); }
    const generation = key ? frames.get(key) : null, epoch = topDocument, excerpt = params.selectionText;
    const identity = binding.identity ?? { viewId: `browser-${contents.id}`, windowId: `main-${binding.sourceSender.id}`, generation };
    const current = () => {
      try {
        const now = getBinding();
        return !disposed && !contents.isDestroyed() && now?.sourceSender === binding.sourceSender
          && equal(now.recipient, binding.recipient) && equal(now.identity, binding.identity)
          && now.browserTabId === binding.browserTabId && now.conversationId === binding.conversationId
          && topDocument === epoch && frames.get(key) === generation && params.frame === frame && frameKey(frame) === key
          && normalizeBrowserWindowUrl(contents.getURL()) === pageUrl && normalizeBrowserWindowUrl(frame.url) === url;
      } catch { return false; }
    };
    event.preventDefault?.();
    popup({ label: enabled ? (zh ? '针对这段提问' : 'Ask about this selection')
      : params.selectionText.length > RESOURCE_FEEDBACK_EXCERPT_LIMIT ? (zh ? '选区过大，请缩小到 8192 字符以内' : 'Select at most 8192 characters')
        : (zh ? '此页面选区暂不支持引用' : 'Selection references are unavailable for this page'), enabled,
      onClick: async () => {
        const notice = value => report({ webContentsId: contents.id, conversationId: binding.conversationId, browserTabId: binding.browserTabId, ...value });
        if (!enabled || !current()) { notice({ phase: 'failed', code: 'SOURCE_CHANGED' }); return; }
        const seed = { recipient: { ...binding.recipient }, resource: { kind: 'web', url, ...(url !== pageUrl ? { pageUrl } : {}), conversationId: binding.conversationId, browserTabId: binding.browserTabId },
          version: { kind: 'web-document', documentId: generation }, excerpt, selection: { kind: 'discussion' } };
        const materialKey = JSON.stringify(seed);
        if (!lastAttempt || lastAttempt.key !== materialKey) {
          const feedback = normalizeResourceFeedback({ ...seed, id: createId(), capturedAt: new Date().toISOString() });
          if (!feedback) { notice({ phase: 'failed', code: 'INVALID_RESOURCE_FEEDBACK' }); return; }
          lastAttempt = { key: materialKey, feedback };
        }
        notice({ phase: 'preparing' });
        try {
          const result = await prepare({ sourceSender: binding.sourceSender, identity, feedback: lastAttempt.feedback, isCurrent: current });
          if (!disposed) notice(result.ok ? { phase: 'prepared' } : { phase: result.code === 'DRAFT_PREPARATION_UNCONFIRMED' ? 'unconfirmed' : 'failed', code: result.code });
        } catch { if (!disposed) notice({ phase: 'unconfirmed', code: 'DRAFT_PREPARATION_UNCONFIRMED' }); }
      }, params });
  };
  contents.on('context-menu', onMenu); contents.on('did-start-navigation', navigation);
  let remove;
  remove = () => { if (disposed) return; disposed = true; frames.clear(); lastAttempt = null;
    contents.removeListener('context-menu', onMenu); contents.removeListener('did-start-navigation', navigation); contents.removeListener('destroyed', remove); };
  contents.once('destroyed', remove); return remove;
}

/** Chromium's inspect overlay consumes the click. DOM ids stay within Main. */
export function createDesignPicker({ contents, binding, stillOwned, checkObservation, prepare, notice }) {
  const debug = contents.debugger;
  let active = null;
  let documentId = randomUUID();
  const picks = new Map();
  const invalidate = () => {
    documentId = randomUUID();
    picks.clear();
    const previous = active;
    active = null;
    if (previous && debug.isAttached()) void debug.sendCommand('Overlay.setInspectMode', { mode: 'none', highlightConfig: {} }).catch(() => {});
  };
  contents.on('did-start-navigation', invalidate);
  const valid = async snapshot => {
    const current = () => stillOwned() && documentId === snapshot.documentId
      && JSON.stringify(binding()) === JSON.stringify(snapshot.binding);
    return current() && await checkObservation(snapshot.binding) && current();
  };
  async function inspect({ backendNodeId }, session) {
    const snapshot = active;
    if (!snapshot || snapshot.busy || session) return;
    snapshot.busy = true;
    try {
      if (!Number.isSafeInteger(backendNodeId) || !await valid(snapshot)) throw Error('SOURCE_CHANGED');
      const frame = (await debug.sendCommand('Page.getFrameTree')).frameTree.frame;
      const ax = await debug.sendCommand('Accessibility.getPartialAXTree', { backendNodeId, fetchRelatives: false });
      const role = ax.nodes.find(n => n.backendDOMNodeId === backendNodeId && !n.ignored)?.role?.value;
      if (!['button','link','heading','paragraph','image','region','list','listitem','navigation','article','table','cell','label'].includes(role)) throw Error('SELECTION_UNAVAILABLE');
      const quad = (await debug.sendCommand('DOM.getBoxModel', { backendNodeId })).model.border;
      const viewport = (await debug.sendCommand('Page.getLayoutMetrics')).cssVisualViewport;
      const x = Math.max(0, Math.ceil(Math.min(quad[0],quad[2],quad[4],quad[6])));
      const y = Math.max(0, Math.ceil(Math.min(quad[1],quad[3],quad[5],quad[7])));
      const width = Math.min(viewport.clientWidth, Math.floor(Math.max(quad[0],quad[2],quad[4],quad[6]))) - x;
      const height = Math.min(viewport.clientHeight, Math.floor(Math.max(quad[1],quad[3],quad[5],quad[7]))) - y;
      if (![width,height].every(n => Number.isSafeInteger(n) && n > 0)) throw Error('SELECTION_UNAVAILABLE');
      const hit = await debug.sendCommand('DOM.getNodeForLocation', { x: x + Math.floor(width/2), y: y + Math.floor(height/2) });
      if (hit.frameId !== frame.id || hit.backendNodeId !== backendNodeId || new URL(frame.url).origin !== snapshot.binding.origin) throw Error('SOURCE_CHANGED');
      if (active !== snapshot || !await valid(snapshot)) throw Error('SOURCE_CHANGED');
      // Hide inspect highlights before sampling. Crop while the document and ownership are still pinned.
      await debug.sendCommand('Overlay.setInspectMode', { mode: 'none', highlightConfig: {} });
      const zoom = contents.getZoomFactor();
      const sample = await contents.capturePage({ x: Math.round(x*zoom), y: Math.round(y*zoom),
        width: Math.max(1,Math.round(width*zoom)), height: Math.max(1,Math.round(height*zoom)) });
      const bitmap = sample.resize({ width: 4, height: 3, quality: 'good' }).toBitmap({ scaleFactor: 1 });
      if (bitmap.length !== 48 || active !== snapshot || !await valid(snapshot)) throw Error('SOURCE_CHANGED');
      const crop = Array.from({length:12}, (_,i) => Math.min(3,Math.floor((bitmap[i*4]*0.0722 + bitmap[i*4+1]*0.7152 + bitmap[i*4+2]*0.2126)/64)));
      const { recipient, conversation, tab, origin, generation } = snapshot.binding;
      const feedback = normalizeResourceFeedback({ id: randomUUID(), recipient, capturedAt: new Date().toISOString(),
        resource: {kind:'web', url:origin+'/', conversationId:conversation, browserTabId:tab},
        version: {kind:'web-document', documentId:snapshot.documentId}, excerpt:role,
        selection:{kind:'design',source:'external_untrusted',owner:recipient.workspaceId,sourceConversation:conversation,
          target:tab,guestGeneration:generation,documentId:snapshot.documentId,role,rect:[x,y,width,height],crop} });
      if (!feedback) throw Error('SELECTION_UNAVAILABLE');
      const receipt = await prepare(feedback, () => valid(snapshot));
      if (!receipt.ok || !await valid(snapshot)) throw Error('SOURCE_CHANGED');
      picks.set(feedback.id, {feedback, snapshot});
      while (picks.size > 8) picks.delete(picks.keys().next().value);
      notice('prepared');
    } catch { notice('failed'); } finally {
      if (active === snapshot) {
        active = null;
        await debug.sendCommand('Overlay.setInspectMode', { mode: 'none', highlightConfig: {} }).catch(() => {});
      }
    }
  }
  return {
    inspect, invalidate,
    async start() {
      const source = binding();
      if (!source || !source.recipient || active) return false;
      const snapshot = {binding:source, documentId};
      active = snapshot;
      try {
        if (!await valid(snapshot)) throw Error('SOURCE_CHANGED');
        await debug.sendCommand('DOM.enable');
        await debug.sendCommand('Overlay.enable');
        if (active !== snapshot || !await valid(snapshot)) throw Error('SOURCE_CHANGED');
        await debug.sendCommand('Overlay.setInspectMode', {mode:'searchForNode',highlightConfig:{showInfo:false,contentColor:{r:80,g:148,b:200,a:0.25}}});
        if (active !== snapshot) throw Error('SOURCE_CHANGED');
        return true;
      } catch { if (snapshot === active) invalidate(); return false; }
    },
    async accepts(row, owner) {
      const pick = picks.get(row.id);
      return !!pick && owner === pick.feedback.recipient.workspaceId && JSON.stringify(normalizeResourceFeedback(row)) === JSON.stringify(pick.feedback) && await valid(pick.snapshot);
    },
    dispose() { invalidate(); contents.removeListener('did-start-navigation', invalidate); },
  };
}
