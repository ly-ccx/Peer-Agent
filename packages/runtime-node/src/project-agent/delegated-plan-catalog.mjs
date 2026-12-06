import { closeSync, openSync, readdirSync, readFileSync, readSync, statSync } from 'node:fs';
import { setImmediate } from 'node:timers/promises';
import path from 'node:path';
import { performance } from 'node:perf_hooks';
import { noteDiagnosticPhase } from '../diagnostic-phase.mjs';
import { createPlanDiscoveryJournal } from './plan-discovery-journal.mjs';

const version = info => `${info.dev}:${info.ino}:${info.size}:${info.mtimeNs}:${info.ctimeNs}`;

const SCAN_CHUNK_BYTES = 64 * 1024;
const MAX_KEY_BYTES = 4096;

// Only track the two identity strings inside the root delegationOrigin.
// Legacy files may place them anywhere, including after an enormous trace.
function* readOrigin(file, size) {
  if (size <= 256 * 1024) {
    const raw = readFileSync(file, 'utf8');
    return raw.includes('"delegationOrigin"') ? JSON.parse(raw)?.delegationOrigin : null;
  }
  const fd = openSync(file, 'r');
  const buffer = Buffer.allocUnsafe(SCAN_CHUNK_BYTES);
  const decoder = new TextDecoder();
  const origin = {};
  let depth = 0, originDepth = -1, field = null, lastString = null;
  let inString = false, literal = null, escaped = false;
  const token = /["\\{}\[\]:,]/g;
  try {
    let offset = 0;
    while (offset < size) {
      const count = readSync(fd, buffer, 0, Math.min(buffer.length, size - offset), offset);
      if (!count) break;
      offset += count;
      const chunk = decoder.decode(buffer.subarray(0, count), { stream: offset < size });
      token.lastIndex = 0;
      let start = 0;
      for (let match; (match = token.exec(chunk));) {
        const index = match.index;
        const char = match[0];
        if (inString) {
          if (escaped && index === start) {
            escaped = false;
            start = index + 1;
            continue;
          }
          escaped = char === '\\';
          start = index + 1;
          if (char !== '"') continue;
          inString = false;
          if (literal && literal.length + index - literal.start <= MAX_KEY_BYTES) {
            const value = JSON.parse(`"${literal.value}${chunk.slice(literal.start, index)}"`);
            if (depth === originDepth && (field === 'sessionId' || field === 'workspaceId')) origin[field] = value;
            lastString = value;
          } else lastString = null;
          literal = null;
          continue;
        }
        if (char === '"') {
          inString = true;
          start = index + 1;
          if (depth === 1 || depth === originDepth) literal = { value: '', length: 0, start };
        } else if (char === ':') {
          field = lastString;
        } else if (char === '{' || char === '[') {
          if (char === '{' && depth === 1 && field === 'delegationOrigin') originDepth = depth + 1;
          depth += 1;
          field = null;
        } else if (char === '}' || char === ']') {
          if (depth === originDepth) return origin;
          depth -= 1;
          field = null;
        } else if (char === ',') {
          field = null;
        }
      }
      if (literal) {
        literal.length += chunk.length - literal.start;
        if (literal.length > MAX_KEY_BYTES) literal = null;
        else {
          literal.value += chunk.slice(literal.start);
          literal.start = 0;
        }
      }
      if (start !== chunk.length) escaped = false;
      yield;
    }
    return null;
  } finally {
    closeSync(fd);
  }
}

/** Discovery metadata only. Current plans still pass through the store's overlay and guards. */
export function createDelegatedPlanCatalog({ directory, readPlan, maxEntries = 4096, incremental = false, now = Date.now }) {
  const candidates = new Map();
  const delegatedEntries = new Map();
  const observe = incremental ? createPlanDiscoveryJournal({ now }) : null;
  let previousRoot;
  let lastDirToken = '';
  let lastJsonCount = 0;
  let pending = null;

  function* hydrateFiltered(entries, { root, sessionId, workspaceId, workspaceIds, recheckSession }) {
    const plans = [];
    const otherSessions = [];
    for (const [planId, meta] of entries) {
      yield;
      if (sessionId && meta.sessionId !== sessionId) {
        if (recheckSession) otherSessions.push([planId, meta]);
        continue;
      }
      if (workspaceId && meta.workspaceId !== workspaceId) continue;
      if (workspaceIds && !workspaceIds.has(meta.workspaceId)) continue;
      try {
        const plan = readPlan(planId);
        const origin = plan?.delegationOrigin;
        if (!origin?.sessionId || (sessionId && origin.sessionId !== sessionId)) continue;
        if (workspaceId && origin.workspaceId !== workspaceId) continue;
        if (workspaceIds && !workspaceIds.has(origin.workspaceId)) continue;
        plans.push(plan);
      } catch { /* Match unavailable/corrupt legacy discovery. */ }
    }
    // A legacy writer can update a known session in place without journaling.
    // Check only changed metadata before loading a possible current match.
    if (sessionId && plans.length === 0) {
      for (const [planId, cached] of otherSessions) {
        yield;
        try {
          const file = path.join(root, `${planId}.json`);
          const info = statSync(file, { bigint: true });
          if (version(info) === cached.token || !info.isFile()) continue;
          const origin = yield* readOrigin(file, Number(info.size));
          if (origin?.sessionId !== sessionId) continue;
          const plan = readPlan(planId);
          if (plan?.delegationOrigin?.sessionId === sessionId) {
            plans.push(plan);
            break;
          }
        } catch { /* Match unavailable/corrupt legacy discovery. */ }
      }
    }
    return plans;
  }

  function* readSteps(filter) {
    let root;
    try { root = directory(); }
    catch { candidates.clear(); delegatedEntries.clear(); lastDirToken = ''; lastJsonCount = 0; return []; }
    if (root !== previousRoot) {
      candidates.clear();
      delegatedEntries.clear();
      previousRoot = root;
      lastDirToken = '';
      lastJsonCount = 0;
    }
    const invalidation = observe?.(root);
    const filterSessionId = typeof filter?.sessionId === 'string' && filter.sessionId ? filter.sessionId : null;
    const filterWorkspaceId = typeof filter?.workspaceId === 'string' && filter.workspaceId ? filter.workspaceId : null;
    const filterWorkspaceIds = filter?.workspaceIds instanceof Set ? filter.workspaceIds
      : Array.isArray(filter?.workspaceIds) ? new Set(filter.workspaceIds) : null;

    const scope = { root, sessionId: filterSessionId, workspaceId: filterWorkspaceId,
      workspaceIds: filterWorkspaceIds, recheckSession: invalidation && !invalidation.full };

    let dirToken = '';
    try { dirToken = version(statSync(root, { bigint: true })); }
    catch { candidates.clear(); delegatedEntries.clear(); lastDirToken = ''; lastJsonCount = 0; return []; }

    // When directory membership, journal, and index are all unchanged and nothing was evicted,
    // skip readdirSync + iterating all historical non-delegated files and hydrate only known delegated entries.
    if (
      invalidation
      && !invalidation.full
      && invalidation.changed.size === 0
      && dirToken === lastDirToken
      && lastJsonCount > 0
      && candidates.size === lastJsonCount
    ) {
      noteDiagnosticPhase('plan.catalog', { hits: lastJsonCount, misses: 0, ms: 0 });
      return yield* hydrateFiltered(delegatedEntries, scope);
    }

    let names;
    try { names = readdirSync(root).filter(name => name.endsWith('.json')); }
    catch { candidates.clear(); delegatedEntries.clear(); lastDirToken = ''; lastJsonCount = 0; return []; }
    const present = new Set(names);
    for (const name of candidates.keys()) {
      if (!present.has(name)) {
        candidates.delete(name);
        delegatedEntries.delete(name.slice(0, -5));
      }
    }
    const matched = [];
    let hits = 0, misses = 0;
    const started = performance.now();
    for (const name of names) {
      yield;
      const planId = name.slice(0, -5);
      try {
        let cached = candidates.get(name);
        const file = path.join(root, name);
        const inspect = !invalidation || invalidation.full || invalidation.changed.has(planId) || !cached;
        const info = inspect ? statSync(file, { bigint: true }) : null;
        const token = info ? version(info) : cached.token;
        if (!cached || cached.token !== token) {
          misses += 1;
          if (!info?.isFile()) throw new Error('plan_discovery_file_invalid');
          const origin = yield* readOrigin(file, Number(info.size));
          // Do not publish discovery from a file changed during this read.
          if (version(statSync(file, { bigint: true })) !== token) throw new Error('plan_discovery_changed');
          const sessionId = typeof origin?.sessionId === 'string' && origin.sessionId ? origin.sessionId : '';
          const workspaceId = typeof origin?.workspaceId === 'string' && origin.workspaceId ? origin.workspaceId : '';
          cached = { token, delegated: Boolean(sessionId), sessionId, workspaceId };
        } else hits += 1;
        if (candidates.size >= maxEntries || !candidates.has(name)) {
          candidates.delete(name);
          candidates.set(name, cached);
        } else {
          candidates.set(name, cached);
        }
        if (candidates.size > maxEntries) {
          const evicted = candidates.keys().next().value;
          candidates.delete(evicted);
          delegatedEntries.delete(evicted.slice(0, -5));
        }
        if (cached.delegated) {
          const meta = cached;
          delegatedEntries.set(planId, meta);
          matched.push([planId, meta]);
        } else {
          delegatedEntries.delete(planId);
        }
      } catch {
        candidates.delete(name);
        delegatedEntries.delete(planId);
        /* Match unavailable/corrupt legacy discovery. */
      }
    }
    noteDiagnosticPhase('plan.catalog', { hits, misses, ms: performance.now() - started });
    lastDirToken = dirToken;
    lastJsonCount = names.length;
    return yield* hydrateFiltered(matched, scope);
  }

  return {
    read(filter = null) {
      if (pending) {
        // A synchronous authority lookup owns its current observation. Invalidate
        // the incomplete inventory before restarting and close any open file.
        pending.steps.return();
        pending = null;
        candidates.clear();
        delegatedEntries.clear();
      }
      const steps = readSteps(filter);
      let next = steps.next();
      while (!next.done) next = steps.next();
      return next.value;
    },
    async readAsync(filter = null) {
      while (pending) await pending.finished;
      const steps = readSteps(filter);
      const { promise: finished, resolve } = Promise.withResolvers();
      const scan = { steps, finished };
      pending = scan;
      try {
        let deadline = performance.now() + 5;
        let next = steps.next();
        for (; !next.done; next = steps.next()) {
          if (performance.now() >= deadline) {
            await setImmediate();
            if (pending !== scan) return this.readAsync(filter);
            deadline = performance.now() + 5;
          }
        }
        return next.value;
      } finally {
        steps.return();
        if (pending === scan) pending = null;
        resolve();
      }
    },
  };
}
