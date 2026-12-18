// Test-only fixture helper for seeding and inspecting interactive-results/store.sqlite (user_version = 5).
// Used by scripts/native-cli/cli-result.integration.test.ts and apps/desktop/scripts/interactive-{native,workspace}.test.mjs.
import { createHash, randomUUID } from 'node:crypto';
import { mkdirSync } from 'node:fs';
import { createRequire } from 'node:module';
import path from 'node:path';
import { canonicalJSON, describeState, validateDraft, validateState } from '../../packages/interactive-content/src/index.mjs';
import { interactiveArtifactRef, restoreResourceFeedbackTransport } from '../../packages/protocol/dist/index.js';

const req = createRequire(import.meta.url);
const isBun = Boolean(process.versions.bun);

function openSqlite(filePath) {
  if (isBun) {
    const { Database } = req('bun:sqlite');
    const conn = new Database(filePath, { readonly: false, create: true, strict: true });
    return {
      exec: (sql) => conn.exec(sql),
      prepare(sql) {
        return {
          run(...args) {
            const stmt = conn.prepare(sql);
            try { return stmt.run(...args); } finally { stmt.finalize(); }
          },
          get(...args) {
            const stmt = conn.prepare(sql);
            try { return stmt.get(...args) ?? undefined; } finally { stmt.finalize(); }
          },
          all(...args) {
            const stmt = conn.prepare(sql);
            try { return stmt.all(...args); } finally { stmt.finalize(); }
          },
        };
      },
      close: () => conn.close(true),
    };
  }
  const { DatabaseSync } = req('node:sqlite');
  return new DatabaseSync(filePath);
}

const SCHEMA_SQL = `
BEGIN IMMEDIATE;
CREATE TABLE IF NOT EXISTS objects(hash TEXT PRIMARY KEY, body TEXT NOT NULL, bytes INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS results(id TEXT PRIMARY KEY, owner TEXT NOT NULL, head TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS versions(id TEXT NOT NULL, version TEXT NOT NULL, owner TEXT NOT NULL, object TEXT NOT NULL, metadata TEXT NOT NULL, availability TEXT NOT NULL DEFAULT 'available', PRIMARY KEY(id,version));
CREATE TABLE IF NOT EXISTS operations(id TEXT PRIMARY KEY, owner TEXT NOT NULL, conversation TEXT NOT NULL, toolCallId TEXT NOT NULL, argsDigest TEXT NOT NULL, phase TEXT NOT NULL, receipt TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS states(id TEXT NOT NULL, version TEXT NOT NULL, snapshot TEXT NOT NULL, writer TEXT, PRIMARY KEY(id,version));
CREATE TABLE IF NOT EXISTS saves(id TEXT NOT NULL, version TEXT NOT NULL, requestId TEXT NOT NULL, argsDigest TEXT NOT NULL, receipt TEXT NOT NULL, PRIMARY KEY(id,version,requestId));
CREATE TABLE IF NOT EXISTS followups(id TEXT PRIMARY KEY, owner TEXT NOT NULL, argsDigest TEXT NOT NULL, snapshot TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS materials(id TEXT PRIMARY KEY, owner TEXT NOT NULL, object TEXT NOT NULL, metadata TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS attempts(id TEXT PRIMARY KEY, body TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS publication_candidates(id TEXT PRIMARY KEY, failures INTEGER NOT NULL, active TEXT);
CREATE TABLE IF NOT EXISTS owner_privacy(owner TEXT PRIMARY KEY, dataLevel TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS presentation(category TEXT NOT NULL, id TEXT NOT NULL, owner TEXT NOT NULL, body TEXT NOT NULL, PRIMARY KEY(category,id,owner));
PRAGMA user_version = 5;
COMMIT;
`;

export const INTERACTIVE_RETENTION_SOURCES = [
  'drafts',
  'queue',
  'messages',
  'layout',
  'window-history',
  'active-views',
];

function digestValue(value) {
  return 'sha256:' + createHash('sha256').update(canonicalJSON(value), 'utf8').digest('hex');
}

function nowIso() {
  return new Date().toISOString();
}

