import { appendFile, mkdir, rename, stat, unlink } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';

const MAX_BYTES = 256 * 1024;
const KEEP = 3;

/** Fixed local log. PEER_AGENT_HOME keeps rehearsal off the real home. */
export function obligationLogPath(env = process.env, home = os.homedir()) {
  const root = typeof env.PEER_AGENT_HOME === 'string' && env.PEER_AGENT_HOME.trim()
    ? env.PEER_AGENT_HOME.trim()
    : path.join(home, '.peer-agent');
  return path.join(root, 'logs', 'obligation.log');
}

async function ignoreMissing(operation) {
  try { return await operation(); }
  catch (error) { if (error?.code !== 'ENOENT') throw error; }
}

async function rotateLogFile(file, keep) {
  await ignoreMissing(() => unlink(`${file}.${keep}`));
  for (let index = keep - 1; index >= 1; index -= 1) {
    await ignoreMissing(() => rename(`${file}.${index}`, `${file}.${index + 1}`));
  }
  await ignoreMissing(() => rename(file, `${file}.1`));
}

export function createRotatingLineLog({ file, maxBytes = MAX_BYTES, keep = KEEP, maxLineLength = 2000, deduplicate = false } = {}) {
  const queue = [];
  let draining = null;
  async function drain() {
    try {
      await mkdir(path.dirname(file), { recursive: true });
      let size = (await ignoreMissing(() => stat(file)))?.size ?? 0;
      while (queue.length) {
        const line = queue.shift();
        const bytes = Buffer.byteLength(line);
        if (size > 0 && size + bytes > maxBytes) {
          await rotateLogFile(file, keep);
          size = 0;
        }
        await appendFile(file, line, 'utf8');
        size += bytes;
      }
    } catch {
      // Best-effort diagnostics. Canonical audit records use the coordination journal.
      queue.length = 0;
    } finally {
      draining = null;
    }
  }
  function write(line) {
    const safe = String(line).replace(/[\r\n]/g, ' ').slice(0, maxLineLength) + '\n';
    if (queue.length < 256 && (!deduplicate || queue.at(-1) !== safe)) queue.push(safe);
    return draining ??= drain();
  }
  write.flush = () => draining;
  return write;
}

const obligationWriters = new Map();

export function flushObligationLog(env = process.env) {
  return obligationWriters.get(obligationLogPath(env))?.flush();
}

function compact(value) {
  if (typeof value === 'string') return value.slice(0, 200);
  if (typeof value === 'number' || typeof value === 'boolean' || value == null) return value;
  if (Array.isArray(value) && value.every(item => typeof item === 'string')) return value.slice(0, 40).map(item => item.slice(0, 80));
  return undefined;
}

/** Names, ids, and refusal codes only. Tool arguments and file contents stay out. */
export function appendObligationLog(record, env = process.env) {
  if (record?.event === 'list' && record.raw === 0 && record.count === 0 && !record.reason?.length && !record.code) return;
  const body = { at: new Date().toISOString() };
  for (const [key, value] of Object.entries(record || {})) {
    const safe = compact(value);
    if (safe !== undefined) body[key] = safe;
  }
  const file = obligationLogPath(env);
  let write = obligationWriters.get(file);
  if (!write) {
    write = createRotatingLineLog({ file });
    obligationWriters.set(file, write);
  }
  return write(JSON.stringify(body));
}
