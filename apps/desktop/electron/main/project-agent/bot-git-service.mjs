import { execFile } from 'node:child_process';
import { lstat, mkdir, readFile, readdir, realpath, rename, writeFile } from 'node:fs/promises';
import { basename, isAbsolute, join, relative, resolve, sep } from 'node:path';
import { createWorkPanelGitRead } from '@peer-agent/runtime-node/git-read';
import { presentWorkPanelGit, summarizeWorkPanelGit } from './work-panel-git-status.mjs';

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

async function listRefs(repo) {
  const output = await runGit(repo.directory, ['for-each-ref', '--format=%(refname)%09%(committerdate:unix)%09%(symref)', LOCAL, REMOTE], repo);
  return output.split('\n').flatMap(line => {
    if (!line) return [];
    const [ref, date, symbolic] = line.split('\t');
    if (!ref || symbolic) return [];
    const kind = ref.startsWith(LOCAL) ? 'local' : ref.startsWith(REMOTE) ? 'remote' : '';
    if (!kind) return [];
    const committerDate = Number(date);
    return [{ ref, name: refLabel(ref), kind, committerDate: Number.isFinite(committerDate) ? committerDate : 0 }];
  });
}

async function availableBranches(repo) {
  return (await listRefs(repo)).map(row => row.ref);
}

function basesFile(home, workspaceId) {
  return home && isScopeKey(workspaceId) ? join(home, 'projects', workspaceId, 'git-default-bases.json') : '';
}

async function readBases(home, workspaceId) {
  const file = basesFile(home, workspaceId);
  if (!file) return {};
  try {
    const raw = await readFile(file, 'utf8');
    if (raw.length > 65536) return {};
    const parsed = JSON.parse(raw);
    if (parsed?.schemaVersion !== 1 || !parsed.bases || typeof parsed.bases !== 'object' || Array.isArray(parsed.bases)) return {};
    const bases = {};
    for (const [key, value] of Object.entries(parsed.bases)) {
      if ((key === '.' || isChildRepoKey(key)) && isSafeRef(value)) bases[key] = value;
    }
    return bases;
  } catch { return {}; }
}

