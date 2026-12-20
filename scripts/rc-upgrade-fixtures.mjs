/**
 * Minimal zero-Electron JSON/JSONL fixture helpers for `scripts/rc-upgrade-matrix.mjs`.
 * Production storage ownership lives exclusively in Rust (`peer-store`, `peer-project-agent`, `peer-core-rpc`).
 */
import { randomUUID } from 'node:crypto';
import {
  appendFileSync,
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  realpathSync,
  renameSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
import path from 'node:path';

const BOT_AVATAR_SHAPES = ['circle', 'square', 'diamond', 'hex', 'triangle', 'pill', 'star', 'arch'];
const BOT_AVATAR_COLORS = ['#6474e5', '#f36d63', '#f4ad45', '#61b68c', '#a884e5', '#e774ad', '#55bac7', '#a8a59f'];

function generateAvatar(workspaceId) {
  let hash = 0x811c9dc5;
  for (let i = 0; i < workspaceId.length; i += 1) {
    hash ^= workspaceId.charCodeAt(i);
    hash = Math.imul(hash, 0x01000193);
  }
  const u = hash >>> 0;
  return {
    kind: 'generated',
    shape: BOT_AVATAR_SHAPES[u % BOT_AVATAR_SHAPES.length],
    color: BOT_AVATAR_COLORS[(u >>> 16) % BOT_AVATAR_COLORS.length],
    variant: (u >>> 8) % 32,
  };
}

const WORKSPACE_ID_RE = /^[A-Za-z0-9][A-Za-z0-9_.:-]{0,127}$/;

function atomicWriteJson(filePath, value) {
  mkdirSync(path.dirname(filePath), { recursive: true });
  const tmp = `${filePath}.${process.pid}.${randomUUID()}.tmp`;
  try {
    writeFileSync(tmp, `${JSON.stringify(value, null, 2)}\n`, 'utf8');
    renameSync(tmp, filePath);
  } finally {
    if (existsSync(tmp)) rmSync(tmp, { force: true });
  }
}

function readJsonl(filePath) {
  if (!existsSync(filePath)) return [];
  const raw = readFileSync(filePath, 'utf8');
  if (!raw.trim()) return [];
  const rows = [];
  for (const line of raw.split('\n')) {
    const trimmed = line.trim();
    if (!trimmed) continue;
    try {
      rows.push(JSON.parse(trimmed));
    } catch {
      // Ignore malformed trailing lines in test fixtures.
    }
  }
  return rows;
}

function writeJsonl(filePath, rows) {
  mkdirSync(path.dirname(filePath), { recursive: true });
  const tmp = `${filePath}.${process.pid}.${randomUUID()}.tmp`;
  const body = rows.map((row) => `${JSON.stringify(row)}\n`).join('');
  try {
    writeFileSync(tmp, body, 'utf8');
    renameSync(tmp, filePath);
  } finally {
    if (existsSync(tmp)) rmSync(tmp, { force: true });
  }
}

function previewText(content) {
  if (typeof content !== 'string') return '';
  return content.replace(/\s+/g, ' ').trim().slice(0, 140);
}

export function createFixtureConversationStore({ storeDir, now = () => new Date().toISOString() }) {
  const indexFile = path.join(storeDir, 'index.jsonl');
  const messageFile = (id) => path.join(storeDir, `${id}.jsonl`);

  function loadIndex() {
    const byId = new Map();
    for (const row of readJsonl(indexFile)) {
      if (row && typeof row.id === 'string' && row.id) byId.set(row.id, row);
    }
    return byId;
  }

  function saveIndex(byId) {
    writeJsonl(indexFile, Array.from(byId.values()));
  }

  function createConversation(options = {}) {
    mkdirSync(storeDir, { recursive: true });
    const id = typeof options.id === 'string' && options.id.trim() ? options.id.trim() : randomUUID();
    const createdAt = typeof options.createdAt === 'string' ? options.createdAt : now();
    const updatedAt = typeof options.updatedAt === 'string' ? options.updatedAt : createdAt;
    const meta = {
      id,
      title: typeof options.title === 'string' && options.title.trim() ? options.title.trim() : 'New Conversation',
      mode: typeof options.mode === 'string' && options.mode.trim() ? options.mode.trim() : 'chat',
      ...(typeof options.role === 'string' && options.role.trim() && options.role.trim() !== 'default'
        ? { role: options.role.trim() }
        : {}),
      workspaceId: typeof options.workspaceId === 'string' && options.workspaceId.trim() ? options.workspaceId.trim() : null,
      workspacePath: typeof options.workspacePath === 'string' && options.workspacePath.trim() ? options.workspacePath.trim() : null,
      parentConversationId: typeof options.parentConversationId === 'string' && options.parentConversationId.trim()
        ? options.parentConversationId.trim()
        : null,
      createdAt,
      updatedAt,
      messageCount: 0,
      contentRevision: 0,
      preview: {
        lastMessageText: '',
        lastMessageRole: null,
        lastMessageAt: null,
        contentRevision: 0,
      },
    };
    const index = loadIndex();
    index.set(id, meta);
    saveIndex(index);
    if (!existsSync(messageFile(id))) writeFileSync(messageFile(id), '', 'utf8');
    return { ...meta, messages: [] };
  }

  function getPersistedConversationHistory(conversationId) {
    const index = loadIndex();
    const meta = index.get(conversationId) ?? null;
    const messages = readJsonl(messageFile(conversationId));
    return {
      conversationId,
      messages,
      totalCount: messages.length,
      truncated: false,
      contentRevision: meta?.contentRevision ?? messages.length,
    };
  }

  function appendMessage(conversationId, message) {
    const index = loadIndex();
    const meta = index.get(conversationId);
    if (!meta) throw new Error(`Conversation not found: ${conversationId}`);
    const createdAt = typeof message?.createdAt === 'string'
      ? message.createdAt
      : (typeof message?.timestamp === 'number' ? new Date(message.timestamp).toISOString() : now());
    const row = {
      ...message,
      id: typeof message?.id === 'string' && message.id.trim() ? message.id.trim() : randomUUID(),
      role: typeof message?.role === 'string' ? message.role : 'user',
      content: typeof message?.content === 'string' ? message.content : '',
      createdAt,
    };
    mkdirSync(storeDir, { recursive: true });
    appendFileSync(messageFile(conversationId), `${JSON.stringify(row)}\n`, 'utf8');
    const messages = readJsonl(messageFile(conversationId));
    meta.messageCount = messages.length;
    meta.contentRevision = (meta.contentRevision || 0) + 1;
    meta.updatedAt = createdAt;
    meta.preview = {
      lastMessageText: previewText(row.content),
      lastMessageRole: row.role,
      lastMessageAt: createdAt,
      contentRevision: meta.contentRevision,
    };
    index.set(conversationId, meta);
    saveIndex(index);
    return row;
  }

  return {
    createConversation,
    getPersistedConversationHistory,
    appendMessage,
  };
}

export function createFixtureBotProfileStore({ rootDir, now = () => new Date().toISOString() }) {
  const projectsDir = path.join(rootDir, 'projects');
  const fileFor = (workspaceId) => path.join(projectsDir, workspaceId, 'profile.json');

  function read(workspaceId) {
    if (!WORKSPACE_ID_RE.test(workspaceId || '')) return null;
    const target = fileFor(workspaceId);
    if (!existsSync(target)) return null;
    try {
      const parsed = JSON.parse(readFileSync(target, 'utf8'));
      return parsed && parsed.workspaceId === workspaceId ? parsed : null;
    } catch {
      return null;
    }
  }

  function create({ workspaceId, displayName, agentConversationId, kind, managed = true, status = 'active' }) {
    if (!WORKSPACE_ID_RE.test(workspaceId || '')) return { ok: false, code: 'INVALID_WORKSPACE_ID' };
    const existing = read(workspaceId);
    if (existing) return { ok: true, profile: existing };
    const createdAt = now();
    const avatar = generateAvatar(workspaceId);
    const profile = {
      schemaVersion: 1,
      workspaceId,
      displayName: String(displayName || workspaceId).trim().slice(0, 40) || workspaceId,
      avatar,
      avatarSalt: '',
      managed: managed === true,
      agentConversationId: agentConversationId || randomUUID(),
      proactivity: 'inherit',
      autoHandoffOnPolicyAccept: false,
      modelPolicy: null,
      status,
      readmeOffer: null,
      familiarize: null,
      unknownOutcomePolicy: null,
      createdAt,
      updatedAt: createdAt,
      ...(kind ? { kind } : {}),
    };
    atomicWriteJson(fileFor(workspaceId), profile);
    return { ok: true, profile };
  }

  return { read, create };
}

export function createFixtureGoalPlanStore({ storeDir }) {
  const planFile = (planId) => path.join(storeDir, `${planId}.json`);

  function getPlan(planId) {
    const file = planFile(planId);
    if (!existsSync(file)) return null;
    try {
      return JSON.parse(readFileSync(file, 'utf8'));
    } catch {
      return null;
    }
  }

  return { getPlan };
}

function normalizePath(value) {
  if (typeof value !== 'string') return '';
  let trimmed = value.trim();
  while (trimmed.length > 1 && (trimmed.endsWith('/') || trimmed.endsWith('\\'))) {
    trimmed = trimmed.slice(0, -1);
  }
  return trimmed;
}

function resolveRealPath(folder) {
  try {
    return realpathSync(folder);
  } catch {
    return folder;
  }
}

export function createFixtureProjectRegistry({ filePath, createId = () => randomUUID(), now = () => new Date().toISOString() }) {
  function load() {
    if (!existsSync(filePath)) return { schemaVersion: 1, projects: [] };
    try {
      const parsed = JSON.parse(readFileSync(filePath, 'utf8'));
      if (parsed && Array.isArray(parsed.projects)) return parsed;
    } catch {
      // fall through to empty
    }
    return { schemaVersion: 1, projects: [] };
  }

  function save(doc) {
    mkdirSync(path.dirname(filePath), { recursive: true });
    const temp = `${filePath}.${process.pid}.${Date.now()}.tmp`;
    writeFileSync(temp, `${JSON.stringify(doc, null, 2)}\n`, 'utf8');
    renameSync(temp, filePath);
  }

  return {
    list() {
      return load().projects;
    },
    get(workspaceId) {
      return load().projects.find((entry) => entry.workspaceId === workspaceId) ?? null;
    },
    findByPath(folderPath) {
      const normalized = normalizePath(folderPath);
      if (!normalized) return null;
      const real = resolveRealPath(normalized);
      return load().projects.find((entry) => entry.path === normalized || entry.realPath === real) ?? null;
    },
    ensureForPath(folderPath) {
      const normalized = normalizePath(folderPath);
      const real = resolveRealPath(normalized);
      const doc = load();
      const existing = doc.projects.find((entry) => entry.path === normalized || entry.realPath === real);
      if (existing) return existing;
      const entry = {
        workspaceId: createId(),
        path: normalized,
        realPath: real,
        createdAt: now(),
        previousPaths: [],
      };
      doc.projects.push(entry);
      save(doc);
      return entry;
    },
  };
}
