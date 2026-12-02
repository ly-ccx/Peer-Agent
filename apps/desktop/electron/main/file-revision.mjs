import { lstatSync } from 'node:fs';

// A read fence for derived local views, including atomic replacements and
// same-size writes. An unreadable source is never eligible for reuse.
export function readFileRevision(file) {
  try {
    const stat = lstatSync(file, { bigint: true });
    if (!stat.isFile()) return undefined;
    return `${stat.dev}:${stat.ino}:${stat.size}:${stat.mtimeNs}:${stat.ctimeNs}`;
  } catch (error) {
    return error.code === 'ENOENT' ? 'missing' : undefined;
  }
}
