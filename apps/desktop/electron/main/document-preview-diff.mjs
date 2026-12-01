import { realpathSync } from 'node:fs';
import path from 'node:path';
import { formatPatch, structuredPatch } from 'diff';
import { insideDocumentRoot } from './document-preview-path.mjs';

const regularEntry = /^100(?:644|755) (?:blob )?([a-f0-9]{40}|[a-f0-9]{64})(?: 0)?\t/u;
const failure = status => ({ ok: false, status, diffText: '' });
const binary = bytes => bytes.subarray(0, 8192).includes(0);

/** Compare the approved snapshot with this path's Git blobs. Git never reads the working bytes. */
export async function readPreviewDiff({ target, working, comparison, maxBytes, executeGit }) {
  const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !/^GIT_/i.test(key)));
  Object.assign(env, { GIT_ALLOW_PROTOCOL: '', GIT_NO_LAZY_FETCH: '1', GIT_TERMINAL_PROMPT: '0', GIT_NO_REPLACE_OBJECTS: '1' });
  const git = async (cwd, args, encoding = 'utf8') => {
    const { stdout } = await executeGit(cwd, ['--no-pager', '--no-optional-locks', '-c', 'core.fsmonitor=false', ...args],
      { env, encoding, timeout: 3000, maxBuffer: maxBytes + 1 });
    return stdout;
  };
  let repo;
  try { repo = realpathSync((await git(path.dirname(target), ['rev-parse', '--show-toplevel'])).trimEnd()); }
  catch { return failure('not_git_repo'); }
  if (!insideDocumentRoot(repo, target)) return failure('scope_denied');
  const relative = path.relative(repo, target).split(path.sep).join('/');
  const spec = `:(literal)${relative}`;

  async function blob(listing) {
    if (!listing) return Buffer.alloc(0);
    const [entry, extra] = listing.split('\0');
    const hash = regularEntry.exec(entry)?.[1];
    if (!hash || extra) throw Object.assign(new Error('unsupported_entry'), { status: 'unsupported_entry' });
    const size = Number((await git(repo, ['cat-file', '-s', hash])).trim());
    if (!Number.isSafeInteger(size) || size < 0 || size > maxBytes) throw Object.assign(new Error('too_large'), { status: 'too_large' });
    return git(repo, ['cat-file', 'blob', hash], 'buffer');
  }

  try {
    const index = await git(repo, ['ls-files', '--stage', '-z', '--', spec]);
    const indexBytes = await blob(index);
    let before = indexBytes, after = working;
    if (comparison === 'staged') {
      let head = '';
      try { head = (await git(repo, ['rev-parse', '--verify', '--quiet', 'HEAD'])).trim(); }
      catch (error) { if (error.code !== 1) throw error; }
      before = head ? await blob(await git(repo, ['ls-tree', '-z', head, '--', spec])) : Buffer.alloc(0);
      after = indexBytes;
    }
    if (binary(before) || binary(after)) return failure('binary');
    if (before.equals(after)) return { ok: true, status: 'no_changes', diffText: '' };
    const patch = structuredPatch(`a/${relative}`, `b/${relative}`, before.toString('utf8'), after.toString('utf8'),
      undefined, undefined, { timeout: 400, maxEditLength: 20_000 });
    if (!patch) return failure('too_large');
    const diffText = formatPatch({ ...patch, isGit: true });
    if (Buffer.byteLength(diffText) > maxBytes) return failure('too_large');
    return { ok: true, status: comparison === 'staged' ? 'staged' : index ? 'modified' : 'untracked', diffText };
  } catch (error) {
    return failure(error.status ?? (error.code === 'ERR_CHILD_PROCESS_STDIO_MAXBUFFER' ? 'too_large' : 'error'));
  }
}
