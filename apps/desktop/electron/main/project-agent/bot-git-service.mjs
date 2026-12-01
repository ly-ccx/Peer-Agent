import { execFile } from 'node:child_process';
import { lstat, readdir, realpath } from 'node:fs/promises';
import { basename, isAbsolute, join, relative, resolve, sep } from 'node:path';
import { createWorkPanelGitRead } from '@peer-agent/runtime-node/git-read';
import { summarizeWorkPanelGit } from './work-panel-git-status.mjs';

const REPO_LIMIT = 16;
const LOCAL = 'refs/heads/';
const REMOTE = 'refs/remotes/';
const oid = /^(?:[a-f0-9]{40}|[a-f0-9]{64})$/;
const fallbackError = 'git_unavailable';
const fail = code => Object.assign(new Error(code), { gitCode: code });
const withoutNewline = value => value.replace(/\r?\n$/, '');
const nullDevice = process.platform === 'win32' ? 'NUL' : '/dev/null';

function inside(root, destination) {
  const rel = relative(root, destination);
  return rel !== '..' && !rel.startsWith(`..${sep}`) && !isAbsolute(rel);
}

function isScopeKey(value) {
  return typeof value === 'string' && value.length > 0 && value.length <= 256
    && !/[\\/\x00-\x1f\x7f]/u.test(value) && value !== '.' && value !== '..';
}

function isChildRepoKey(value) {
  return isScopeKey(value) && !value.startsWith('.') && value !== 'node_modules';
}

function isSafeRef(value) {
  return typeof value === 'string' && value.length > 0 && value.length <= 255
    && !value.startsWith('-') && !value.startsWith('/')
    && !value.includes('..') && !value.includes('@{')
    && !/[\s\x00-\x1f\x7f~^:?*\[\\]/u.test(value);
}

function runGit(cwd, args, { gitDir, commonDir, input, writing = false } = {}) {
  const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !/^GIT_/i.test(key)));
  Object.assign(env, { GIT_ALLOW_PROTOCOL: '', GIT_TERMINAL_PROMPT: '0', GIT_NO_LAZY_FETCH: '1',
    GIT_NO_REPLACE_OBJECTS: '1', GIT_ATTR_NOSYSTEM: '1', LC_ALL: 'C', LANG: 'C' });
  if (commonDir) env.GIT_COMMON_DIR = commonDir;
  const prefix = ['--no-pager', '-c', 'core.fsmonitor=false', '-c', `core.hooksPath=${nullDevice}`,
    '-c', 'gc.auto=0', '-c', 'maintenance.auto=false', '-c', 'submodule.recurse=false'];
  if (!writing) prefix.push('--no-optional-locks');
  if (gitDir) prefix.push(`--git-dir=${gitDir}`, `--work-tree=${cwd}`);
  return new Promise((resolveOutput, reject) => {
    const child = execFile('git', [...prefix, ...args], {
      cwd, env, windowsHide: true, timeout: writing ? 60_000 : 3_000, maxBuffer: 4 * 1024 * 1024,
    }, (error, stdout, stderr) => {
      if (error) reject(Object.assign(error, { stderr }));
      else resolveOutput(withoutNewline(stdout));
    });
    child.stdin.on('error', () => {});
    child.stdin.end(input);
  });
}

async function optionalGit(dir, args, options) {
  try { return await runGit(dir, args, options); }
  catch (error) { if (error.code !== 1 && error.code !== 128) throw error; return null; }
}

async function probe(root, directory) {
  const info = await lstat(directory);
  if (!info.isDirectory() || info.isSymbolicLink() || await realpath(directory) !== directory || !inside(root, directory)) return null;
  let marker;
  try { marker = await lstat(join(directory, '.git')); }
  catch (error) { if (error.code === 'ENOENT') return null; throw error; }
  if (!marker.isDirectory() && !marker.isFile()) return null;
  const [top, meta, shared] = await runGit(directory, ['rev-parse', '--path-format=absolute', '--show-toplevel',
    '--absolute-git-dir', '--git-common-dir']).then(output => output.split(/\r?\n/));
  if (!top || !meta || !shared) throw fail(fallbackError);
  const [worktree, gitDir, commonDir] = await Promise.all([top, meta, shared].map(path => realpath(resolve(directory, path))));
  if (worktree !== directory || !inside(root, gitDir) || !inside(root, commonDir)) return null;
  return { directory, gitDir, commonDir };
}

