/** Appshot attachments keep the full artifact on disk and inline only a thumbnail. */
/**
 * Build the user-side message carrying the appshot attachment.
 * @param {import('@peer-agent/protocol').AppshotPayload} payload
 * @param {{ thumbnailDataUrl?: string }} [options]
 */
export function buildAppshotMessage(payload, options = {}) {
  const { source, visual } = payload;
  return {
    id: `appshot-${payload.appshotId}`,
    role: 'user',
    content: '',
    attachments: [{
      id: `att-${payload.appshotId}`,
      name: `Appshot — ${source.appName}`,
      mimeType: visual.mimeType,
      size: visual.byteSize,
      kind: 'image',
      // ADR 59: full image via artifactRef; only a small thumbnail may inline.
      artifactRef: visual.artifactRef,
      filePath: visual.filePath,
      dataUrl: options.thumbnailDataUrl,
      appshot: {
        appshotId: payload.appshotId,
        capturedAt: payload.capturedAt,
        appName: source.appName,
        bundleId: source.bundleId,
        width: visual.width,
        height: visual.height,
        textMode: payload.text?.mode ?? 'none',
      },
    }],
    createdAt: payload.capturedAt,
  };
}

const INPUT_ID = /^[A-Za-z0-9][A-Za-z0-9_.:-]{0,127}$/;

export function pickAppshotBot(bots) {
  const list = (Array.isArray(bots) ? bots : [])
    .filter((bot) => bot && typeof bot.workspaceId === 'string' && bot.workspaceId && bot.status !== 'archived');
  list.sort((left, right) => String(right.lastActiveAt || right.updatedAt || '').localeCompare(
    String(left.lastActiveAt || left.updatedAt || ''),
  ));
  return list[0] || null;
}

export function buildAppshotSubmission(payload, workspaceId, options = {}) {
  const raw = `appshot-${String(payload?.appshotId || '').trim()}`.replace(/[^A-Za-z0-9_.:-]/g, '').slice(0, 128);
  const inputId = INPUT_ID.test(raw) ? raw : 'appshot';
  const ref = typeof payload?.visual?.artifactRef === 'string' ? payload.visual.artifactRef.trim() : '';
  const message = buildAppshotMessage(payload, options);
  return {
    workspaceId,
    inputId,
    surface: 'desktop',
    text: `Appshot — ${payload?.source?.appName || 'window'}`,
    attachmentRefs: ref ? [ref] : [],
    attachments: message.attachments,
  };
}

/** Hotkey result after delivery. A failed bot delivery must not look like success. */
export function completeAppshotHotkey(source, result, delivery, notify, log) {
  if (!delivery || delivery.ok === false) {
    const code = delivery?.code || 'NO_BOT';
    if (typeof notify === 'function') notify(source, { ok: false, code });
    return { ok: false, code, delivery };
  }
  if (typeof log === 'function') {
    log(`[appshot] delivered ${delivery.workspaceId || ''}`.trim());
  }
  if (typeof notify === 'function') {
    notify(source, { ok: true, appName: result?.payload?.source?.appName, delivery });
  }
  return { ...result, delivery };
}

/** Submit an appshot artifact to the most recently active bot. */
export function deliverAppshot({ payload, options, listBots, submitInput }) {
  const bot = pickAppshotBot(typeof listBots === 'function' ? listBots() : []);
  if (!bot || typeof submitInput !== 'function') return { ok: false, code: 'NO_BOT' };
  const submission = buildAppshotSubmission(payload, bot.workspaceId, options);
  const saved = submitInput(submission);
  if (saved && saved.ok === false) return { ok: false, code: 'NO_BOT' };
  return {
    ok: true,
    workspaceId: bot.workspaceId,
    conversationId: null,
    created: false,
    messageId: null,
    inputId: saved?.inputId || submission.inputId,
    attachmentRefs: submission.attachmentRefs,
  };
}