export async function runInteractiveValidation({ draft }) {
  return validateDraft(draft);
}

export function createInteractiveResultStore({ rootDir }) {
  const conns = new Map();

  function connect(workspaceId) {
    if (conns.has(workspaceId)) return conns.get(workspaceId);
    const dir = path.join(rootDir, workspaceId, 'interactive-results');
    mkdirSync(dir, { recursive: true });
    const db = openSqlite(path.join(dir, 'store.sqlite'));
    db.exec('PRAGMA journal_mode = WAL; PRAGMA busy_timeout = 5000;');
    const ver = db.prepare('PRAGMA user_version').get()?.user_version ?? 0;
    if (ver === 0) db.exec(SCHEMA_SQL);
    const handle = { db, dir };
    conns.set(workspaceId, handle);
    return handle;
  }

  function close() {
    for (const { db } of conns.values()) {
      try { db.close(); } catch { /* ignore */ }
    }
    conns.clear();
  }

  function commitPublication({ owner, source, draft, content, provenance = [], dataLevel = 'D3_private', grant }) {
    const { db } = connect(owner.workspaceId);
    const ownerStr = canonicalJSON(owner);
    const objectPayload = {
      encoding: 'peer-interactive-content-1',
      content,
      provenance,
      dataLevel,
    };
    const encodedObject = canonicalJSON(objectPayload);
    const objectBytes = Buffer.byteLength(encodedObject, 'utf8');
    const objectHash = 'sha256:' + createHash('sha256').update(encodedObject, 'utf8').digest('hex');

    const strippedProv = provenance.map((rec) => {
      const next = structuredClone(rec);
      delete next.capturedAt;
      if (next?.source?.kind === 'model-data') delete next.source.observedAt;
      return next;
    });
    const identityPayload = {
      encoding: 'peer-interactive-content-1',
      content,
      provenance: strippedProv,
      dataLevel,
    };
    const contentVersion = digestValue(identityPayload);
    const resultId = draft?.publication?.kind === 'revise' && draft.publication.base?.resultId
      ? draft.publication.base.resultId
      : `res-${randomUUID().replace(/-/g, '').slice(0, 16)}`;
    const reference = { owner, resultId, contentVersion };
    const locator = interactiveArtifactRef(reference);
    const operationId = digestValue([owner, source.conversationId, source.toolCallId]);
    const callRef = { owner, conversationId: source.conversationId, toolCallId: source.toolCallId };
    const createdAt = nowIso();

    const metadata = {
      schemaVersion: 1,
      reference,
      ...(draft?.publication?.kind === 'revise' && draft.publication.base ? { predecessor: draft.publication.base } : {}),
      operationId,
      source,
      dataLevel,
      evidenceRef: locator,
      artifactRef: locator,
      createdAt,
      grant,
    };

    const indexEntry = {
      evidenceRef: locator,
      capabilityId: 'local.interactive.publish',
      toolName: 'publish_interactive_result',
      planId: source.planId,
      conversationId: source.conversationId,
      toolCallId: source.toolCallId,
      artifactRefs: [locator],
      userArtifacts: [
        {
          kind: 'interactive',
          ref: locator,
          reference,
          label: content.title,
          specHash: content.specHash,
        },
      ],
      createdAt,
    };

    const receipt = {
      schemaVersion: 1,
      reference,
      callRef,
      metadata,
      indexEntry,
      unchanged: false,
    };
    const argsDigest = digestValue({ draft, provenance, dataLevel });

    const initialValues = structuredClone(content.initialValues ?? {});
    const initialState = {
      schemaVersion: 1,
      result: reference,
      specHash: content.specHash,
      stateSchemaHash: content.stateSchemaHash,
      stateRevision: 0,
      requestId: 'initial',
      values: initialValues,
      inputDrafts: {},
      stateDigest: digestValue({ values: initialValues, inputDrafts: {} }),
      updatedAt: createdAt,
    };

    db.exec('BEGIN IMMEDIATE;');
    try {
      db.prepare('INSERT OR IGNORE INTO objects(hash, body, bytes) VALUES(?, ?, ?)').run(objectHash, encodedObject, objectBytes);
      db.prepare('INSERT INTO results(id, owner, head) VALUES(?, ?, ?) ON CONFLICT(id) DO UPDATE SET head=excluded.head').run(resultId, ownerStr, contentVersion);
      db.prepare('INSERT OR REPLACE INTO versions(id, version, owner, object, metadata, availability) VALUES(?, ?, ?, ?, ?, ?)').run(
        resultId, contentVersion, ownerStr, objectHash, canonicalJSON(metadata), 'available',
      );
      db.prepare('INSERT OR REPLACE INTO operations(id, owner, conversation, toolCallId, argsDigest, phase, receipt) VALUES(?, ?, ?, ?, ?, ?, ?)').run(
        operationId, ownerStr, source.conversationId, source.toolCallId, argsDigest, 'index_pending', canonicalJSON(receipt),
      );
      db.prepare('INSERT OR IGNORE INTO states(id, version, snapshot, writer) VALUES(?, ?, ?, NULL)').run(
        resultId, contentVersion, canonicalJSON(initialState),
      );
      db.exec('COMMIT;');
    } catch (error) {
      db.exec('ROLLBACK;');
      throw error;
    }

    return { reference, callRef, metadata, indexEntry, operationId };
  }

  function markIndexed(callRef) {
    const { db } = connect(callRef.owner.workspaceId);
    const operationId = digestValue([callRef.owner, callRef.conversationId, callRef.toolCallId]);
    db.prepare('UPDATE operations SET phase = ? WHERE id = ?').run('published', operationId);
  }

  function listPending(owner) {
    const { db } = connect(owner.workspaceId);
    return db.prepare('SELECT id FROM operations WHERE owner = ? AND phase = ?').all(canonicalJSON(owner), 'index_pending');
  }

  function recordMaterial({ owner, source, value, dataLevel = 'D3_private', observedAt = nowIso(), truncated = false, redacted = false, evidenceRefs = [] }) {
    const { db } = connect(owner.workspaceId);
    const ownerStr = canonicalJSON(owner);
    const encoded = canonicalJSON({ encoding: 'peer-interactive-material-1', value, dataLevel, observedAt, truncated, redacted, evidenceRefs });
    const bytes = Buffer.byteLength(encoded, 'utf8');
    const contentVersion = 'sha256:' + createHash('sha256').update(encoded, 'utf8').digest('hex');
    const admittedSource = { ...source, expectedContentVersion: contentVersion };
    const keyFields = source.kind === 'tool-result'
      ? ['tool-result', source.conversationId, source.toolCallId]
      : ['user-material', source.messageId, source.attachmentId, contentVersion];
    const id = digestValue(keyFields);
    const metadata = {
      schemaVersion: 1,
      owner,
      source: admittedSource,
      contentVersion,
      dataLevel,
      observedAt,
      truncated,
      redacted,
      evidenceRefs,
    };
    db.exec('BEGIN IMMEDIATE;');
    try {
      db.prepare('INSERT OR IGNORE INTO objects(hash, body, bytes) VALUES(?, ?, ?)').run(contentVersion, encoded, bytes);
      db.prepare('INSERT OR REPLACE INTO materials(id, owner, object, metadata) VALUES(?, ?, ?, ?)').run(
        id, ownerStr, contentVersion, canonicalJSON(metadata),
      );
      db.exec('COMMIT;');
    } catch (error) {
      db.exec('ROLLBACK;');
      throw error;
    }
    return admittedSource;
  }

  return {
    storage: { connect },
    commitPublication,
    markIndexed,
    listPending,
    recordMaterial,
    close,
  };
}

