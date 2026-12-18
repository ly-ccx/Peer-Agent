import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { EventEmitter } from 'node:events';
import { execFile, execFileSync } from 'node:child_process';
import { promisify } from 'node:util';
import test from 'node:test';
import { createBotDocumentResolver } from './bot-document-reference.mjs';
import { createFileAccessApplicationService } from './file-access-application-service.mjs';

test('Bot filename search uses only the host-resolved directory and fails closed on denial', async () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'peer-bot-search-'));
  try {
    fs.writeFileSync(path.join(root, 'visible.md'), 'body is not returned');
    const seen = [];
    const { service } = createHarness({
      resolveBotDocument: async reference => {
        seen.push(reference);
        return reference.path === '.' ? { ok: true, target: root } : { ok: false, status: 'scope_denied' };
      },
      searchWorkspaceFiles: async ({ workspacePath, query }) => ({
        workspacePath,
        files: fs.readdirSync(workspacePath)
          .filter((name) => !query || name.includes(query))
          .map((name) => ({ relPath: name, name, kind: 'file' })),
      }),
    });
    const result = await service.searchWorkspaceFiles({ workspacePath: '/forged-root', query: 'visible', documentReference: { workspaceId: 'bot', path: '.' } });
    assert.equal(result.scoped, true);
    assert.equal(result.workspacePath, root);
    assert.deepEqual(result.files, [{ relPath: 'visible.md', name: 'visible.md', kind: 'file' }]);
    assert.deepEqual(seen[0], { workspaceId: 'bot', path: '.', kind: 'directory' });
    const denied = await service.searchWorkspaceFiles({ workspacePath: root, documentReference: { workspaceId: 'bot', path: '../outside' } });
    assert.deepEqual(denied, { ok: false, status: 'scope_denied', scoped: true, files: [] });
    const unavailable = await createHarness().service.searchWorkspaceFiles({ workspacePath: root, documentReference: { workspaceId: 'bot', path: '.' } });
    assert.equal(unavailable.status, 'workspace_unavailable');
    assert.deepEqual(unavailable.files, []);
  } finally { fs.rmSync(root, { recursive: true, force: true }); }
});

class FakeWatcher extends EventEmitter {
  constructor(onChange) {
    super();
    this.onChange = onChange;
    this.closeCount = 0;
  }

  close() {
    this.closeCount += 1;
  }
}

class FakeSender extends EventEmitter {
  constructor(id) {
    super();
    this.id = id;
    this.destroyed = false;
    this.messages = [];
  }

  isDestroyed() {
    return this.destroyed;
  }

  send(channel, payload) {
    this.messages.push([channel, payload]);
  }

  destroy() {
    this.destroyed = true;
    this.emit('destroyed');
  }
}

function file(content) {
  const buffer = Buffer.isBuffer(content) ? content : Buffer.from(content);
  return { kind: 'file', buffer, size: buffer.length };
}

function directory(entries = []) {
  return { kind: 'directory', entries };
}

function createHarness(overrides = {}) {
  const nodes = new Map(overrides.nodes ?? [
    ['/ws-a', directory()],
    ['/ws-b', directory()],
  ]);
  const settings = overrides.settings ?? {
    workspaces: [{ path: '/ws-a' }, { path: '/ws-b' }],
    activeWorkspace: '/ws-a',
  };
  const gitCalls = [];
  const watchers = [];
  const written = [];
  const created = [];
  const reads = [];

  const service = createFileAccessApplicationService({
    resolveBotDocument: overrides.resolveBotDocument,
    searchWorkspaceFiles: overrides.searchWorkspaceFiles,
    getSettings: () => settings,
    pathExists: (candidate) => nodes.has(candidate),
    statPath: (candidate) => {
      const node = nodes.get(candidate);
      if (!node) throw new Error(`ENOENT: ${candidate}`);
      return {
        size: node.size ?? 0,
        isDirectory: () => node.kind === 'directory',
        isFile: () => node.kind === 'file',
      };
    },
    readDirectory: (candidate) => {
      const node = nodes.get(candidate);
      if (!node || node.kind !== 'directory') throw new Error('ENOTDIR');
      return node.entries.map((entry) => ({
        name: entry.name,
        isDirectory: () => entry.isDir,
      }));
    },
    readDirectoryBounded: overrides.disableBounded ? undefined : overrides.readDirectoryBounded ?? ((candidate, limit) => {
      const node = nodes.get(candidate);
      if (!node || node.kind !== 'directory') throw new Error('ENOTDIR');
      return { entries: node.entries.slice(0, limit).map(entry => ({ name: entry.name, isDirectory: () => entry.isDir })), truncated: node.entries.length > limit };
    }),
    readFile: (candidate) => {
      reads.push(candidate);
      const node = nodes.get(candidate);
      if (!node || node.kind !== 'file') throw new Error('ENOENT');
      return node.buffer;
    },
    writeFile: (candidate, content) => {
      written.push([candidate, content]);
      nodes.set(candidate, file(Buffer.from(String(content ?? ''), 'utf8')));
    },
    createDirectory: (candidate) => {
      created.push(candidate);
      nodes.set(candidate, directory());
    },
    watchDirectory: (candidate, options, onChange) => {
      if (overrides.watchErrorPaths?.has(candidate)) throw new Error('watch_failed');
      const watcher = new FakeWatcher(onChange);
      watcher.path = candidate;
      watcher.options = options;
      watchers.push(watcher);
      return watcher;
    },
    executeGit: async (cwd, args, options) => {
      gitCalls.push([cwd, args, options]);
      if (overrides.executeGit) return overrides.executeGit(cwd, args, options);
      throw new Error('git_not_configured');
    },
  });

  return { service, nodes, gitCalls, watchers, written, created, reads };
}