function refLabel(ref) {
  return ref?.replace(/^refs\/(heads|remotes)\//, '') ?? null;
}

function defaultBranch(repo) {
  return optionalGit(repo.directory, ['symbolic-ref', '--quiet', `${REMOTE}origin/HEAD`], repo);
}

async function availableBranches(repo) {
  const output = await runGit(repo.directory, ['for-each-ref', '--format=%(refname)%09%(symref)', LOCAL, REMOTE], repo);
  return output.split('\n').flatMap(line => {
    const [ref, symbolic] = line.split('\t');
    return ref && !symbolic ? [ref] : [];
  });
}

async function resolveCommit(repo, ref) {
  const commit = await optionalGit(repo.directory, ['rev-parse', '--verify', '--quiet', '--end-of-options', `${ref}^{commit}`], repo);
  return commit && oid.test(commit) ? commit : null;
}

async function checkoutFilterOverrides(repo, destination) {
  const configured = await optionalGit(repo.directory, ['config', '--includes', '--null', '--name-only',
    '--get-regexp', '^filter\\..*\\.(clean|smudge|process|required)$'], repo);
  if (!configured) return [];
  const drivers = new Set(configured.split('\0').filter(Boolean).map(key => key.slice(7, key.lastIndexOf('.'))));
  if (drivers.size > 128 || [...drivers].some(name => !name || name.length > 128 || /[\x00-\x1f\x7f=]/u.test(name))) {
    throw fail('external_filter');
  }
  const [index, tree] = await Promise.all([
    runGit(repo.directory, ['ls-files', '--cached', '-z', '--'], repo),
    runGit(repo.directory, ['ls-tree', '-r', '--name-only', '-z', destination, '--'], repo),
  ]);
  const paths = [...new Set(`${index}${tree}`.split('\0').filter(Boolean))];
  if (paths.length) {
    const input = `${paths.join('\0')}\0`;
    const attributes = await Promise.all([[], ['--cached'], [`--source=${destination}`]].map(options =>
      runGit(repo.directory, ['check-attr', ...options, '--stdin', '-z', 'filter'], { ...repo, input })));
    if (attributes.some(result => result.split('\0').some((field, i) => i % 3 === 2 && drivers.has(field)))) {
      throw fail('external_filter');
    }
  }
  // Keep external drivers inert if attributes change after the preflight.
  return [...drivers].flatMap(name => ['clean', 'smudge', 'process', 'required'].flatMap(setting =>
    ['-c', `filter.${name}.${setting}=${setting === 'required' ? 'true' : ''}`]));
}

function operationError(error) {
  if (error.gitCode) return error.gitCode;
  const stderr = error.stderr ?? '';
  if (/would be overwritten|would be removed|local changes|needs merge|resolve your current index|unmerged/i.test(stderr)) return 'worktree_conflict';
  if (/already (checked out|used by worktree)/i.test(stderr)) return 'branch_in_use';
  if (/already exists/i.test(stderr)) return 'branch_exists';
  if (error.killed) return 'outcome_unknown';
  return fallbackError;
}

/** @typedef {import('@peer-agent/protocol').BotGitOverview} BotGitOverview */
/** @typedef {import('@peer-agent/protocol').BotGitBranches} BotGitBranches */
/** @typedef {import('@peer-agent/protocol').BotGitMutation} BotGitMutation */

export function createBotGitService({ resolveWorkspaceRoot, withUserDirectoryMutation }) {
  if (typeof withUserDirectoryMutation !== 'function') throw new TypeError('Git mutation requires resource admission');
  const readStatus = createWorkPanelGitRead({ timeoutMs: 3000, maxBytes: 512 * 1024 });
  const mutations = new Set();

  async function scope(payload, ...keys) {
    const fields = ['workspaceId', ...keys];
    if (!payload || typeof payload !== 'object' || Array.isArray(payload)
      || Object.keys(payload).length !== fields.length || fields.some(key => !Object.hasOwn(payload, key))
      || !isScopeKey(payload.workspaceId)) throw fail('invalid_workspace');
    const { workspaceId } = payload;
    const root = resolveWorkspaceRoot(workspaceId);
    if (typeof root !== 'string' || !isAbsolute(root) || /[\x00\r\n]/u.test(root)) throw fail('invalid_workspace');
    async function assertCurrent() {
      if (await realpath(root) !== root || resolveWorkspaceRoot(workspaceId) !== root) throw fail('invalid_workspace');
    }
    await assertCurrent();
    return { root, assertCurrent };
  }

  async function discover(root) {
    const single = await probe(root, root);
    if (single) return [{ repoKey: '.', name: basename(root) || root, ...single }];
    const children = (await readdir(root, { withFileTypes: true }))
      .filter(row => row.isDirectory() && isChildRepoKey(row.name)).map(row => row.name).sort();
    const matches = [];
    for (let index = 0; index < children.length && matches.length < REPO_LIMIT; index += 8) {
      const batch = await Promise.all(children.slice(index, index + 8).map(async name => {
        try {
          const repo = await probe(root, join(root, name));
          return repo ? { repoKey: name, name, ...repo } : null;
        } catch { return null; }
      }));
      matches.push(...batch.filter(Boolean));
    }
    return matches.slice(0, REPO_LIMIT);
  }

  async function containsDocumentWorktree(workspaceId, target) {
    const { root, assertCurrent } = await scope({ workspaceId });
    const repos = await discover(root);
    const lists = await Promise.allSettled(repos.map(repo =>
      runGit(repo.directory, ['worktree', 'list', '--porcelain', '-z'], repo)));
    await assertCurrent();
    for (const [index, result] of lists.entries()) {
      if (result.status !== 'fulfilled') continue;
      const repo = repos[index];
      for (const field of result.value.split('\0')) {
        if (!field.startsWith('worktree ')) continue;
        try {
          const candidate = await realpath(field.slice(9));
          if (candidate === repo.directory || !inside(candidate, target)) continue;
          const marker = await lstat(join(candidate, '.git'));
          if (!marker.isFile() || marker.isSymbolicLink()) continue;
          const [top, gitDir, common] = (await runGit(candidate, ['rev-parse', '--path-format=absolute',
            '--show-toplevel', '--absolute-git-dir', '--git-common-dir'])).split(/\r?\n/);
          if (await realpath(top) === candidate && await realpath(common) === repo.commonDir
            && inside(join(repo.commonDir, 'worktrees'), await realpath(gitDir))) return true;
        } catch { /* Removed or unavailable worktree. */ }
      }
    }
    return false;
  }

  async function repository(root, repoKey) {
    if (repoKey !== '.' && !isChildRepoKey(repoKey)) throw fail('invalid_repository');
    const repo = (await discover(root)).find(item => item.repoKey === repoKey);
    if (!repo) throw fail('invalid_repository');
    return repo;
  }

  async function observe(repo, assertCurrent) {
    const status = summarizeWorkPanelGit(await readStatus({ path: repo.directory }, { authorize: async directory => {
      await assertCurrent();
      if (![repo.directory, repo.gitDir, repo.commonDir].includes(directory)) throw fail('invalid_repository');
    } }));
    const { branch, detached, unborn, headShort, changedCount, stagedCount, unstagedCount, untrackedCount, clean } = status;
    const [upstream, defaultRef] = await Promise.all([
      branch && !unborn ? optionalGit(repo.directory, ['rev-parse', '--symbolic-full-name', '@{upstream}'], repo) : null,
      defaultBranch(repo),
    ]);
    let compareRef = null, ahead = null, behind = null;
    if (!unborn) {
      for (const ref of new Set([upstream, defaultRef])) {
        if (!ref?.startsWith('refs/')) continue;
        const counts = await optionalGit(repo.directory, ['rev-list', '--left-right', '--count', `HEAD...${ref}`, '--'], repo);
        if (!/^\d+\s+\d+$/u.test(counts ?? '')) continue;
        [ahead, behind] = counts.split(/\s+/).map(Number);
        compareRef = refLabel(ref);
        break;
      }
    }
    return { repoKey: repo.repoKey, name: repo.name, branch, detached, unborn, headShort,
      upstream: refLabel(upstream), defaultRef: refLabel(defaultRef), compareRef, ahead, behind,
      changedCount, stagedCount, unstagedCount, untrackedCount, clean };
  }

  /** @returns {Promise<BotGitOverview>} */
  async function overview(payload) {
    try {
      const { root, assertCurrent } = await scope(payload);
      const repositories = await discover(root);
      const results = await Promise.allSettled(repositories.map(repo => observe(repo, assertCurrent)));
      const repos = results.flatMap(result => result.status === 'fulfilled' ? [result.value] : []);
      await assertCurrent();
      if (repositories.length && !repos.length) return { ok: false, code: fallbackError };
      return { ok: true, mode: !repos.length ? 'none' : repos[0].repoKey === '.' ? 'single' : 'multi', repos };
    } catch (error) { return { ok: false, code: operationError(error) }; }
  }

  /** @returns {Promise<BotGitBranches>} */
  async function branches(payload) {
    try {
      const { root, assertCurrent } = await scope(payload, 'repoKey');
      const repo = await repository(root, payload.repoKey);
      const [refs, branch, defaultRef] = await Promise.all([
        availableBranches(repo), optionalGit(repo.directory, ['symbolic-ref', '--quiet', 'HEAD'], repo), defaultBranch(repo),
      ]);
      await assertCurrent();
      return { ok: true, current: refLabel(branch), defaultRef: refLabel(defaultRef),
        localBranches: refs.filter(ref => ref.startsWith(LOCAL)).map(refLabel),
        remoteBranches: refs.filter(ref => ref.startsWith(REMOTE)).map(refLabel) };
    } catch (error) { return { ok: false, code: operationError(error) }; }
  }

  /** @returns {Promise<BotGitMutation>} */
  async function mutate(payload, create) {
    try {
      const { root, assertCurrent } = await scope(payload, 'repoKey', ...(create ? ['name', 'startPoint'] : ['branch']));
      const name = create ? payload.name : payload.branch;
      if (!isSafeRef(name) || (create && name.startsWith('refs/'))) throw fail('invalid_branch');
      if (create && !isSafeRef(payload.startPoint)) throw fail('invalid_start_point');
      const repo = await repository(root, payload.repoKey);
      const { directory, commonDir } = repo;
      if (mutations.has(commonDir)) throw fail('repository_busy');
      mutations.add(commonDir);
      try {
        const refs = await availableBranches(repo);
        let destination, args, branch;
        if (create) {
          if (!await optionalGit(directory, ['check-ref-format', '--branch', name], repo)) throw fail('invalid_branch');
          if (refs.includes(`${LOCAL}${name}`)) throw fail('branch_exists');
          const start = payload.startPoint;
          const ref = refs.find(value => value === start)
            ?? refs.find(value => value === `${LOCAL}${start}`)
            ?? refs.find(value => value === `${REMOTE}${start}`);
          destination = ref || (start === 'HEAD' || oid.test(start) ? start : null);
          branch = name;
        } else {
          const exactLocal = name.startsWith(LOCAL) ? name : `${LOCAL}${name}`;
          const exactRemote = name.startsWith(REMOTE) ? name : `${REMOTE}${name}`;
          if (refs.includes(exactLocal) && !name.startsWith(REMOTE)) {
            destination = exactLocal;
            branch = refLabel(destination);
            args = ['--', branch];
          } else if (refs.includes(exactRemote)) {
            destination = exactRemote;
            branch = exactRemote.slice(REMOTE.length).split('/').slice(1).join('/');
            if (!branch || refs.includes(`${LOCAL}${branch}`)) throw fail('branch_exists');
            args = ['--track', '--', exactRemote];
          } else throw fail('branch_missing');
        }
        const commit = destination && await resolveCommit(repo, destination);
        if (!commit) throw fail(create ? 'invalid_start_point' : 'branch_missing');
        if (create) args = ['--no-track', '-c', name, '--', commit];
        const filterOverrides = await checkoutFilterOverrides(repo, commit);
        const current = await probe(root, directory);
        if (current?.gitDir !== repo.gitDir || current?.commonDir !== commonDir) throw fail('invalid_repository');
        return await withUserDirectoryMutation([...new Set([directory, commonDir])], async () => {
          try {
            await assertCurrent();
            await runGit(directory, [...filterOverrides, 'switch', '--no-guess', '--no-recurse-submodules',
              '--no-overwrite-ignore', ...args], { ...repo, writing: true });
            return { ok: true, branch };
          } catch (error) { return { ok: false, code: operationError(error) }; }
        });
      } finally { mutations.delete(commonDir); }
    } catch (error) { return { ok: false, code: operationError(error) }; }
  }

  return { overview, branches, containsDocumentWorktree, switchBranch: payload => mutate(payload, false), createBranch: payload => mutate(payload, true) };
}
