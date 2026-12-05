import { normalizeProjectInputRuntimeOverride, normalizeResourceFeedbackList, restoreResourceFeedbackTransport } from '@peer-agent/protocol';
import { createHash, randomUUID } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, renameSync, rmSync, statSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { pathOf } from '../data-store.mjs';
import { INPUT_ATTACHMENT_LIMIT, normalizeUserUpload } from './input-attachments.mjs';

const ID = /^[A-Za-z0-9][A-Za-z0-9_.:-]{0,127}$/;
const SURFACES = new Set(['desktop', 'quick_chat', 'tui']);
const MAX_PENDING = 32;
const empty = () => ({ schemaVersion: 1, revision: 0, draft: { text: '', quote: null, attachmentIds: [] }, pending: [], uploads: {} });
function runtimeOverrideFields(value) {
  const runtimeOverride = normalizeProjectInputRuntimeOverride(value);
  return runtimeOverride ? { runtimeOverride } : {};
}
function feedback(value, workspaceId, validateInteractiveFeedback) {
  const rows = normalizeResourceFeedbackList(value);
  if (!rows || workspaceId && rows.some(row => row.recipient.workspaceId !== workspaceId)) throw Error('INVALID_DRAFT');
  for (const row of rows) if (row.resource.kind === 'interactive' && validateInteractiveFeedback?.(row, workspaceId) !== true) throw Error('INVALID_DRAFT');
  return rows.length ? { resourceFeedback: rows } : {};
}
const record = value => value && typeof value === 'object' && !Array.isArray(value);
function text(value, limit = 100_000) {
  if (typeof value !== 'string' || value.length > limit) throw Error('INVALID_DRAFT');
  return value;
}
function atomic(file, value) {
  mkdirSync(path.dirname(file), { recursive: true });
  const tmp = `${file}.${randomUUID()}.tmp`;
  try { writeFileSync(tmp, JSON.stringify(value), { mode: 0o600 }); renameSync(tmp, file); }
  finally { rmSync(tmp, { force: true }); }
}

/** Device-local recoverable intent. This store never submits to, or wakes, a runner.
 * @param {{ rootDir?: string | null, validateInteractiveFeedback?: (row: import('@peer-agent/protocol').ResourceFeedback, workspaceId: string) => boolean }} [options]
 */