test('read-directory hides node_modules so file-tree watch cannot follow isolate symlinks', () => {
  const harness = createHarness({
    nodes: [
      ['/ws', directory([
        { name: 'src', isDir: true },
        { name: 'node_modules', isDir: true },
        { name: 'package.json', isDir: false },
      ])],
    ],
  });
  assert.deepEqual(harness.service.readDirectory({ absPath: '/ws' }), {
    ok: true,
    status: 'ok',
    entries: [
      { name: 'src', isDir: true, absPath: '/ws/src' },
      { name: 'package.json', isDir: false, absPath: '/ws/package.json' },
    ],
    resolvedFrom: undefined,
  });
});

test('watchDirectories ignores node_modules paths', () => {
  const harness = createHarness({
    nodes: [
      ['/ws', directory()],
      ['/ws/src', directory()],
      ['/ws/node_modules', directory()],
    ],
  });
  const sender = new FakeSender(11);
  assert.deepEqual(
    harness.service.watchDirectories(sender, {
      paths: ['/ws', '/ws/src', '/ws/node_modules', '/ws/node_modules/.pnpm'],
    }),
    {
      ok: true,
      watching: ['/ws', '/ws/src'],
    },
  );
  assert.equal(harness.watchers.every((watcher) => watcher.options?.recursive === false), true);
  sender.destroy();
});

test('exists and read-directory recover by relative path across known workspaces', () => {
  const harness = createHarness({
    nodes: [
      ['/ws-a', directory()],
      ['/ws-b', directory()],
      ['/ws-b/src', directory([
        { name: 'zeta.txt', isDir: false },
        { name: 'alpha', isDir: true },
        { name: 'Beta.txt', isDir: false },
      ])],
    ],
  });

  assert.deepEqual(harness.service.exists({
    absPath: '/stale/src',
    workspaceRoot: '/stale',
    relPath: '/src',
  }), {
    exists: true,
    isDir: true,
    resolvedFrom: '/ws-b',
  });
  assert.deepEqual(harness.service.readDirectory({
    absPath: '/stale/src',
    workspaceRoot: '/stale',
    relPath: '../src',
  }), {
    ok: true,
    status: 'ok',
    entries: [
      { name: 'alpha', isDir: true, absPath: '/ws-b/src/alpha' },
      { name: 'Beta.txt', isDir: false, absPath: '/ws-b/src/Beta.txt' },
      { name: 'zeta.txt', isDir: false, absPath: '/ws-b/src/zeta.txt' },
    ],
    resolvedFrom: '/ws-b',
  });
  assert.deepEqual(harness.service.exists({ absPath: 'relative/file' }), { exists: false });
  assert.deepEqual(harness.service.readDirectory({ absPath: 'relative/dir' }), {
    ok: false,
    status: 'invalid_path',
    entries: [],
    error: 'not_absolute',
  });
});

test('git diff applies working, staged, and last-commit fallbacks in order', async () => {
  const responses = new Map([
    ['rev-parse --show-toplevel', '/repo\n'],
    ['ls-files --error-unmatch -- :(literal)src/file.txt', 'src/file.txt\n'],
    ['diff --no-ext-diff --no-textconv --no-color -- :(literal)src/file.txt', ''],
    ['diff --no-ext-diff --no-textconv --no-color --staged -- :(literal)src/file.txt', ''],
    ['diff --no-ext-diff --no-textconv --no-color HEAD~1 HEAD -- :(literal)src/file.txt', 'last diff'],
  ]);
  const harness = createHarness({
    nodes: [
      ['/repo', directory()],
      ['/repo/src/file.txt', file('current')],
    ],
    executeGit: async (_cwd, args) => {
      const key = args.join(' ');
      if (!responses.has(key)) throw new Error(`unexpected git call: ${key}`);
      return { stdout: responses.get(key) };
    },
  });

  assert.deepEqual(await harness.service.getGitDiff({
    absPath: '/repo/src/file.txt',
    workspaceRoot: '/repo',
  }), {
    ok: true,
    status: 'last_commit',
    diffText: 'last diff',
    resolvedFrom: undefined,
  });
  assert.deepEqual(harness.gitCalls.map(([, args]) => args), [
    ['rev-parse', '--show-toplevel'],
    ['ls-files', '--error-unmatch', '--', ':(literal)src/file.txt'],
    ['diff', '--no-ext-diff', '--no-textconv', '--no-color', '--', ':(literal)src/file.txt'],
    ['diff', '--no-ext-diff', '--no-textconv', '--no-color', '--staged', '--', ':(literal)src/file.txt'],
    ['diff', '--no-ext-diff', '--no-textconv', '--no-color', 'HEAD~1', 'HEAD', '--', ':(literal)src/file.txt'],
  ]);
});

test('git diff handles recovered untracked files and non-repositories', async () => {
  const recovered = createHarness({
    nodes: [
      ['/ws-b', directory()],
      ['/ws-b/new.txt', file('new')],
    ],
    settings: { workspaces: [{ path: '/ws-b' }], activeWorkspace: null },
    executeGit: async (_cwd, args) => {
      const key = args.join(' ');
      if (key === 'rev-parse --show-toplevel') return { stdout: '/ws-b\n' };
      if (key.startsWith('ls-files ')) throw new Error('untracked');
      if (key === 'diff --no-ext-diff --no-textconv --no-color --no-index -- /dev/null /ws-b/new.txt') {
        const error = new Error('different');
        error.code = 1;
        error.stdout = 'new file diff';
        throw error;
      }
      throw new Error(`unexpected git call: ${key}`);
    },
  });

  assert.deepEqual(await recovered.service.getGitDiff({
    absPath: '/old/new.txt',
    relPath: '/new.txt',
  }), {
    ok: true,
    status: 'untracked',
    diffText: 'new file diff',
    resolvedFrom: '/ws-b',
  });

  const nonRepo = createHarness({
    nodes: [['/plain/file.txt', file('text')]],
    executeGit: async () => {
      throw new Error('not a repository');
    },
  });
  assert.deepEqual(await nonRepo.service.getGitDiff({ absPath: '/plain/file.txt' }), {
    ok: false,
    status: 'not_git_repo',
    diffText: '',
    error: 'not_a_git_repository',
  });
});

