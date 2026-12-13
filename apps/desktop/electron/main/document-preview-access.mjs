import { randomUUID } from 'node:crypto';
import { accessSync, constants, realpathSync, statSync } from 'node:fs';
import path from 'node:path';
import { readPreviewBytes, samePreviewFile } from './document-preview-path.mjs';

const DENIED = { ok: false, status: 'scope_denied' };
const validId = value => typeof value === 'string' && /^[\w.:-]{1,256}$/u.test(value);
const validReference = value => value && validId(value.workspaceId) && typeof value.path === 'string'
  && value.path.length <= 8192 && !/[\u0000-\u001f]/u.test(value.path)
  && path.isAbsolute(value.path) && !value.path.split(/[\\/]/u).includes('..')
  && !value.relativeTo && !value.revision && (value.kind === undefined || value.kind === 'file')
  && (process.platform === 'win32' ? /^[a-z]:[\\/]/iu.test(value.path) && !value.path.slice(2).includes(':') : !value.path.startsWith('//'));

const samePolicy = (left, right) => left?.key && left.key === right?.key && left.accessLevel === right?.accessLevel;

/** Volatile, sender-owned authorization for exactly one live preview file. */
export function createDocumentPreviewAccess({ resolveScoped, currentContext, hasSource, isProtected, now = Date.now }) {
  const bySender = new WeakMap();

  function sessionFor(sender) {
    let session = bySender.get(sender);
    if (!session) {
      session = { generation: 0, records: new Map() };
      bySender.set(sender, session);
      const invalidate = () => revoke(sender);
      sender.on?.('did-start-navigation', details => {
        if (details?.isMainFrame && !details.isSameDocument) invalidate();
      });
      sender.on?.('render-process-gone', invalidate);
    }
    return session;
  }

  function inspect(locator, taskRoot) {
    try {
      if (isProtected(locator, taskRoot)) return { ok: false, status: 'sensitive_path' };
      const target = realpathSync(locator);
      if (isProtected(target, taskRoot)) return { ok: false, status: 'sensitive_path' };
      const identity = statSync(target);
      if (!identity.isFile()) return { ok: false, status: 'not_file' };
      accessSync(target, constants.R_OK);
      return { ok: true, target, identity };
    } catch (error) {
      return { ok: false, status: ['ENOENT', 'ENOTDIR'].includes(error?.code) ? 'not_found'
        : ['EACCES', 'EPERM'].includes(error?.code) ? 'permission_denied' : 'invalid_path' };
    }
  }

  function remember(records, entry, approved) {
    for (const [token, prior] of records) if (prior.expires <= now()) records.delete(token);
    if (records.size >= 128) records.delete(records.keys().next().value);
    const token = randomUUID();
    records.set(token, { ...entry, approved, expires: now() + (approved ? Infinity : 5 * 60_000) });
    return approved
      ? { ok: true, status: 'allowed', token, path: entry.file.target, source: entry.source }
      : { ok: false, status: 'scope_denied', canRequestSingleFilePreview: true, challenge: token, path: entry.file.target };
  }

  async function request(sender, input) {
    if (!sender || !input || !validReference(input.reference) || !validId(input.conversationId)
      || input.messageId !== undefined && !validId(input.messageId)
      || input.evidenceRef !== undefined && (typeof input.evidenceRef !== 'string' || input.evidenceRef.length > 1024)) return DENIED;
    const { reference, conversationId, messageId, evidenceRef, challenge } = input;
    const session = sessionFor(sender);
    const { records, generation } = session;
    const context = await currentContext(reference, conversationId);
    if (!context || generation !== session.generation) return DENIED;

    if (challenge !== undefined) {
      const entry = records.get(challenge);
      if (!entry || entry.approved || entry.expires <= now() || entry.workspaceId !== reference.workspaceId
        || entry.conversationId !== conversationId || entry.locator !== reference.path || !samePolicy(entry.context, context)) return DENIED;
      records.delete(challenge);
      const file = inspect(entry.locator, context.taskRoot);
      if (!file.ok) return file;
      if (file.target !== entry.file.target || !samePreviewFile(file.identity, entry.file.identity)) return { ok: false, status: 'source_changed' };
      return remember(records, { ...entry, file }, true);
    }

    const scoped = await resolveScoped(context.task ? { ...reference, task: context.task } : reference);
    if (scoped.ok && !context.taskFromPath) return { ok: true, status: 'scoped' };
    const mayPreviewOutside = scoped.status === 'scope_denied' && scoped.error !== 'symlink_escape'
      || context.task && scoped.status === 'workspace_unavailable';
    if (!scoped.ok && !mayPreviewOutside) return { ok: false, status: scoped.status };
    const file = inspect(reference.path, context.taskRoot);
    if (!file.ok) return file;
    const source = context.taskFromPath && scoped.ok ? 'worktree' : await hasSource({ reference, messageId, evidenceRef, context, target: file.target });
    if (!samePolicy(context, await currentContext(reference, conversationId)) || generation !== session.generation) return DENIED;
    return remember(records, { workspaceId: reference.workspaceId, conversationId, reference, locator: reference.path, file,
      context, source: source || 'external' }, source === 'worktree' || context.accessLevel === 'full_local');
  }

  async function resolve(sender, reference, token) {
    const records = sender && bySender.get(sender)?.records;
    const entry = typeof token === 'string' && records?.get(token);
    if (!entry?.approved || entry.expires <= now() || !validReference(reference)
      || entry.workspaceId !== reference.workspaceId || (reference.path !== entry.locator && reference.path !== entry.file.target)) return DENIED;
    const context = await currentContext(entry.reference, entry.conversationId);
    if (!samePolicy(entry.context, context) || records.get(token) !== entry) return DENIED;
    const file = inspect(entry.locator, context.taskRoot);
    if (!file.ok) return file;
    if (file.target !== entry.file.target || !samePreviewFile(file.identity, entry.file.identity)) return { ok: false, status: 'source_changed' };
    return { ok: true, target: file.target, root: path.dirname(file.target), previewSource: entry.source,
      readBytes: limit => readPreviewBytes(file.target, file.identity, limit) };
  }

  function revoke(sender) {
    const session = bySender.get(sender);
    if (session) { session.generation++; session.records.clear(); }
  }
  return { request, resolve, revoke };
}