export function createInteractiveStateStore({ resultStore }) {
  function read(reference) {
    const { db } = resultStore.storage.connect(reference.owner.workspaceId);
    const row = db.prepare('SELECT snapshot FROM states WHERE id = ? AND version = ?').get(reference.resultId, reference.contentVersion);
    if (!row) throw Object.assign(new Error('state missing'), { code: 'interactive_state_unavailable' });
    return JSON.parse(row.snapshot);
  }

  function acquire({ reference, identity }) {
    const { db } = resultStore.storage.connect(reference.owner.workspaceId);
    const writer = { viewId: identity.viewId, generation: identity.generation, token: `w-${randomUUID().slice(0, 12)}` };
    db.prepare('UPDATE states SET writer = ? WHERE id = ? AND version = ?').run(canonicalJSON(writer), reference.resultId, reference.contentVersion);
    return writer;
  }

  function release({ reference }) {
    const { db } = resultStore.storage.connect(reference.owner.workspaceId);
    db.prepare('UPDATE states SET writer = NULL WHERE id = ? AND version = ?').run(reference.resultId, reference.contentVersion);
  }

  async function prepareFollowup({ reference, stateRevision, stateDigest, fields, requestId }) {
    const { db } = resultStore.storage.connect(reference.owner.workspaceId);
    const verRow = db.prepare('SELECT object, metadata FROM versions WHERE id = ? AND version = ?').get(reference.resultId, reference.contentVersion);
    const objRow = db.prepare('SELECT body FROM objects WHERE hash = ?').get(verRow.object);
    const content = JSON.parse(objRow.body).content;
    const meta = JSON.parse(verRow.metadata);
    const state = read(reference);
    validateState(state.values, content.stateSchema, state.inputDrafts);
    const values = Object.fromEntries(fields.map((k) => [k, state.values[k]]));
    const described = await describeState(content, state.values, { fields });
    const base = {
      followupId: requestId,
      recipient: reference.owner,
      result: reference,
      specHash: content.specHash,
      stateRevision,
      stateDigest,
      values,
      dataLevel: meta.dataLevel,
      capturedAt: nowIso(),
      excerpt: described.text,
    };
    const selectionDigest = digestValue(base);
    const snapshot = { ...base, selectionDigest };
    const argsDigest = digestValue({ reference, stateRevision, stateDigest, fields, requestId });
    db.prepare('INSERT OR REPLACE INTO followups(id, owner, argsDigest, snapshot) VALUES(?, ?, ?, ?)').run(
      requestId, canonicalJSON(reference.owner), argsDigest, canonicalJSON(snapshot),
    );
    return snapshot;
  }

  function readFollowup(owner, followupId) {
    const { db } = resultStore.storage.connect(owner.workspaceId);
    const row = db.prepare('SELECT snapshot FROM followups WHERE id = ? AND owner = ?').get(followupId, canonicalJSON(owner));
    return row ? JSON.parse(row.snapshot) : null;
  }

  return { read, acquire, release, prepareFollowup, readFollowup, close() {} };
}