test('scoped reads, file Diff and historical versions use the file’s nested Git repository', async t => {
  const root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'peer-nested-git-')));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const repo = path.join(root, 'Peer-Knowledge');
  const docs = path.join(repo, 'design', 'product');
  const target = path.join(docs, 'foo.md');
  fs.mkdirSync(docs, { recursive: true });
  const git = args => execFileSync('git', ['-C', repo, ...args], { encoding: 'utf8' }).trim();
  const executeGit = promisify(execFile);
  git(['init', '--quiet']);
  fs.writeFileSync(target, '# Committed\n');
  git(['add', '.']);
  git(['-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.invalid', 'commit', '--quiet', '-m', 'initial file']);
  const commit = git(['rev-parse', 'HEAD']);
  fs.writeFileSync(target, '# Working tree\n');
  const service = createFileAccessApplicationService({
    resolveBotDocument: createBotDocumentResolver({ environment: {}, getWorkspace: () => ({ ok: true, path: root }) }),
    getSettings: () => ({}), pathExists: fs.existsSync, statPath: fs.statSync, readDirectory: fs.readdirSync,
    readFile: fs.readFileSync, writeFile: fs.writeFileSync, createDirectory: fs.mkdirSync, watchDirectory: fs.watch,
    executeGit: (cwd, args, options) => executeGit('git', ['-C', cwd, ...args], options),
  });
  const reference = { workspaceId: 'bot', path: './Peer-Knowledge/design/product/foo.md' };
  const live = await service.readFile({ documentReference: reference });
  assert.equal(live.content, '# Working tree\n');
  assert.equal(live.resolvedFrom, root);
  const diff = await service.getGitDiff({ documentReference: { ...reference, path: live.resolvedPath }, comparison: 'working' });
  assert.equal(diff.status, 'modified');
  assert.equal(diff.resolvedFrom, root);
  assert.match(diff.diffText, /^-# Committed/m);
  assert.match(diff.diffText, /^\+# Working tree/m);
  const rangeDiff = await service.getGitRangeDiff({ documentReference: { ...reference, path: './Peer-Knowledge' }, fromRef: commit, comparison: 'working' });
  assert.equal(rangeDiff.workspaceRoot, repo);
  assert.match(rangeDiff.diffText, /^\+# Working tree/m);

  fs.unlinkSync(target);
  const old = await service.readFile({ documentReference: { ...reference, revision: { kind: 'git', commit } } });
  assert.equal(old.content, '# Committed\n');
  assert.equal(old.revision.path, 'design/product/foo.md');
  const reopened = await service.readFile({ documentReference: { ...reference, path: old.resolvedPath, revision: old.revision } });
  assert.deepEqual(reopened.observation, old.observation);
});

test('git range diff and branch list stay inside a known repository', async () => {
  const harness = createHarness({
    nodes: [['/repo', directory()]],
    executeGit: async (_cwd, args) => {
      const key = args.join(' ');
      if (key === 'rev-parse --show-toplevel') return { stdout: '/repo\n' };
      if (key === 'diff --no-ext-diff --no-textconv --no-color abc def') return { stdout: 'range diff' };
      if (key === 'branch --show-current') return { stdout: 'develop\n' };
      if (key === 'for-each-ref --format=%(refname:short) refs/heads') return { stdout: 'develop\nmain\n' };
      if (key === 'for-each-ref --format=%(refname:short) refs/remotes') {
        return { stdout: 'origin/HEAD\norigin/main\norigin/0.0.7\n' };
      }
      throw new Error(`unexpected git call: ${key}`);
    },
  });

  assert.deepEqual(await harness.service.getGitRangeDiff({
    workspaceRoot: '/repo',
    fromRef: 'abc',
    toRef: 'def',
  }), {
    ok: true,
    status: 'ok',
    diffText: 'range diff',
    fromRef: 'abc',
    toRef: 'def',
    workspaceRoot: '/repo',
  });
  assert.deepEqual(await harness.service.getGitRangeDiff({
    workspaceRoot: '/repo',
    fromRef: '--output=/tmp/x',
  }), {
    ok: false,
    status: 'invalid_ref',
    diffText: '',
    error: 'invalid_ref',
  });
  assert.deepEqual(await harness.service.listGitBranches({ workspaceRoot: '/repo' }), {
    ok: true,
    branches: ['develop', 'main', 'origin/main', 'origin/0.0.7'],
    localBranches: ['develop', 'main'],
    remoteBranches: ['origin/main', 'origin/0.0.7'],
    current: 'develop',
    repoRoot: '/repo',
  });
});

test('createGitBranch writes a local ref without checking it out', async () => {
  const calls = [];
  const harness = createHarness({
    nodes: [['/repo', directory()]],
    executeGit: async (_cwd, args) => {
      const key = args.join(' ');
      calls.push(key);
      if (key === 'rev-parse --show-toplevel') return { stdout: '/repo\n' };
      if (key === 'branch -- feature origin/0.0.7') return { stdout: '' };
      if (key === 'branch --show-current') return { stdout: 'develop\n' };
      throw new Error(`unexpected git call: ${key}`);
    },
  });

  assert.deepEqual(await harness.service.createGitBranch({
    workspaceRoot: '/repo',
    name: 'feature',
    startPoint: 'origin/0.0.7',
  }), {
    ok: true,
    status: 'created',
    name: 'feature',
    current: 'develop',
    repoRoot: '/repo',
    pushed: false,
    pushError: null,
  });
  assert.deepEqual(calls, [
    'rev-parse --show-toplevel',
    'branch -- feature origin/0.0.7',
    'branch --show-current',
  ]);
  assert.equal(calls.some((key) => key.includes('checkout')), false);
  assert.equal(calls.some((key) => key.includes('push')), false);

  assert.deepEqual(await harness.service.createGitBranch({
    workspaceRoot: '/repo',
    name: '--output=/tmp/x',
  }), {
    ok: false,
    status: 'invalid_name',
    current: null,
    error: 'invalid_branch_name',
  });
});

test('createGitBranch with push creates the branch then pushes with upstream tracking', async () => {
  const calls = [];
  const harness = createHarness({
    nodes: [['/repo', directory()]],
    executeGit: async (_cwd, args) => {
      const key = args.join(' ');
      calls.push(key);
      if (key === 'rev-parse --show-toplevel') return { stdout: '/repo\n' };
      if (key === 'branch -- 0.0.11 origin/main') return { stdout: '' };
      if (key === 'branch --show-current') return { stdout: 'main\n' };
      if (key === 'remote') return { stdout: 'origin\nupstream\n' };
      if (key === 'push -u -- origin 0.0.11:0.0.11') return { stdout: '' };
      throw new Error(`unexpected git call: ${key}`);
    },
  });

  assert.deepEqual(await harness.service.createGitBranch({
    workspaceRoot: '/repo',
    name: '0.0.11',
    startPoint: 'origin/main',
    push: true,
  }), {
    ok: true,
    status: 'created',
    name: '0.0.11',
    current: 'main',
    repoRoot: '/repo',
    pushed: true,
    pushError: null,
  });
  assert.deepEqual(calls.slice(-2), ['remote', 'push -u -- origin 0.0.11:0.0.11']);
});

test('createGitBranch with push can track a differently named remote branch', async () => {
  const calls = [];
  const harness = createHarness({
    nodes: [['/repo', directory()]],
    executeGit: async (_cwd, args) => {
      const key = args.join(' ');
      calls.push(key);
      if (key === 'rev-parse --show-toplevel') return { stdout: '/repo\n' };
      if (key === 'branch -- release 0.0.10') return { stdout: '' };
      if (key === 'branch --show-current') return { stdout: 'main\n' };
      if (key === 'remote') return { stdout: 'origin\n' };
      if (key === 'push -u -- origin release:0.0.11') return { stdout: '' };
      throw new Error(`unexpected git call: ${key}`);
    },
  });

  assert.deepEqual(await harness.service.createGitBranch({
    workspaceRoot: '/repo',
    name: 'release',
    startPoint: '0.0.10',
    push: true,
    upstreamRemote: 'origin',
    upstreamBranch: '0.0.11',
  }), {
    ok: true,
    status: 'created',
    name: 'release',
    current: 'main',
    repoRoot: '/repo',
    pushed: true,
    pushError: null,
  });
  assert.deepEqual(calls.slice(-2), ['remote', 'push -u -- origin release:0.0.11']);
});

test('createGitBranch without push does not contact the remote', async () => {
  const calls = [];
  const harness = createHarness({
    nodes: [['/repo', directory()]],
    executeGit: async (_cwd, args) => {
      const key = args.join(' ');
      calls.push(key);
      if (key === 'rev-parse --show-toplevel') return { stdout: '/repo\n' };
      if (key === 'branch -- 0.0.11') return { stdout: '' };
      if (key === 'branch --show-current') return { stdout: 'main\n' };
      throw new Error(`unexpected git call: ${key}`);
    },
  });

  assert.deepEqual(await harness.service.createGitBranch({
    workspaceRoot: '/repo',
    name: '0.0.11',
    push: false,
    upstreamRemote: 'origin',
    upstreamBranch: 'other',
  }), {
    ok: true,
    status: 'created',
    name: '0.0.11',
    current: 'main',
    repoRoot: '/repo',
    pushed: false,
    pushError: null,
  });
  assert.equal(calls.some((call) => call.startsWith('push ') || call === 'remote'), false);
});

test('createGitBranch rejects an unsafe upstream name without writing a ref', async () => {
  const calls = [];
  const harness = createHarness({
    nodes: [['/repo', directory()]],
    executeGit: async (_cwd, args) => {
      calls.push(args.join(' '));
      throw new Error(`unexpected git call: ${args.join(' ')}`);
    },
  });

  assert.deepEqual(await harness.service.createGitBranch({
    workspaceRoot: '/repo',
    name: '0.0.11',
    push: true,
    upstreamRemote: 'origin',
    upstreamBranch: '--output=/tmp/x',
  }), {
    ok: false,
    status: 'invalid_name',
    current: null,
    error: 'invalid_upstream',
  });
  assert.deepEqual(calls, []);
});

test('createGitBranch push failure is non-blocking and reports the reason', async () => {
  const harness = createHarness({
    nodes: [['/repo', directory()]],
    executeGit: async (_cwd, args) => {
      const key = args.join(' ');
      if (key === 'rev-parse --show-toplevel') return { stdout: '/repo\n' };
      if (key === 'branch -- 0.0.11') return { stdout: '' };
      if (key === 'branch --show-current') return { stdout: 'main\n' };
      if (key === 'remote') return { stdout: 'origin\n' };
      if (key === 'push -u -- origin 0.0.11:0.0.11') {
        throw new Error('fatal: Authentication failed');
      }
      throw new Error(`unexpected git call: ${key}`);
    },
  });

  const result = await harness.service.createGitBranch({
    workspaceRoot: '/repo',
    name: '0.0.11',
    push: true,
  });
  assert.equal(result.ok, true);
  assert.equal(result.status, 'created');
  assert.equal(result.pushed, false);
  assert.match(result.pushError, /Authentication failed/);
});

test('createGitBranch push without any remote reports no_remote', async () => {
  const harness = createHarness({
    nodes: [['/repo', directory()]],
    executeGit: async (_cwd, args) => {
      const key = args.join(' ');
      if (key === 'rev-parse --show-toplevel') return { stdout: '/repo\n' };
      if (key === 'branch -- 0.0.11') return { stdout: '' };
      if (key === 'branch --show-current') return { stdout: 'main\n' };
      if (key === 'remote') return { stdout: '' };
      throw new Error(`unexpected git call: ${key}`);
    },
  });

  const result = await harness.service.createGitBranch({
    workspaceRoot: '/repo',
    name: '0.0.11',
    push: true,
  });
  assert.equal(result.ok, true);
  assert.equal(result.status, 'created');
  assert.equal(result.pushed, false);
  assert.equal(result.pushError, 'no_remote');
});

test('text reads preserve not-found, file-only, size, binary, and UTF-8 guards', async () => {
  const binary = Buffer.from([65, 0, 66]);
  const harness = createHarness({
    nodes: [
      ['/dir', directory()],
      ['/large.txt', { kind: 'file', buffer: Buffer.from('x'), size: (2 * 1024 * 1024) + 1 }],
      ['/binary.bin', file(binary)],
      ['/text.txt', file('hello')],
      ['/report.pdf', file('%PDF-1.4 text-looking body')],
    ],
    settings: { workspaces: [], activeWorkspace: null },
  });

  assert.deepEqual(await harness.service.readFile({ absPath: '/missing.txt' }), {
    ok: false,
    status: 'not_found',
    content: '',
    error: 'file_not_found',
  });
  assert.deepEqual(await harness.service.readFile({ absPath: '/dir' }), {
    ok: false,
    status: 'not_file',
    content: '',
    error: 'not_a_file',
    resolvedFrom: undefined,
  });
  assert.deepEqual(await harness.service.readFile({ absPath: '/large.txt' }), {
    ok: false,
    status: 'too_large',
    content: '',
    size: (2 * 1024 * 1024) + 1,
    resolvedFrom: undefined,
    error: 'file_too_large',
  });
  assert.deepEqual(await harness.service.readFile({ absPath: '/binary.bin' }), {
    ok: false,
    status: 'binary',
    content: '',
    size: 3,
    resolvedFrom: undefined,
    error: 'binary_file',
  });
  assert.deepEqual(await harness.service.readFile({ absPath: '/report.pdf' }), {
    ok: false,
    status: 'binary',
    content: '',
    size: Buffer.byteLength('%PDF-1.4 text-looking body'),
    resolvedFrom: undefined,
    error: 'packaged_document',
  });
  assert.deepEqual(await harness.service.readFile({ absPath: '/text.txt' }), {
    ok: true,
    status: 'ok',
    content: 'hello',
    size: 5,
    resolvedFrom: undefined,
  });
});

test('watchers are diffed per sender and closed on error, destruction, and service disposal', () => {
  const harness = createHarness({
    nodes: [
      ['/a', directory()],
      ['/b', directory()],
    ],
  });
  const sender = new FakeSender(7);

  assert.deepEqual(harness.service.watchDirectories(sender, { paths: ['/a', '/b'] }), {
    ok: true,
    watching: ['/a', '/b'],
  });
  const [watchA, watchB] = harness.watchers;
  assert.deepEqual(watchA.options, { persistent: false, recursive: false });

  watchB.onChange();
  assert.deepEqual(sender.messages, [['fs:dir-changed', { dirPath: '/b' }]]);

  assert.deepEqual(harness.service.watchDirectories(sender, { paths: ['/b'] }), {
    ok: true,
    watching: ['/b'],
  });
  assert.equal(watchA.closeCount, 1);

  watchB.emit('error', new Error('gone'));
  assert.equal(watchB.closeCount, 1);
  assert.deepEqual(harness.service.watchDirectories(sender, { paths: [] }), {
    ok: true,
    watching: [],
  });

  harness.service.watchDirectories(sender, { paths: ['/a'] });
  const watchAAgain = harness.watchers.at(-1);
  sender.destroy();
  assert.equal(watchAAgain.closeCount, 1);

  const secondSender = new FakeSender(8);
  harness.service.watchDirectories(secondSender, { paths: ['/b'] });
  const watchBAgain = harness.watchers.at(-1);
  harness.service.dispose();
  harness.service.dispose();
  assert.equal(watchBAgain.closeCount, 1);
});

test('writeFile creates empty files and refuses existing paths', () => {
  const harness = createHarness({
    nodes: [
      ['/ws-a', directory()],
      ['/ws-a/existing.txt', file('keep')],
    ],
  });

  assert.deepEqual(harness.service.writeFile({ absPath: '/ws-a/new.txt', content: 'hello' }), {
    ok: true,
    status: 'ok',
    path: '/ws-a/new.txt',
  });
  assert.deepEqual(harness.written, [['/ws-a/new.txt', 'hello']]);
  assert.equal(harness.nodes.get('/ws-a/new.txt')?.kind, 'file');

  assert.deepEqual(harness.service.writeFile({ absPath: '/ws-a/existing.txt' }), {
    ok: false,
    status: 'already_exists',
    error: 'path_already_exists',
    path: '/ws-a/existing.txt',
    resolvedFrom: undefined,
  });
  assert.deepEqual(harness.service.writeFile({ absPath: 'relative.txt' }), {
    ok: false,
    status: 'invalid_path',
    error: 'invalid_path',
  });
});

test('mkdir creates directories and refuses existing paths', () => {
  const harness = createHarness({
    nodes: [
      ['/ws-a', directory()],
      ['/ws-a/docs', directory()],
    ],
  });

  assert.deepEqual(harness.service.mkdir({ absPath: '/ws-a/new-folder' }), {
    ok: true,
    status: 'ok',
    path: '/ws-a/new-folder',
  });
  assert.deepEqual(harness.created, ['/ws-a/new-folder']);
  assert.equal(harness.nodes.get('/ws-a/new-folder')?.kind, 'directory');

  assert.deepEqual(harness.service.mkdir({ absPath: '/ws-a/docs' }), {
    ok: false,
    status: 'already_exists',
    error: 'path_already_exists',
    path: '/ws-a/docs',
    resolvedFrom: undefined,
  });
});

test('readImageDataUrl returns base64 dataUrl for image files', () => {
  const pngMagic = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x01]);
  const harness = createHarness({
    nodes: [
      ['/ws-a', directory()],
      ['/ws-a/shot.png', file(pngMagic)],
      ['/ws-a/notes.txt', file(Buffer.from('hello'))],
    ],
  });

  const ok = harness.service.readImageDataUrl({ absPath: '/ws-a/shot.png' });
  assert.equal(ok.ok, true);
  assert.equal(ok.status, 'ok');
  assert.equal(ok.mimeType, 'image/png');
  assert.ok(ok.dataUrl.startsWith('data:image/png;base64,'));
  assert.equal(ok.size, pngMagic.length);

  assert.deepEqual(harness.service.readImageDataUrl({ absPath: '/ws-a/notes.txt' }), {
    ok: false,
    status: 'unsupported_type',
    dataUrl: '',
    error: 'not_an_image',
    resolvedFrom: undefined,
  });

  assert.deepEqual(harness.service.readImageDataUrl({ absPath: '/ws-a/missing.png' }), {
    ok: false,
    status: 'not_found',
    dataUrl: '',
    error: 'file_not_found',
  });
});


