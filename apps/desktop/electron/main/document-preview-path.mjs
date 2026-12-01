import { closeSync, constants, fstatSync, openSync, readSync, realpathSync, statSync } from 'node:fs';
import path from 'node:path';

const privateDirectories = new Set(['.peer-agent', '.git', '.ssh', '.gnupg', '.aws', '.kube', '.azure', '.docker',
  'keychain', 'keychains', 'keyrings', 'credentials', 'credential-store', 'secrets', 'serviceaccounts']);
const runtimeDirectories = new Set(['auth', 'browser-artifacts', 'cache', 'conversations', 'credential-vault', 'goal-plans',
  'mcp', 'models', 'project-runtime', 'projects', 'secrets', 'shell-artifacts', 'sqlite', 'storage']);
const privateNames = /^(?:\.netrc|_netrc|\.npmrc|\.pypirc|\.git-credentials|\.env(?:\..+)?|id_(?:rsa|ed25519|ecdsa|dsa)|shadow|master\.passwd|.*\.(?:key|pem|p12|pfx|keychain|keychain-db))$/iu;

export function insideDocumentRoot(root, target) {
  const relative = path.relative(root, target);
  return relative !== '..' && !relative.startsWith(`..${path.sep}`) && !path.isAbsolute(relative);
}

export function createDocumentPathPolicy({ dataHome, realpath = realpathSync } = {}) {
  let physicalDataHome;
  try { if (dataHome) physicalDataHome = realpath(dataHome); } catch {}
  return function isProtected(target, taskRoot) {
    const parts = target.toLowerCase().split(/[\\/]/).filter(Boolean);
    const runtimeRoot = [dataHome, physicalDataHome].find(root => root && insideDocumentRoot(root, target));
    const taskDirectories = ['goal-plans', 'worktrees'];
    const taskLocal = taskRoot && runtimeRoot && taskRoot !== path.join(runtimeRoot, ...taskDirectories)
      && insideDocumentRoot(path.join(runtimeRoot, ...taskDirectories), taskRoot)
      && insideDocumentRoot(taskRoot, target);
    if (runtimeRoot && !taskLocal) {
      const internal = path.relative(runtimeRoot, target).toLowerCase().split(path.sep);
      if (internal.length <= 1 || runtimeDirectories.has(internal[0]) || internal[0].startsWith('.')) return true;
    }
    const checked = taskLocal ? path.relative(taskRoot, target).toLowerCase().split(/[\\/]/) : parts;
    return checked.some(part => privateDirectories.has(part.replace(/[ .]+$/u, '')) || privateNames.test(part.replace(/[ .]+$/u, '')))
      || /(?:^|\/)(?:\.config\/(?:gh|gcloud|op)|appdata\/(?:local|roaming)\/(?:1password|bitwarden))(?:\/|$)/u.test(parts.join('/'))
      || /^(?:\/(?:private\/)?etc\/(?:ssh|ssl|sudoers)(?:\/|$)|\/(?:proc|sys|dev)(?:\/|$))/u.test(target.toLowerCase());
  };
}

export function samePreviewFile(left, right) {
  return left.dev === right.dev && left.ino === right.ino;
}

function previewChanged() {
  return Object.assign(new Error('source_changed'), { code: 'PREVIEW_SOURCE_CHANGED' });
}

/** Read a bounded snapshot from the same regular file that the host authorized. */
export function readPreviewBytes(target, expected, limit) {
  const fd = openSync(target, constants.O_RDONLY | (constants.O_NOFOLLOW ?? 0) | (constants.O_NONBLOCK ?? 0));
  try {
    const info = fstatSync(fd);
    if (!info.isFile() || !samePreviewFile(info, expected) || realpathSync(target) !== target
      || !samePreviewFile(statSync(target), expected)) throw previewChanged();
    const buffer = Buffer.alloc(Math.min(info.size, limit) + 1);
    let offset = 0;
    while (offset < buffer.length) {
      const count = readSync(fd, buffer, offset, buffer.length - offset, offset);
      if (count === 0) break;
      offset += count;
    }
    const after = fstatSync(fd);
    if (offset <= limit && (after.size !== offset || after.mtimeMs !== info.mtimeMs)) throw previewChanged();
    return buffer.subarray(0, offset);
  } finally {
    closeSync(fd);
  }
}