export function createInteractiveRetention({ resultStore }) {
  function preview(reference) {
    return { cleanupDigest: digestValue({ kind: 'result', reference }) };
  }

  function cleanup({ reference, expectedDigest, requestId }) {
    const { db } = resultStore.storage.connect(reference.owner.workspaceId);
    const ownerStr = canonicalJSON(reference.owner);
    const verRows = db.prepare('SELECT version, object, metadata FROM versions WHERE id = ? ORDER BY version').all(reference.resultId);
    const versions = [];
    const objectHashes = new Set();
    for (const row of verRows) {
      const meta = JSON.parse(row.metadata);
      const obj = JSON.parse(db.prepare('SELECT body FROM objects WHERE hash = ?').get(row.object).body);
      const rawFallback = obj.content.textFallback ?? '';
      // Exact JS UTF-16 slice(0, 256) to exercise Rust's legacy split-surrogate compatibility check.
      const truncated = rawFallback.length > 256;
      const textFallback = truncated ? rawFallback.slice(0, 256) : rawFallback;
      versions.push({
        reference: { owner: reference.owner, resultId: reference.resultId, contentVersion: row.version },
        source: meta.source,
        dataLevel: meta.dataLevel,
        title: obj.content.title,
        textFallback,
        truncated,
      });
      objectHashes.add(row.object);
    }
    db.exec('BEGIN IMMEDIATE;');
    try {
      const stateRemoved = db.prepare('DELETE FROM states WHERE id = ?').run(reference.resultId).changes ?? 0;
      const saveRemoved = db.prepare('DELETE FROM saves WHERE id = ?').run(reference.resultId).changes ?? 0;
      let objectBytesRemoved = 0;
      for (const hash of objectHashes) {
        const bytes = db.prepare('SELECT bytes FROM objects WHERE hash = ?').get(hash)?.bytes ?? 0;
        objectBytesRemoved += Number(bytes);
        db.prepare('DELETE FROM objects WHERE hash = ?').run(hash);
      }
      const body = {
        schemaVersion: 1,
        reference,
        requestId,
        expectedDigest,
        cleanedAt: nowIso(),
        versions,
        stateRowsRemoved: Number(stateRemoved),
        saveRowsRemoved: Number(saveRemoved),
        objectBytesRemoved,
      };
      const receiptDigest = digestValue(body);
      const full = { ...body, receiptDigest };
      db.prepare('UPDATE versions SET availability = ? WHERE id = ? AND owner = ?').run('cleaned', reference.resultId, ownerStr);
      db.prepare('INSERT OR REPLACE INTO presentation(category, id, owner, body) VALUES(?, ?, ?, ?)').run(
        'interactive-cleanup', reference.resultId, ownerStr, canonicalJSON(full),
      );
      db.exec('COMMIT;');
      return full;
    } catch (error) {
      db.exec('ROLLBACK;');
      throw error;
    }
  }

  function previewFollowup(target) {
    return { cleanupDigest: digestValue({ kind: 'followup', target }) };
  }

  function cleanupFollowup({ owner, followupId, expectedDigest, requestId }) {
    const { db } = resultStore.storage.connect(owner.workspaceId);
    const ownerStr = canonicalJSON(owner);
    const row = db.prepare('SELECT argsDigest FROM followups WHERE id = ? AND owner = ?').get(followupId, ownerStr);
    const body = {
      schemaVersion: 1,
      kind: 'interactive-followup-retired',
      followupId,
      recipient: owner,
      argsDigest: row.argsDigest,
      requestId,
      expectedDigest,
      cleanedAt: nowIso(),
    };
    const receiptDigest = digestValue(body);
    const full = { ...body, receiptDigest };
    db.prepare('UPDATE followups SET snapshot = ? WHERE id = ? AND owner = ?').run(canonicalJSON(full), followupId, ownerStr);
    return full;
  }

  function previewMaterial(target) {
    return { cleanupDigest: digestValue({ kind: 'material', target }) };
  }

  function cleanupMaterial({ owner, source, expectedDigest, requestId }) {
    const { db } = resultStore.storage.connect(owner.workspaceId);
    const ownerStr = canonicalJSON(owner);
    const keyFields = source.kind === 'tool-result'
      ? ['tool-result', source.conversationId, source.toolCallId]
      : ['user-material', source.messageId, source.attachmentId, source.expectedContentVersion];
    const id = digestValue(keyFields);
    const body = {
      schemaVersion: 1,
      kind: 'interactive-material-retired',
      owner,
      source,
      contentVersion: source.expectedContentVersion,
      requestId,
      expectedDigest,
      cleanedAt: nowIso(),
    };
    const receiptDigest = digestValue(body);
    const full = { ...body, receiptDigest };
    db.exec('BEGIN IMMEDIATE;');
    try {
      db.prepare('UPDATE materials SET object = ?, metadata = ? WHERE id = ? AND owner = ?').run('', canonicalJSON(full), id, ownerStr);
      db.prepare('DELETE FROM objects WHERE hash = ?').run(source.expectedContentVersion);
      db.exec('COMMIT;');
    } catch (error) {
      db.exec('ROLLBACK;');
      throw error;
    }
    return full;
  }

  return { preview, cleanup, previewFollowup, cleanupFollowup, previewMaterial, cleanupMaterial };
}