test('scoped Bot references reuse the bounded text reader and fail closed before legacy fallback', async () => {
  const h = createHarness({ nodes: [['/ws-a/report.md', file('# Read-only report')]],
    resolveBotDocument: async reference => reference.path === 'report.md'
      ? { ok: true, root: '/ws-a', target: '/ws-a/report.md' }
      : { ok: false, status: 'scope_denied', content: '' } });
  const documentReference = { workspaceId: 'bot', path: 'report.md' };
  const result = await h.service.readFile({ absPath: '', documentReference });
  assert.equal(result.ok, true);
  assert.equal(result.content, '# Read-only report');
  assert.equal(result.resolvedPath, '/ws-a/report.md');
  assert.equal(result.resolvedFrom, '/ws-a');
  const denied = await h.service.readFile({ absPath: '/ws-a/report.md', documentReference: { ...documentReference, path: '/outside/secret.md' } });
  assert.deepEqual(denied, { ok: false, status: 'scope_denied', content: '' });
  assert.equal(h.written.length, 0);
});

test('source selection is returned without reading a legacy fallback file or losing the confirmed candidates', async () => {
  const choice = { ok: false, status: 'relative_base_required', content: '',
    candidates: [{ path: '/ws-b/report.md', root: '/ws-b' }] };
  const h = createHarness({ nodes: [['/ws-a/report.md', file('must not read')]], resolveBotDocument: async () => choice });
  const result = await h.service.readFile({ absPath: '/ws-a/report.md', documentReference: { workspaceId: 'bot', path: 'report.md' } });
  assert.deepEqual(result, choice); assert.equal(result.content, ''); assert.equal(h.written.length, 0);
});

