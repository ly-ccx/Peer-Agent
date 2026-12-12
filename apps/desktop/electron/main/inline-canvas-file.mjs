import { readFile, realpath, stat } from 'node:fs/promises';
import path from 'node:path';

export const INLINE_CANVAS_BYTE_LIMIT = 512 * 1024;
export const INLINE_CANVAS_IMAGE_BYTE_LIMIT = 256 * 1024;
export const INLINE_CANVAS_IMAGE_TOTAL_LIMIT = 1024 * 1024;

const TEXT_EXTENSIONS = new Set(['.html', '.htm', '.svg']);
const IMAGE_EXTENSIONS = new Set(['.png', '.jpg', '.jpeg', '.gif', '.webp', '.svg']);
const IMAGE_TYPES = {
  '.png': 'image/png',
  '.jpg': 'image/jpeg',
  '.jpeg': 'image/jpeg',
  '.gif': 'image/gif',
  '.webp': 'image/webp',
  '.svg': 'image/svg+xml',
};

const defaultIo = { realpath, stat, readFile };

function insideRoot(root, target) {
  const relative = path.relative(root, target);
  return relative === '' || (!relative.startsWith(`..${path.sep}`) && relative !== '..' && !path.isAbsolute(relative));
}

function pathDenied(file) {
  if (typeof file !== 'string' || !file.trim()) return 'INVALID_INPUT';
  if (file.includes('\0')) return 'PATH_DENIED';
  if (file.split(/[\\/]+/).includes('..')) return 'PATH_DENIED';
  return null;
}

async function authorizedRoots(roots, io) {
  const resolved = [];
  for (const root of roots) {
    if (typeof root !== 'string' || !root.trim() || root.includes('\0')) continue;
    try {
      resolved.push(await io.realpath(root));
    } catch {
      /* A missing root cannot authorize anything. */
    }
  }
  return resolved;
}

async function hydrateImages(html, directory, roots, io) {
  let used = 0;
  const replaceTag = async (tag) => {
    const match = tag.match(/\s(?:src|href|xlink:href)\s*=\s*("([^"]*)"|'([^']*)')/i);
    if (!match) return tag;
    const raw = match[2] ?? match[3] ?? '';
    const lowered = raw.trim().toLowerCase();
    if (!raw || lowered.startsWith('data:') || lowered.startsWith('blob:')) return tag;
    if (lowered.startsWith('file:') || lowered.startsWith('http:') || lowered.startsWith('https:')) {
      return tag.replace(match[0], match[0].replace(raw, ''));
    }
    if (raw.split(/[\\/]+/).includes('..') || path.isAbsolute(raw)) return tag.replace(match[0], match[0].replace(raw, ''));
    const extension = path.extname(raw).toLowerCase();
    if (!IMAGE_EXTENSIONS.has(extension)) return tag.replace(match[0], match[0].replace(raw, ''));
    const candidate = path.resolve(directory, raw);
    if (!roots.some((root) => insideRoot(root, candidate))) return tag.replace(match[0], match[0].replace(raw, ''));
    let real;
    try {
      real = await io.realpath(candidate);
    } catch {
      return tag.replace(match[0], match[0].replace(raw, ''));
    }
    if (!roots.some((root) => insideRoot(root, real))) return tag.replace(match[0], match[0].replace(raw, ''));
    let info;
    try {
      info = await io.stat(real);
    } catch {
      return tag.replace(match[0], match[0].replace(raw, ''));
    }
    if (!info.isFile() || info.size > INLINE_CANVAS_IMAGE_BYTE_LIMIT || used + info.size > INLINE_CANVAS_IMAGE_TOTAL_LIMIT) {
      return tag.replace(match[0], match[0].replace(raw, ''));
    }
    const bytes = await io.readFile(real);
    if (bytes.byteLength > INLINE_CANVAS_IMAGE_BYTE_LIMIT || used + bytes.byteLength > INLINE_CANVAS_IMAGE_TOTAL_LIMIT) {
      return tag.replace(match[0], match[0].replace(raw, ''));
    }
    used += bytes.byteLength;
    const encoded = `data:${IMAGE_TYPES[extension]};base64,${Buffer.from(bytes).toString('base64')}`;
    return tag.replace(match[0], match[0].replace(raw, encoded));
  };

  let next = '';
  const pattern = /<(?:img|image)\b[^>]*>/gi;
  let cursor = 0;
  for (const found of html.matchAll(pattern)) {
    next += html.slice(cursor, found.index ?? 0);
    next += await replaceTag(found[0]);
    cursor = (found.index ?? 0) + found[0].length;
  }
  return next + html.slice(cursor);
}

/**
 * 只读授权根内的 html / svg。超限、穿越、符号链接逃逸一律不返回正文。
 */
export async function readInlineCanvasFile({ file, roots, io = defaultIo }) {
  const denied = pathDenied(file);
  if (denied) return { ok: false, code: denied };
  const extension = path.extname(file).toLowerCase();
  if (!TEXT_EXTENSIONS.has(extension)) return { ok: false, code: 'UNSUPPORTED_TYPE' };
  const rootReals = await authorizedRoots(Array.isArray(roots) ? roots : [], io);
  if (rootReals.length === 0) return { ok: false, code: 'PATH_DENIED' };

  const candidates = path.isAbsolute(file)
    ? [file]
    : rootReals.map((root) => path.resolve(root, file));
  let sawOutside = false;
  let found = '';
  for (const candidate of candidates) {
    if (!rootReals.some((root) => insideRoot(root, candidate))) {
      sawOutside = true;
      continue;
    }
    let real;
    try {
      real = await io.realpath(candidate);
    } catch {
      continue;
    }
    if (!rootReals.some((root) => insideRoot(root, real))) {
      sawOutside = true;
      continue;
    }
    found = real;
    break;
  }
  if (!found) return { ok: false, code: sawOutside ? 'PATH_DENIED' : 'NOT_FOUND' };

  let info;
  try {
    info = await io.stat(found);
  } catch {
    return { ok: false, code: 'NOT_FOUND' };
  }
  if (!info.isFile()) return { ok: false, code: 'UNSUPPORTED_TYPE' };
  if (info.size > INLINE_CANVAS_BYTE_LIMIT) return { ok: false, code: 'OVERSIZE', bytes: info.size };

  const bytes = await io.readFile(found);
  if (bytes.byteLength > INLINE_CANVAS_BYTE_LIMIT) return { ok: false, code: 'OVERSIZE', bytes: bytes.byteLength };
  const html = bytes.toString('utf8');
  const hydrated = await hydrateImages(html, path.dirname(found), rootReals, io);
  return { ok: true, html: hydrated, bytes: bytes.byteLength, fileName: path.basename(found) };
}

export async function readInlineCanvasForWorkspace(payload, getWorkspace) {
  const workspaceId = typeof payload?.workspaceId === 'string' ? payload.workspaceId : '';
  const detail = workspaceId ? await getWorkspace(workspaceId) : null;
  const roots = [];
  if (detail?.ok && typeof detail.path === 'string') roots.push(detail.path);
  if (detail?.ok && typeof detail.scratchPath === 'string') roots.push(detail.scratchPath);
  if (Array.isArray(detail?.scratchRoots)) roots.push(...detail.scratchRoots.filter((root) => typeof root === 'string'));
  return readInlineCanvasFile({ file: payload?.file, roots });
}