export function createInteractiveTextReader({ resultStore, assertOwner }) {
  return function readInteractiveText(reference) {
    if (typeof assertOwner === 'function' && !assertOwner(reference.owner)) {
      throw Object.assign(new Error('interactive_scope_denied'), { code: 'interactive_scope_denied' });
    }
    const { db } = resultStore.storage.connect(reference.owner.workspaceId);
    const ver = db.prepare('SELECT object, metadata, availability FROM versions WHERE id = ? AND version = ?').get(reference.resultId, reference.contentVersion);
    if (!ver) throw Object.assign(new Error('interactive_result_unavailable'), { code: 'interactive_result_unavailable' });
    const meta = JSON.parse(ver.metadata);
    const locator = interactiveArtifactRef(reference);
    if (ver.availability === 'cleaned') {
      const ownerStr = canonicalJSON(reference.owner);
      const raw = db.prepare("SELECT body FROM presentation WHERE category = 'interactive-cleanup' AND id = ? AND owner = ?").get(reference.resultId, ownerStr)?.body;
      const receipt = JSON.parse(raw);
      const entry = receipt.versions.find((v) => v.reference.contentVersion === reference.contentVersion);
      return {
        schemaVersion: 1,
        availability: 'cleaned',
        summaryKind: 'saved-model-summary',
        ref: locator,
        reference,
        source: entry.source,
        dataLevel: entry.dataLevel,
        title: entry.title,
        textFallback: entry.textFallback,
        truncated: entry.truncated,
        cleanedAt: receipt.cleanedAt,
      };
    }
    const obj = JSON.parse(db.prepare('SELECT body FROM objects WHERE hash = ?').get(ver.object).body);
    const content = obj.content;
    const rawFallback = content.textFallback ?? '';
    const truncated = rawFallback.length > 8192;
    const textFallback = truncated ? rawFallback.slice(0, 8192) : rawFallback;
    return {
      schemaVersion: 1,
      availability: 'available',
      summaryKind: 'saved-model-summary',
      ref: locator,
      reference,
      source: meta.source,
      dataLevel: meta.dataLevel,
      contentSchemaVersion: content.schemaVersion,
      libraryVersion: content.libraryVersion,
      title: content.title,
      textFallback,
      truncated,
    };
  };
}