test('R1/R3 Bot metadata/stat, directory and Diff deny access before legacy reads or Git', async () => {
  const harness = createHarness({ resolveBotDocument: async () => ({ ok: false, status: 'scope_denied' }) });
  const documentReference = { workspaceId: 'bot', path: '/private' };
  for (const result of [await harness.service.readFile({ documentReference }), await harness.service.readDirectory({ documentReference }),
    await harness.service.readImageDataUrl({ documentReference }), await harness.service.getGitDiff({ documentReference }),
    await harness.service.getGitRangeDiff({ documentReference, fromRef: 'HEAD' })]) assert.equal(result.ok, false);
  assert.equal(harness.gitCalls.length, 0);
  assert.equal(harness.written.length, 0);
  assert.equal(harness.created.length, 0);
});

test('R1 metadata-only directory resolution does not materialize file content or directory children', async () => {
  const harness = createHarness({ resolveBotDocument: async () => ({ ok: true, target: '/ws-a', root: '/ws-a' }) });
  const result = await harness.service.readFile({ documentReference: { workspaceId: 'bot', path: '.', kind: 'directory', metadataOnly: true } });
  assert.equal(result.ok, true);
  assert.equal(result.metadataOnly, true);
  assert.equal(result.content, '');
  assert.equal(result.resolvedPath, '/ws-a');
  assert.equal(result.entries, undefined);
});