async function writeBase(home, workspaceId, repoKey, baseRef) {
  const file = basesFile(home, workspaceId);
  if (!file) throw fail('resource_unavailable');
  const bases = await readBases(home, workspaceId);
  if (Object.keys(bases).length >= 32 && !Object.hasOwn(bases, repoKey)) throw fail('git_unavailable');
  bases[repoKey] = baseRef;
  await mkdir(join(home, 'projects', workspaceId), { recursive: true });
  const temp = `${file}.${process.pid}.tmp`;
  await writeFile(temp, `${JSON.stringify({ schemaVersion: 1, bases })}\n`);
  await rename(temp, file);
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

const OBSERVATION_TTL_MS = 1500;
const CACHE_LIMIT = 128;

async function stamp(path, directory = false) {
  try {
    const info = await lstat(path, { bigint: true });
    if (info.isSymbolicLink() || (directory && !info.isDirectory())) throw fail('invalid_repository');
    return `${info.dev}:${info.ino}:${info.size}:${info.mtimeNs}:${info.ctimeNs}`;
  } catch (error) { if (error.code === 'ENOENT') return 'missing'; throw error; }
}

async function bindingStamp(repo) {
  const marks = await Promise.all([
    stamp(join(repo.directory, '.git')),
    stamp(join(repo.gitDir, 'commondir')),
    ...[...new Set([repo.directory, repo.gitDir, repo.commonDir])].map(async dir => {
      if (await realpath(dir) !== dir) throw fail('invalid_repository');
      const { dev, ino } = await lstat(dir, { bigint: true });
      return `${dev}:${ino}`;
    }),
  ]);
  return marks.join('|');
}

function remember(cache, key, value) {
  cache.delete(key);
  cache.set(key, value);
  if (cache.size > CACHE_LIMIT) cache.delete(cache.keys().next().value);
}

/** @typedef {import('@peer-agent/protocol').BotGitOverview} BotGitOverview */
/** @typedef {import('@peer-agent/protocol').BotGitBranches} BotGitBranches */
/** @typedef {import('@peer-agent/protocol').BotGitMutation} BotGitMutation */

export function createBotGitService({ resolveWorkspaceRoot, withUserDirectoryMutation,
  scopeRevision = () => '', clock = Date.now, dataHome = '' }) {
  if (typeof withUserDirectoryMutation !== 'function') throw new TypeError('Git mutation requires resource admission');
  const readStatus = createWorkPanelGitRead({ timeoutMs: 3000, maxBytes: 512 * 1024 });
  const mutations = new Set();
  const discoveries = new Map();
  const observations = new Map();
  const scopes = new Map();

  function invalidate(root) {
    discoveries.delete(root);
    for (const [directory, entry] of observations) {
      if (inside(root, directory) || inside(root, entry.commonDir)) observations.delete(directory);
    }
  }

  function currentScope(workspaceId) {
    const root = resolveWorkspaceRoot(workspaceId);
    const revision = root && scopeRevision(workspaceId);
    const previous = scopes.get(workspaceId);
    if (previous && (root !== previous.root || revision !== previous.revision)) invalidate(previous.root);
    if (root && revision != null) remember(scopes, workspaceId, { root, revision });
    else scopes.delete(workspaceId);
    return { root, revision };
  }

  async function scope(payload, ...keys) {
    const fields = ['workspaceId', ...keys];
    if (!payload || typeof payload !== 'object' || Array.isArray(payload)
      || Object.keys(payload).length !== fields.length || fields.some(key => !Object.hasOwn(payload, key))
      || !isScopeKey(payload.workspaceId)) throw fail('invalid_workspace');
    const { workspaceId } = payload;
    const { root, revision } = currentScope(workspaceId);
    if (revision == null || typeof root !== 'string' || !isAbsolute(root) || /[\x00\r\n]/u.test(root)) throw fail('invalid_workspace');
    async function assertCurrent() {
      const canonical = await realpath(root);
      const latest = currentScope(workspaceId);
      if (canonical !== root || latest.root !== root || latest.revision !== revision) throw fail('invalid_workspace');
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

  async function discoverForRead(root) {
    const rootStamp = await stamp(root, true);
    const previous = discoveries.get(root);
    if (previous?.rootStamp === rootStamp) {
      if (!previous.repos) return previous.flight;
      if (previous.expires > clock() && (await Promise.all(previous.repos.map(async repo => {
        try { return await bindingStamp(repo) === repo.binding; } catch { return false; }
      }))).every(Boolean) && discoveries.get(root) === previous) return previous.repos;
      // Concurrent callers can finish the filesystem checks in either order.
      if (discoveries.get(root) !== previous) return discoverForRead(root);
    }
    const entry = { rootStamp, expires: 0 };
    entry.flight = discover(root).then(repos => Promise.all(repos.map(async repo => ({
      ...repo, binding: await bindingStamp(repo),
    })))).then(repos => {
      if (discoveries.get(root) !== entry) throw fail(fallbackError);
      entry.repos = repos;
      entry.expires = clock() + OBSERVATION_TTL_MS;
      return repos;
    }).catch(error => {
      if (discoveries.get(root) === entry) discoveries.delete(root);
      throw error;
    });
    remember(discoveries, root, entry);
    return entry.flight;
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

  async function observe(repo) {
    const raw = await readStatus({ path: repo.directory }, { worktree: repo, authorize: async directory => {
      if (![repo.directory, repo.gitDir, repo.commonDir].includes(directory)) throw fail('invalid_repository');
    } });
    const status = summarizeWorkPanelGit(raw);
    const { branch, detached, unborn, headShort, changedCount, stagedCount, unstagedCount, untrackedCount, clean } = status;
    const upstream = /(?:^|\0)# branch\.upstream ([^\0]+)/u.exec(raw.records)?.[1] ?? null;
    const counts = /(?:^|\0)# branch\.ab \+(\d+) -(\d+)\0/u.exec(raw.records);
    const defaultRef = await defaultBranch(repo);
    let compareRef = counts ? upstream : null;
    let ahead = counts ? Number(counts[1]) : null;
    let behind = counts ? Number(counts[2]) : null;
    if (!counts && !unborn && defaultRef?.startsWith('refs/')) {
      const fallback = await optionalGit(repo.directory, ['rev-list', '--left-right', '--count', `HEAD...${defaultRef}`, '--'], repo);
      if (/^\d+\s+\d+$/u.test(fallback ?? '')) {
        [ahead, behind] = fallback.split(/\s+/).map(Number);
        compareRef = refLabel(defaultRef);
      }
    }
    return { status, overview: { branch, detached, unborn, headShort, upstream, defaultRef: refLabel(defaultRef),
      compareRef, ahead, behind, changedCount, stagedCount, unstagedCount, untrackedCount, clean } };
  }

  async function observeShared(repo, assertCurrent) {
    const { directory, gitDir, commonDir, binding } = repo;
    if (await bindingStamp(repo) !== binding) throw fail('invalid_repository');
    const stateStamp = () => Promise.all([
      join(gitDir, 'HEAD'), join(gitDir, 'index'), join(gitDir, 'config.worktree'),
      join(commonDir, 'config'), join(commonDir, 'packed-refs'),
    ].map(file => stamp(file))).then(parts => parts.join('|'));
    const state = await stateStamp();
    await assertCurrent();
    let entry = observations.get(directory);
    if (!entry || entry.binding !== binding || entry.state !== state || (entry.settled && entry.expires <= clock())) {
      const fresh = { binding, state, commonDir, settled: false, expires: 0 };
      const current = () => observations.get(directory) === fresh;
      fresh.flight = observe(repo).then(async observation => {
        if (!current() || await bindingStamp(repo) !== binding || await stateStamp() !== state || !current()) {
          throw fail(fallbackError);
        }
        fresh.settled = true;
        fresh.expires = clock() + OBSERVATION_TTL_MS;
        return { ...observation, current };
      }).catch(error => {
        if (current()) observations.delete(directory);
        throw error;
      });
      entry = fresh;
      remember(observations, directory, entry);
    }
    return entry.flight;
  }

  async function readScope(payload) {
    const refresh = Object.hasOwn(payload ?? {}, 'refresh');
    if (refresh && payload.refresh !== true) throw fail('invalid_workspace');
    const admitted = await scope(payload, ...(refresh ? ['refresh'] : []));
    if (refresh) invalidate(admitted.root);
    return admitted;
  }

  /** @returns {Promise<BotGitOverview>} */
  async function overview(payload) {
    try {
      const { root, assertCurrent } = await readScope(payload);
      const repositories = await discoverForRead(root);
      await assertCurrent();
      const results = await Promise.allSettled(repositories.map(async repo => ({
        repo, observation: await observeShared(repo, assertCurrent),
      })));
      await assertCurrent();
      const repos = results.flatMap(result => {
        if (result.status !== 'fulfilled' || !result.value.observation.current()) return [];
        const { repo, observation } = result.value;
        return [{ repoKey: repo.repoKey, name: repo.name, ...observation.overview }];
      });
      if (repositories.length && !repos.length) return { ok: false, code: fallbackError };
      const bases = await readBases(dataHome, payload.workspaceId);
      return { ok: true, mode: !repos.length ? 'none' : repos[0].repoKey === '.' ? 'single' : 'multi', repos,
        ...(Object.keys(bases).length ? { defaultBases: bases } : {}) };
    } catch (error) { return { ok: false, code: operationError(error) }; }
  }

  async function readGitStatus(payload) {
    const unavailable = kind => ({ kind, isGitRepo: false, observedAt: new Date().toISOString() });
    try {
      const { root, assertCurrent } = await readScope(payload);
      const [repo] = await discoverForRead(root);
      await assertCurrent();
      if (repo?.repoKey !== '.') return unavailable('not-git');
      const { status, current } = await observeShared(repo, assertCurrent);
      const result = await presentWorkPanelGit(status, root);
      if (await bindingStamp(repo) !== repo.binding) return unavailable('unavailable');
      await assertCurrent();
      if (!current()) return unavailable('unavailable');
      return result;
    } catch (error) {
      return unavailable(error?.gitCode === 'invalid_workspace' ? 'invalid-workspace' : 'unavailable');
    }
  }

  /** @returns {Promise<BotGitBranches>} */
  async function branches(payload) {
    try {
      const { root, assertCurrent } = await scope(payload, 'repoKey');
      const repo = await repository(root, payload.repoKey);
      const [listed, branch, defaultRef] = await Promise.all([
        listRefs(repo), optionalGit(repo.directory, ['symbolic-ref', '--quiet', 'HEAD'], repo), defaultBranch(repo),
      ]);
      await assertCurrent();
      return { ok: true, current: refLabel(branch), defaultRef: refLabel(defaultRef),
        localBranches: listed.filter(row => row.kind === 'local').map(row => row.name),
        remoteBranches: listed.filter(row => row.kind === 'remote').map(row => row.name),
        candidates: listed.map(({ name, kind, committerDate }) => ({ name, kind, committerDate })) };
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
          finally { invalidate(commonDir); observations.delete(directory); }
        });
      } finally { mutations.delete(commonDir); }
    } catch (error) { return { ok: false, code: operationError(error) }; }
  }

  /** @returns {Promise<import('@peer-agent/protocol').BotGitSetBaseResult>} */
  async function setDefaultBase(payload) {
    try {
      const { root, assertCurrent } = await scope(payload, 'repoKey', 'baseRef');
      if (!isSafeRef(payload.baseRef)) throw fail('invalid_start_point');
      const repo = await repository(root, payload.repoKey);
      const listed = await listRefs(repo);
      const hit = listed.find(row => row.name === payload.baseRef || row.ref === payload.baseRef);
      if (!hit || !await resolveCommit(repo, hit.ref)) throw fail('invalid_start_point');
      await assertCurrent();
      await writeBase(dataHome, payload.workspaceId, payload.repoKey, hit.name);
      return { ok: true, baseRef: hit.name };
    } catch (error) { return { ok: false, code: operationError(error) }; }
  }

  return { overview, branches, readGitStatus, containsDocumentWorktree, setDefaultBase,
    invalidateWorkspace(workspaceId) {
      const previous = scopes.get(workspaceId);
      if (previous) invalidate(previous.root);
      scopes.delete(workspaceId);
    }, switchBranch: payload => mutate(payload, false), createBranch: payload => mutate(payload, true) };
}
