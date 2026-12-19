/** Test/seed-only fixture helper for projects/registry.json (production ownership lives in Rust peer-project-agent). */
import { randomUUID } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, realpathSync, renameSync, writeFileSync } from 'node:fs';
import path from 'node:path';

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
    setRemoteAlias(workspaceId, alias) {
      const doc = load();
      const entry = doc.projects.find((item) => item.workspaceId === workspaceId);
      if (!entry) return { ok: false, error: 'NOT_FOUND' };
      if (alias) entry.remoteAlias = alias;
      else delete entry.remoteAlias;
      save(doc);
      return { ok: true, entry };
    },
  };
}