test('R4 scoped directory listing signals its bound and creates no watcher', async () => {
  const entries = Array.from({ length: 1001 }, (_, i) => ({ name: `${i}.md`, isDir: false }));
  const harness = createHarness({ nodes: [['/ws-a', directory(entries)]], resolveBotDocument: async () => ({ ok: true, target: '/ws-a', root: '/ws-a' }) });
  const result = await harness.service.readDirectory({ documentReference: { workspaceId: 'bot', path: '.', kind: 'directory' } });
  assert.equal(result.ok, true);
  assert.equal(result.resolvedPath, '/ws-a');
  assert.equal(result.resolvedFrom, '/ws-a');
  assert.equal(result.entries.length, 1000);
  assert.equal(result.truncated, true);
  assert.equal(harness.watchers.length, 0);
});

test('scoped directory reads require the bounded port and preserve exact permission/missing failures', async () => {
  const resolveBotDocument = async () => ({ ok: true, target: '/ws-a', root: '/ws-a' });
  const missing = createHarness({ resolveBotDocument, disableBounded: true });
  assert.equal((await missing.service.readDirectory({ documentReference: { workspaceId: 'bot', path: '.' } })).status, 'workspace_unavailable');
  for (const [code, status] of [['EACCES', 'permission_denied'], ['ENOENT', 'not_found'], ['ENOTDIR', 'not_dir']]) {
    const h = createHarness({ resolveBotDocument, readDirectoryBounded(target, limit) {
      assert.equal(target, '/ws-a'); assert.equal(limit, 1000);
      throw Object.assign(new Error('read failed'), { code });
    } });
    const result = await h.service.readDirectory({ absPath: '/forged', documentReference: { workspaceId: 'bot', path: '.' } });
    assert.equal(result.ok, false); assert.equal(result.status, status); assert.deepEqual(result.entries, []);
    assert.equal(h.written.length, 0);
  }
});