export function readLocalInteractiveText(dataHome, reference) {
  const dbPath = path.join(dataHome, 'project-runtime', reference.owner.workspaceId, 'interactive-results', 'store.sqlite');
  const db = openSqlite(dbPath);
  try {
    const ver = db.prepare('SELECT object, metadata, availability FROM versions WHERE id = ? AND version = ?').get(reference.resultId, reference.contentVersion);
    const meta = JSON.parse(ver.metadata);
    const locator = interactiveArtifactRef(reference);
    if (ver.availability === 'cleaned') {
      const ownerStr = canonicalJSON(reference.owner);
      const raw = db.prepare("SELECT body FROM presentation WHERE category = 'interactive-cleanup' AND id = ? AND owner = ?").get(reference.resultId, ownerStr).body;
      const receipt = JSON.parse(raw);
      const entry = receipt.versions.find((v) => v.reference.contentVersion === reference.contentVersion);
      return {
        schemaVersion: 1,
        availability: 'cleaned',
        summaryKind: 'saved-model-summary',
        ref: locator,
        reference,
        source: entry.source,
        dataLevel: entry.dataLevel,
        title: entry.title,
        textFallback: entry.textFallback,
        truncated: entry.truncated,
        cleanedAt: receipt.cleanedAt,
      };
    }
    const obj = JSON.parse(db.prepare('SELECT body FROM objects WHERE hash = ?').get(ver.object).body);
    const content = obj.content;
    const rawFallback = content.textFallback ?? '';
    const truncated = rawFallback.length > 8192;
    const textFallback = truncated ? rawFallback.slice(0, 8192) : rawFallback;
    return {
      schemaVersion: 1,
      availability: 'available',
      summaryKind: 'saved-model-summary',
      ref: locator,
      reference,
      source: meta.source,
      dataLevel: meta.dataLevel,
      contentSchemaVersion: content.schemaVersion,
      libraryVersion: content.libraryVersion,
      title: content.title,
      textFallback,
      truncated,
    };
  } finally {
    db.close();
  }
}