export function createProjectInputDraftStore({ rootDir = null, validateInteractiveFeedback } = {}) {
  function location(request) {
    if (!ID.test(request?.workspaceId || '') || !SURFACES.has(request?.surface)) throw Error('INVALID_DRAFT');
    const root = path.join(rootDir || pathOf('projectRuntime'), request.workspaceId);
    return { root, file: path.join(root, 'input-drafts', `${request.surface}.json`) };
  }
  function load(file) {
    let info;
    try { info = statSync(file); }
    catch (error) { if (error?.code === 'ENOENT') return empty(); throw error; }
    if (!info.isFile() || info.size > 64 * 1024 * 1024) throw Error('DRAFT_UNAVAILABLE');
    const saved = JSON.parse(readFileSync(file, 'utf8'));
    if (![1, 2, 3].includes(saved?.schemaVersion) || !Number.isSafeInteger(saved.revision) || saved.revision < 0
      || !record(saved.draft) || !Array.isArray(saved.pending) || saved.pending.length > MAX_PENDING || !record(saved.uploads)
      || Object.values(saved.uploads).some(value => !/^[a-f0-9]{64}$/.test(value))) throw Error('DRAFT_UNAVAILABLE');
    const known = (value, fields) => record(value) && Object.keys(value).every(key => fields.includes(key));
    if (!known(saved, ['schemaVersion', 'revision', 'draft', 'pending', 'uploads']) || !known(saved.draft, ['text', 'quote', 'resourceFeedback', 'taskRefs', 'attachmentIds', 'runtimeOverride'])
      || saved.pending.some(item => !known(item, ['inputId', 'text', 'createdAt', 'resourceFeedback', 'taskRefs', 'quoteRefs', 'answerTo', 'attachmentIds', 'runtimeOverride']))) throw Error('DRAFT_UNAVAILABLE');
    if (saved.schemaVersion < 3 && [saved.draft, ...saved.pending].some(item => item.resourceFeedback?.some?.(row => row?.resource?.kind === 'interactive'))) throw Error('DRAFT_UNAVAILABLE');
    for (const item of [saved.draft, ...saved.pending]) normalizeProjectInputRuntimeOverride(item.runtimeOverride);
    return saved;
  }
  /** @param {import('@peer-agent/protocol').ProjectInputDraftReadRequest} request
   * @returns {import('@peer-agent/protocol').ProjectInputDraftReadResult} */
  function read(request, verifyBlobs = false) {
    try {
      const { root, file } = location(request), saved = load(file);
      const hydrated = new Map();
      const hydrate = ids => {
        if (!Array.isArray(ids) || ids.length > INPUT_ATTACHMENT_LIMIT) throw Error('DRAFT_UNAVAILABLE');
        return ids.map(id => {
          const digest = saved.uploads[id];
          if (!/^[a-f0-9]{64}$/.test(digest || '')) throw Error('DRAFT_UNAVAILABLE');
          if (hydrated.has(id)) return hydrated.get(id);
          const blob = path.join(root, 'input-draft-blobs', `${digest}.json`);
          if (verifyBlobs && statSync(blob).size > 64 * 1024 * 1024) throw Error('DRAFT_UNAVAILABLE');
          const body = readFileSync(blob, 'utf8');
          if (verifyBlobs && createHash('sha256').update(body).digest('hex') !== digest) throw Error('DRAFT_UNAVAILABLE');
          const item = normalizeUserUpload(JSON.parse(body));
          if (item.id !== id) throw Error('DRAFT_UNAVAILABLE');
          hydrated.set(id, item);
          return item;
        });
      };
      const draft = { text: text(saved.draft.text), quote: quote(saved.draft.quote), ...feedback(saved.draft.resourceFeedback, request.workspaceId, validateInteractiveFeedback), ...taskRefs(saved.draft.taskRefs), ...runtimeOverrideFields(saved.draft.runtimeOverride), attachments: hydrate(saved.draft.attachmentIds) };
      if (saved.pending.length > MAX_PENDING) throw Error('DRAFT_UNAVAILABLE');
      const pending = saved.pending.map(item => ({ ...envelope(item, request.workspaceId, validateInteractiveFeedback), attachments: hydrate(item.attachmentIds) }));
      if (Buffer.byteLength(JSON.stringify([draft.resourceFeedback ?? [], ...pending.map(item => item.resourceFeedback ?? [])])) > 1024 * 1024) throw Error('DRAFT_UNAVAILABLE');
      return { ok: true, snapshot: { revision: saved.revision, draft, pending } };
    } catch (error) { return { ok: false, code: error?.message === 'INVALID_DRAFT' ? 'INVALID_DRAFT' : 'DRAFT_UNAVAILABLE' }; }
  }
  function acquireLock(file, recover) {
    mkdirSync(path.dirname(file), { recursive: true });
    const lock = `${file}.lock`;
    try { mkdirSync(lock); }
    catch (error) {
      if (error?.code !== 'EEXIST') throw error;
      if (!recover) return null;
      let dead = false;
      try {
        const owner = JSON.parse(readFileSync(path.join(lock, 'owner.json'), 'utf8'));
        if (Number.isInteger(owner.pid) && owner.pid > 0) {
          try { process.kill(owner.pid, 0); } catch (error) { dead = error?.code === 'ESRCH'; }
        }
      } catch { try { dead = Date.now() - statSync(lock).mtimeMs > 10_000; } catch {} }
      if (!dead) return null;
      rmSync(lock, { recursive: true, force: true });
      try { mkdirSync(lock); } catch (error) { if (error?.code === 'EEXIST') return null; throw error; }
    }
    const release = () => rmSync(lock, { recursive: true, force: true });
    try {
      writeFileSync(path.join(lock, 'owner.json'), JSON.stringify({ pid: process.pid }));
      const { dev, ino } = statSync(lock, { bigint: true });
      const current = () => {
        try {
          const actual = statSync(lock, { bigint: true });
          return actual.dev === dev && actual.ino === ino;
        } catch { return false; }
      };
      return { current, release: () => { if (current()) release(); } };
    } catch (error) { release(); throw error; }
  }
  /** @param {import('@peer-agent/protocol').ProjectInputDraftWriteRequest} request
   * @returns {import('@peer-agent/protocol').ProjectInputDraftWriteResult} */
  function write(request) {
    let lock;
    try {
      const { root, file } = location(request);
      if (!Number.isSafeInteger(request.revision) || request.revision < 0) throw Error('INVALID_DRAFT');
      lock = acquireLock(file, true);
      if (!lock) return { ok: false, code: 'DRAFT_BUSY' };
      const before = load(file);
      if (before.revision !== request.revision) return { ok: false, code: 'DRAFT_CONFLICT' };
      for (const item of [before.draft, ...before.pending]) feedback(item.resourceFeedback, request.workspaceId, validateInteractiveFeedback);
      const uploads = Object.assign(Object.create(null), before.uploads);
      if (!Array.isArray(request.uploads) || request.uploads.length > INPUT_ATTACHMENT_LIMIT * (MAX_PENDING + 1)) throw Error('INVALID_DRAFT');
      for (const raw of request.uploads) {
        const upload = normalizeUserUpload(raw), body = JSON.stringify(upload);
        const digest = createHash('sha256').update(body).digest('hex');
        // An attachment ID is stable within a recovery record. Do not reinterpret old envelopes.
        if (uploads[upload.id] && uploads[upload.id] !== digest) throw Error('DRAFT_ATTACHMENT_CONFLICT');
        const blob = path.join(root, 'input-draft-blobs', `${digest}.json`);
        if (!existsSync(blob)) atomic(blob, upload);
        uploads[upload.id] = digest;
      }
      const refs = values => {
        if (!Array.isArray(values) || values.length > INPUT_ATTACHMENT_LIMIT || new Set(values).size !== values.length
          || values.some(id => typeof id !== 'string' || !uploads[id])) throw Error('INVALID_DRAFT');
        return [...values];
      };
      const draft = { text: text(request.draft?.text), quote: quote(request.draft?.quote), ...feedback(request.draft?.resourceFeedback, request.workspaceId, validateInteractiveFeedback), ...taskRefs(request.draft?.taskRefs), ...runtimeOverrideFields(request.draft?.runtimeOverride), attachmentIds: refs(request.draft?.attachmentIds) };
      if (!Array.isArray(request.pending) || request.pending.length > MAX_PENDING) throw Error('DRAFT_LIMIT');
      const pending = request.pending.map(item => ({ ...envelope(item, request.workspaceId, validateInteractiveFeedback), attachmentIds: refs(item.attachmentIds) }));
      if (new Set(pending.map(item => item.inputId)).size !== pending.length) throw Error('INVALID_DRAFT');
      const used = new Set([...draft.attachmentIds, ...pending.flatMap(item => item.attachmentIds)]);
      if ([...used].reduce((bytes, id) => bytes + statSync(path.join(root, 'input-draft-blobs', `${uploads[id]}.json`)).size, 0) > 2 * 1024 * 1024 * 1024) throw Error('DRAFT_LIMIT');
      const feedbackBytes = Buffer.byteLength(JSON.stringify([draft.resourceFeedback ?? [], ...pending.map(item => item.resourceFeedback ?? [])]));
      if (feedbackBytes > 1024 * 1024) throw Error('DRAFT_LIMIT');
      const selections = [draft, ...pending].some(item => item.resourceFeedback?.some(row => row.resource.kind === 'interactive'));
      const schemaVersion = before.schemaVersion === 3 || selections ? 3 : before.schemaVersion === 2 || draft.resourceFeedback?.length || pending.some(item => item.resourceFeedback?.length) ? 2 : 1;
      atomic(file, { schemaVersion, revision: before.revision + 1, draft, pending,
        uploads: Object.fromEntries([...used].map(id => [id, uploads[id]])) });
      return { ok: true, revision: before.revision + 1 };
    } catch (error) { return { ok: false, code: ['INVALID_DRAFT', 'INVALID_INPUT', 'DRAFT_LIMIT', 'DRAFT_ATTACHMENT_CONFLICT'].includes(error?.message) ? error.message : 'DRAFT_SAVE_FAILED' }; }
    finally { lock?.release(); }
  }
  // Hold all surfaces, including those that have never written a draft.
  function acquireRetentionDrafts(workspaceId) {
    const locks = [];
    let released = false;
    const release = () => {
      if (released) return;
      released = true;
      for (const lock of locks.reverse()) lock.release();
    };
    const requests = [...SURFACES].map(surface => ({ workspaceId, surface }));
    try {
      for (const request of requests) {
        const lock = acquireLock(location(request).file, false);
        if (!lock) throw Error('DRAFT_BUSY');
        locks.push(lock);
      }
      const snapshot = () => {
        const hash = createHash('sha256'), selections = [], attachmentIds = new Set();
        for (const request of requests) {
          const result = read(request, true);
          if (!result.ok) throw Error(result.code);
          hash.update(JSON.stringify([request.surface, result.snapshot]));
          const { draft, pending } = result.snapshot;
          for (const item of [draft, ...pending]) {
            for (const attachment of item.attachments) attachmentIds.add(attachment.id);
            for (const row of restoreResourceFeedbackTransport(item.resourceFeedback, item.attachments)) {
              if (row.resource.kind !== 'interactive') continue;
              if (row.recipient.workspaceId !== workspaceId || validateInteractiveFeedback?.(row, workspaceId) !== true)
                throw Error('DRAFT_UNAVAILABLE');
              selections.push({ reference: row.resource.reference, followupId: row.version.followupId });
            }
          }
        }
        return { revision: `sha256:${hash.digest('hex')}`, selections, attachmentIds: [...attachmentIds] };
      };
      const initial = snapshot();
      const assertCurrent = () => {
        try { return !released && locks.every(lock => lock.current()) && snapshot().revision === initial.revision; }
        catch { return false; }
      };
      return { ...initial, assertCurrent, release };
    } catch (error) { release(); throw error; }
  }
  return { read, write, acquireRetentionDrafts };
}
function quote(value) {
  if (value == null) return null;
  return { messageId: text(value.messageId, 512), text: text(value.text) };
}
function taskRefs(value) {
  if (value == null) return {};
  if (!Array.isArray(value) || value.length > 16) throw Error('INVALID_DRAFT');
  const seen = new Set();
  const rows = [];
  for (const item of value) {
    if (!record(item)) throw Error('INVALID_DRAFT');
    const sessionId = text(item.sessionId, 128).trim();
    if (!ID.test(sessionId)) throw Error('INVALID_DRAFT');
    if (seen.has(sessionId)) continue;
    seen.add(sessionId);
    const title = text(item.title, 240);
    const status = typeof item.status === 'string' && item.status.trim() ? text(item.status, 64) : undefined;
    const anchorMessageId = typeof item.anchorMessageId === 'string' && item.anchorMessageId.trim() ? text(item.anchorMessageId, 256) : undefined;
    rows.push({ sessionId, title, ...(status ? { status } : {}), ...(anchorMessageId ? { anchorMessageId } : {}) });
  }
  return rows.length ? { taskRefs: rows } : {};
}
function envelope(item, workspaceId, validateInteractiveFeedback) {
  if (!ID.test(item?.inputId || '') || !Number.isFinite(Date.parse(item?.createdAt))) throw Error('INVALID_DRAFT');
  if (!Array.isArray(item.quoteRefs) || item.quoteRefs.length > 64) throw Error('INVALID_DRAFT');
  return { inputId: item.inputId, text: text(item.text), createdAt: item.createdAt, ...feedback(item.resourceFeedback, workspaceId, validateInteractiveFeedback), ...taskRefs(item.taskRefs), ...runtimeOverrideFields(item.runtimeOverride),
    quoteRefs: item.quoteRefs.map(ref => text(ref)), ...(item.answerTo ? { answerTo: text(item.answerTo, 512) } : {}) };
}