test('R4 range comparison freezes revisions, constrains scope and disables executable diff helpers', async () => {
  const harness = createHarness({ nodes: [['/ws-a/docs', directory()]], resolveBotDocument: async () => ({ ok: true, target: '/ws-a/docs', root: '/ws-a' }),
    executeGit: async (_cwd, args) => {
      if (args[0] === 'rev-parse' && args.includes('--show-toplevel')) return { stdout: '/ws-a\n' };
      if (args[0] === 'rev-parse') return { stdout: `${args.at(-1).startsWith('base') ? 'a' : 'b'}`.repeat(40) + '\n' };
      return { stdout: 'diff --git a/docs/a.md b/docs/a.md\n' };
    } });
  const result = await harness.service.getGitRangeDiff({ documentReference: { workspaceId: 'bot', path: 'docs', kind: 'directory' }, fromRef: 'base', toRef: 'topic' });
  assert.equal(result.ok, true);
  assert.equal(result.fromRef, 'a'.repeat(40));
  assert.equal(result.toRef, 'b'.repeat(40));
  const diff = harness.gitCalls.find(([, args]) => args[0] === 'diff')[1];
  assert.ok(diff.includes('--no-ext-diff')); assert.ok(diff.includes('--no-textconv'));
  assert.deepEqual(diff.slice(-2), ['--', ':(literal)docs']);
  assert.equal(harness.written.length, 0);
});

test('R4 an incomplete/failed Git buffer is a failure, not a successful partial Diff', async () => {
  const harness = createHarness({ executeGit: async (_cwd, args) => {
    if (args[0] === 'rev-parse') return { stdout: '/ws-a\n' };
    throw Object.assign(new Error('maxBuffer exceeded'), { code: 'ERR_CHILD_PROCESS_STDIO_MAXBUFFER', stdout: 'partial diff' });
  } });
  const result = await harness.service.getGitRangeDiff({ workspaceRoot: '/ws-a', fromRef: 'HEAD' });
  assert.equal(result.ok, false);
  assert.equal(result.diffText, '');
});

test('R4 explicit working comparison never falls through to staged or old commit content', async () => {
  const harness = createHarness({ nodes: [['/ws-a/a.md', file('text')]], executeGit: async (_cwd, args) => {
    if (args[0] === 'rev-parse') return { stdout: '/ws-a\n' };
    if (args[0] === 'ls-files') return { stdout: 'a.md\n' };
    if (args.includes('--staged') || args.includes('HEAD~1')) throw new Error('unexpected fallback');
    return { stdout: '' };
  } });
  const result = await harness.service.getGitDiff({ absPath: '/ws-a/a.md', comparison: 'working' });
  assert.equal(result.status, 'no_changes');
  assert.equal(harness.gitCalls.filter(([, args]) => args[0] === 'diff').length, 1);
});

test('scoped observations bind exact bytes and physical source; metadata remains a stat-only read', async () => {
  let target = '/ws-a/report.md';
  const h = createHarness({ nodes: [[target, file('old!')]], resolveBotDocument: async () => ({ ok: true, root: path.dirname(target), target }) });
  const reference = { workspaceId: 'bot', path: 'report.md' };
  const metadata = await h.service.readFile({ documentReference: { ...reference, metadataOnly: true } });
  assert.equal(metadata.content, ''); assert.equal(metadata.observation, undefined);
  assert.equal(h.reads.length, 0);
  const first = await h.service.readFile({ documentReference: reference });
  assert.match(first.observation.contentVersion, /^sha256:[a-f0-9]{64}$/);
  assert.equal(first.observation.resourceId, metadata.identity.resourceId);
  h.nodes.set(target, file('new!')); // Identical length and no timestamp signal.
  const changed = await h.service.readFile({ documentReference: { ...reference, expectedObservation: first.observation } });
  assert.equal(changed.status, 'version_changed'); assert.equal(changed.content, '');
  assert.notEqual(changed.observation.contentVersion, first.observation.contentVersion);
  const adopted = await h.service.readFile({ documentReference: { ...reference, expectedObservation: { resourceId: first.observation.resourceId } } });
  assert.equal(adopted.content, 'new!');
  target = '/ws-b/report.md'; // Not present: source mismatch must fail before any byte read.
  const beforeMove = h.reads.length;
  const moved = await h.service.readFile({ documentReference: { ...reference, expectedObservation: first.observation } });
  assert.equal(moved.status, 'source_changed'); assert.equal(moved.content, '');
  assert.equal(h.reads.length, beforeMove);
  assert.equal(h.written.length, 0); assert.equal(h.gitCalls.length, 0);
});