export function createInteractiveFeedbackAdmission({ stateStore }) {
  return {
    validate(row, workspaceId) {
      if (!row || row.resource?.kind !== 'interactive') return false;
      if (row.recipient?.workspaceId !== workspaceId) return false;
      const fid = row.version?.followupId;
      if (!fid) return false;
      const saved = stateStore.readFollowup(row.recipient, fid);
      return Boolean(saved && saved.kind !== 'interactive-followup-retired');
    },
    restore(message, workspaceId) {
      const rows = restoreResourceFeedbackTransport(message?.resourceFeedback, message?.attachments) ?? [];
      return rows.filter((row) => {
        if (row?.resource?.kind !== 'interactive' || row.recipient?.workspaceId !== workspaceId) return false;
        const fid = row.version?.followupId;
        if (!fid) return false;
        const saved = stateStore.readFollowup(row.recipient, fid);
        return Boolean(saved && saved.kind !== 'interactive-followup-retired');
      });
    },
  };
}

export function createInteractivePublicationSource({ resultStore, goalPlanStore, getBotConversationId, getSession }) {
  return {
    replyReferences({ workspaceId, conversationId, sessionIds = [] }) {
      const out = [];
      const ownerStr = canonicalJSON({ workspaceId, conversationId });
      const { db } = resultStore.storage.connect(workspaceId);
      const ops = db.prepare("SELECT conversation, toolCallId, receipt FROM operations WHERE owner = ? AND phase = 'published'").all(ownerStr);
      for (const sessionId of sessionIds) {
        const session = getSession(sessionId);
        if (!session || session.workspaceId !== workspaceId) continue;
        if (getBotConversationId() !== conversationId) continue;
        const plan = goalPlanStore.getPlan(session.planId);
        if (!plan) continue;
        const taskRefs = new Set();
        for (const task of plan.tasks ?? []) {
          for (const ref of task.evidenceRefs ?? []) taskRefs.add(ref);
        }
        for (const op of ops) {
          if (op.conversation !== plan.conversationId) continue;
          if (!taskRefs.has(`tool-result://${op.toolCallId}`)) continue;
          const receipt = JSON.parse(op.receipt);
          const evRef = receipt?.indexEntry?.evidenceRef;
          if (evRef && goalPlanStore.findEvidenceIndexRecords([evRef]).length > 0 && !out.includes(evRef)) {
            out.push(evRef);
          }
        }
      }
      return out;
    },
    resolveEvidence(evidenceRef) {
      const found = goalPlanStore.findEvidenceIndexRecords([evidenceRef]);
      return found[0] ?? null;
    },
    readPendingCount(owner) {
      return resultStore.listPending(owner).length;
    },
  };
}

export function createInteractiveBridgeApplication({
  bridge,
  getRole,
  getNativeBinding,
  prepareFeedback,
  openWindow,
}) {
  const senderIds = new WeakMap();
  let nextSenderId = 1;
  const senderIdOf = (sender) => {
    if (!sender) return 'sender-0';
    if (typeof sender.id === 'number' || typeof sender.id === 'string') return String(sender.id);
    let sid = senderIds.get(sender);
    if (!sid) {
      sid = `sender-${nextSenderId++}`;
      senderIds.set(sender, sid);
    }
    return sid;
  };
  const tracked = new WeakSet();
  const envelope = (sender, request) => {
    if (sender && !tracked.has(sender)) {
      tracked.add(sender);
      const sid = senderIdOf(sender);
      const release = () => {
        if (bridge.isAvailable()) void bridge.interactiveResultsReleaseSender({ senderId: sid }).catch(() => {});
      };
      sender.on?.('did-start-navigation', (_e, _u, inPlace, mainFrame) => { if (!inPlace && mainFrame === true) release(); });
      sender.on?.('render-process-gone', release);
      sender.once?.('destroyed', release);
    }
    const role = getRole(sender) || 'unknown';
    const native = role === 'resource' ? getNativeBinding?.(sender) : null;
    const nativeReference = native?.ok && native.context?.resource?.kind === 'interactive'
      ? native.context.resource.reference
      : undefined;
    return {
      senderId: senderIdOf(sender),
      senderRole: role,
      ...(nativeReference ? { nativeReference } : {}),
      request,
    };
  };

  return {
    open: (sender, request) => bridge.interactiveResultsOpen(envelope(sender, request)),
    cancelOpen: (sender, request) => bridge.interactiveResultsCancelOpen(envelope(sender, request)),
    readState: (sender, request) => bridge.interactiveResultsReadState(envelope(sender, request)),
    readVersions: (sender, request) => bridge.interactiveResultsReadVersions(envelope(sender, request)),
    async openVersion(sender, request) {
      if (getRole(sender) !== 'resource') return { ok: false, code: 'interactive_navigation_unavailable' };
      const resolved = await bridge.interactiveResultsOpenVersion(envelope(sender, request));
      if (!resolved?.ok || !resolved.reference) return resolved ?? { ok: false, code: 'interactive_version_open_failed' };
      const native = getNativeBinding?.(sender);
      const sourceSender = native?.sourceSender;
      if (!sourceSender || getRole(sourceSender) !== 'main' || sourceSender.isDestroyed?.() === true) {
        return { ok: false, code: 'interactive_view_stale' };
      }
      const opened = await openWindow(sourceSender, resolved.reference);
      return opened?.ok ? { ok: true, reference: resolved.reference } : { ok: false, code: 'interactive_version_open_failed' };
    },
    acquire: (sender, request) => bridge.interactiveResultsAcquire(envelope(sender, request)),
    save: (sender, request) => bridge.interactiveResultsSave(envelope(sender, request)),
    release: (sender, request) => bridge.interactiveResultsRelease(envelope(sender, request)),
    prepareFollowup: (sender, request) => bridge.interactiveResultsPrepareFollowup(envelope(sender, request)),
    async prepareDraft(sender, request) {
      const role = getRole(sender);
      if (!['main', 'resource'].includes(role)) return { ok: false, code: 'interactive_scope_denied' };
      const resolved = await bridge.interactiveResultsPrepareDraft(envelope(sender, request));
      if (!resolved?.ok || !resolved.feedback) return resolved ?? { ok: false, code: 'interactive_draft_unconfirmed' };
      const native = role === 'resource' ? getNativeBinding?.(sender) : null;
      const sourceSender = role === 'main' ? sender : native?.sourceSender;
      if (!sourceSender || getRole(sourceSender) !== 'main' || sourceSender.isDestroyed?.() === true) {
        return { ok: false, code: 'interactive_draft_source_unavailable' };
      }
      if (!prepareFeedback) return { ok: false, code: 'interactive_draft_unavailable' };
      const prepared = await prepareFeedback({
        sourceSender,
        identity: resolved.identity,
        feedback: resolved.feedback,
        isCurrent: () => getRole(sourceSender) === 'main' && sourceSender.isDestroyed?.() !== true,
      });
      if (!prepared?.ok || prepared.id !== resolved.feedback.id) {
        return { ok: false, code: 'interactive_draft_unconfirmed' };
      }
      return { ok: true, followupId: resolved.followupId };
    },
    readLayout: (sender, request) => bridge.resourcePresentationReadLayout(envelope(sender, request)),
    writeLayout: (sender, request) => bridge.resourcePresentationWriteLayout(envelope(sender, request)),
    prepareResource: (resource) => bridge.interactiveResultsPrepareResource({ resource }),
    listWindows: (owner) => bridge.interactiveResultsWindowHistoryList({ owner }),
    findWindow: async (id, owner) => (await bridge.interactiveResultsWindowHistoryFind({ id, owner }))?.entry ?? null,
    saveWindow: async (context, _scope, recoveryId) => {
      const res = await bridge.interactiveResultsWindowHistorySave({ context, recoveryId });
      return res?.ownerReplaced ? { id: null, ownerReplaced: true } : (res?.id ?? null);
    },
    removeWindow: async (id, owner) => (await bridge.interactiveResultsWindowHistoryRemove({ id, owner }))?.ok === true,
    dispose: () => {},
  };
}