test('image observations use the same conditional source/version rules and legacy calls remain unchanged', async () => {
  const h = createHarness({ nodes: [['/ws-a/shot.png', file(Buffer.from([1, 2, 3]))]],
    resolveBotDocument: async () => ({ ok: true, root: '/ws-a', target: '/ws-a/shot.png' }) });
  const reference = { workspaceId: 'bot', path: 'shot.png' };
  const first = await h.service.readImageDataUrl({ documentReference: reference });
  h.nodes.set('/ws-a/shot.png', file(Buffer.from([3, 2, 1])));
  const changed = await h.service.readImageDataUrl({ documentReference: { ...reference, expectedObservation: first.observation } });
  assert.equal(changed.status, 'version_changed'); assert.equal(changed.dataUrl, '');
  assert.notEqual(changed.observation.contentVersion, first.observation.contentVersion);
  const legacy = h.service.readImageDataUrl({ absPath: '/ws-a/shot.png' });
  assert.equal(legacy.ok, true); assert.equal(legacy.observation, undefined);
  assert.equal((await h.service.readFile({ documentReference: { ...reference, expectedObservation: {} } })).status, 'invalid_path');
  assert.equal((await h.service.readImageDataUrl({ documentReference: { ...reference, expectedObservation: null } })).status, 'invalid_path');
});

test('historical file/image entry points cannot fall through to live reads or live Diff', async () => {
  const h = createHarness({ resolveBotDocument: async () => ({ ok: false, status: 'scope_denied' }) });
  const documentReference = { workspaceId: 'bot', path: 'a.md', revision: { kind: 'git', commit: 'a'.repeat(40) } };
  assert.equal((await h.service.readFile({ absPath: '/ws-a/a.md', documentReference })).status, 'scope_denied');
  assert.equal((await h.service.readImageDataUrl({ absPath: '/ws-a/shot.png', documentReference })).status, 'scope_denied');
  assert.equal((await h.service.getGitDiff({ absPath: '/ws-a/a.md', documentReference })).ok, false);
  assert.equal(h.reads.length, 0); assert.equal(h.gitCalls.length, 0); assert.equal(h.written.length, 0);
});

test('R5-03 sequential directory recovery rechecks the Bot scope on each read and never creates watchers or writes', async () => {
  const refs = []; let allowed = true;
  const harness = createHarness({ nodes: [['/ws-a', directory([{ name: 'src', isDir: true }])]],
    resolveBotDocument: async reference => {
      refs.push(reference);
      return allowed ? { ok: true, target: '/ws-a', root: '/ws-a' } : { ok: false, status: 'permission_denied' };
    } });
  const first = await harness.service.readDirectory({ documentReference: { workspaceId: 'botA', path: '.' } });
  assert.equal(first.ok, true); allowed = false;
  const second = await harness.service.readDirectory({ documentReference: { workspaceId: 'botA', path: '/ws-a/src' } });
  assert.equal(second.ok, false); assert.equal(second.status, 'permission_denied');
  assert.equal(refs.length, 2); assert.ok(refs.every(ref => ref.workspaceId === 'botA' && ref.kind === 'directory'));
  assert.equal(harness.watchers.length, 0); assert.equal(harness.written.length, 0); assert.equal(harness.created.length, 0);
});

test('R5a task directory navigation preserves its exact task binding at the existing host boundary', async () => {
  const seen = []; const task = { sessionId: 'work', planId: 'plan' };
  const harness = createHarness({ nodes: [['/ws-a', directory()]], resolveBotDocument: async reference => {
    seen.push(reference);
    return reference.task?.sessionId === task.sessionId && reference.task?.planId === task.planId
      ? { ok: true, root: '/ws-a', target: '/ws-a' } : { ok: false, status: 'scope_denied' };
  } });
  const result = await harness.service.readDirectory({ documentReference: { workspaceId: 'A', path: '.', kind: 'directory', task } });
  assert.equal(result.ok, true); assert.deepEqual(seen[0].task, task);
  const rejected = await harness.service.readDirectory({ documentReference: { workspaceId: 'A', path: '.', task: { ...task, planId: 'other' } } });
  assert.equal(rejected.status, 'scope_denied'); assert.equal(harness.written.length, 0); assert.equal(harness.watchers.length, 0);
});

test('scoped native comparison keeps wildcard directory names literal and returns the actual subdirectory receipt', async () => {
  const harness = createHarness({ nodes: [['/ws-a/docs[1]', directory()]],
    resolveBotDocument: async () => ({ ok: true, target: '/ws-a/docs[1]', root: '/ws-a' }),
    executeGit: async (_cwd, args) => args[0] === 'rev-parse' ? { stdout: '/ws-a\n' } : args[0] === 'ls-files' ? { stdout: 'docs[1]/new.md\0' } : { stdout: '' },
  });
  const result = await harness.service.getGitRangeDiff({ documentReference: { workspaceId: 'bot', path: '/ws-a/docs[1]', kind: 'directory' }, fromRef: 'HEAD', comparison: 'working' });
  assert.equal(result.ok, true); assert.equal(result.resolvedPath, '/ws-a/docs[1]');
  assert.deepEqual(result.untracked, ['/ws-a/docs[1]/new.md']);
  for (const [, args] of harness.gitCalls.filter(([, args]) => ['diff', 'ls-files'].includes(args[0]))) assert.equal(args.at(-1), ':(literal)docs[1]');
  assert.equal(harness.written.length, 0); assert.equal(harness.watchers.length, 0);
});
