import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { createExecutionScheduler } from '@peer-agent/runtime-node/project-agent';
import { createBotGitService } from './bot-git-service.mjs';

function fixture(t) {
  const folder = realpathSync(mkdtempSync(join(tmpdir(), 'peer-bot-git-')));
  t.after(() => rmSync(folder, { recursive: true, force: true }));
  const home = join(folder, 'home');
  const root = join(folder, 'workspace');
  mkdirSync(home);
  mkdirSync(root);
  const names = ['HOME', 'USERPROFILE', 'XDG_CONFIG_HOME'];
  const previous = names.map(name => process.env[name]);
  for (const name of names) process.env[name] = home;
  t.after(() => names.forEach((name, index) => {
    if (previous[index] === undefined) delete process.env[name];
    else process.env[name] = previous[index];
  }));
  const commands = join(folder, 'commands');
  if (process.platform !== 'win32') {
    // The observation service clears inherited GIT_* variables. Isolate Git's
    // system config at the executable boundary too (CI installs system LFS filters).
    const bin = join(folder, 'bin');
    mkdirSync(bin);
    const binary = execFileSync('/usr/bin/env', ['which', 'git'], { encoding: 'utf8' }).trim();
    const quote = value => `'${value.replaceAll("'", "'\\''")}'`;
    writeFileSync(join(bin, 'git'), `#!/bin/sh
export GIT_CONFIG_NOSYSTEM=1
printf '%s\\t%s\\n' "$PWD" "$*" >> ${quote(commands)}
exec ${quote(binary)} "$@"
`, { mode: 0o755 });
    const oldPath = process.env.PATH;
    process.env.PATH = `${bin}:${oldPath}`;
    t.after(() => { process.env.PATH = oldPath; });
  }
  const scheduler = createExecutionScheduler({ rootDir: join(folder, 'project-runtime') });
  t.after(() => scheduler.close());
  const dataHome = join(folder, 'data');
  const service = createBotGitService({ dataHome, resolveWorkspaceRoot: id => id === 'bot' ? root : null,
    withUserDirectoryMutation: scheduler.withUserDirectoryMutation });
  const request = { workspaceId: 'bot' };
  function repository(dir, initial = 'main') {
    mkdirSync(dir, { recursive: true });
    const git = (...args) => execFileSync('git', args, {
      cwd: dir, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'],
      env: { ...Object.fromEntries(Object.entries(process.env).filter(([name]) => !/^GIT_/i.test(name))),
        GIT_CONFIG_NOSYSTEM: '1', GIT_CONFIG_GLOBAL: join(home, '.gitconfig') },
    }).trim();
    const put = (name, value) => writeFileSync(join(dir, name), value);
    const commit = (message = 'fixture') => { git('add', '--all'); git('commit', '-qm', message); return git('rev-parse', 'HEAD'); };
    git('init', '-qb', initial);
    git('config', 'user.name', 'Bot Git Fixture');
    git('config', 'user.email', 'peer@example.invalid');
    git('config', 'commit.gpgsign', 'false');
    put('tracked.txt', 'baseline\n');
    const base = commit();
    return { git, put, commit, base };
  }
  return { folder, root, service, request, repository, scheduler, commands, dataHome };
}

test('single repository reports local divergence, dirty counts and detached HEAD', async t => {
  const { root, request, service, repository } = fixture(t);
  const { git, put, commit } = repository(root);
  git('switch', '-qc', 'remote-fixture');
  put('remote.txt', 'remote\n'); const remote = commit();
  git('update-ref', 'refs/remotes/origin/main', remote);
  git('symbolic-ref', 'refs/remotes/origin/HEAD', 'refs/remotes/origin/main');
  git('switch', '-q', 'main');
  put('local.txt', 'local\n'); const local = commit();
  put('tracked.txt', 'staged\n'); git('add', 'tracked.txt');
  put('tracked.txt', 'unstaged\n');
  put('untracked.txt', 'untracked\n');
  const overview = await service.overview(request);
  assert.equal(overview.mode, 'single');
  assert.deepEqual({ ...overview.repos[0] }, {
    repoKey: '.', name: 'workspace', branch: 'main', detached: false, unborn: false, headShort: local.slice(0, 8),
    upstream: null, defaultRef: 'origin/main', compareRef: 'origin/main', ahead: 1, behind: 1,
    changedCount: 2, stagedCount: 1, unstagedCount: 1, untrackedCount: 1, clean: false,
  });
  git('config', 'remote.origin.url', 'https://example.invalid/unused');
  git('config', 'remote.origin.fetch', '+refs/heads/*:refs/remotes/origin/*');
  git('branch', '--set-upstream-to=origin/main', 'main');
  assert.equal((await service.overview(request)).repos[0].upstream, 'origin/main');
  git('switch', '--detach', local);
  const detached = (await service.overview(request)).repos[0];
  assert.deepEqual([detached.branch, detached.detached, detached.compareRef, detached.behind], [null, true, 'origin/main', 1]);
});

test('multi repository discovers stable direct children and rejects caller paths', async t => {
  const { folder, root, request, service, repository } = fixture(t);
  assert.deepEqual(await service.overview(request), { ok: true, mode: 'none', repos: [] });
  repository(join(root, 'Peer-Knowledge'));
  repository(join(root, 'Peer-Agent'), 'PeerAgent/dev/0.1.0');
  repository(join(root, '.hidden'));
  repository(join(root, 'node_modules'));
  repository(join(root, 'plain', 'nested'));
  const external = join(folder, 'external');
  repository(external);
  mkdirSync(join(root, 'external-metadata'));
  writeFileSync(join(root, 'external-metadata', '.git'), `gitdir: ${join(external, '.git')}\n`);
  symlinkSync(external, join(root, 'escape'), process.platform === 'win32' ? 'junction' : 'dir');
  const overview = await service.overview(request);
  assert.equal(overview.mode, 'multi');
  assert.deepEqual(overview.repos.map(row => [row.repoKey, row.branch]), [['Peer-Agent', 'PeerAgent/dev/0.1.0'], ['Peer-Knowledge', 'main']]);
  assert.deepEqual(await service.overview({ ...request, root }), { ok: false, code: 'invalid_workspace' });
  for (const repoKey of [external, '../external', 'escape', 'external-metadata', '.', 'plain/nested', 'node_modules']) {
    assert.deepEqual(await service.branches({ ...request, repoKey }), { ok: false, code: 'invalid_repository' });
  }
  assert.deepEqual(await service.overview({ workspaceId: 'other' }), { ok: false, code: 'invalid_workspace' });
});

test('switch, remote tracking and explicit creation retain conflicting local edits', async t => {
  const { root, request, service, repository } = fixture(t);
  const { git, put, commit, base } = repository(root);
  const payload = { ...request, repoKey: '.' };
  git('switch', '-qc', 'destination');
  put('tracked.txt', 'different branch\n'); const target = commit();
  git('switch', '-q', 'main');
  git('config', 'remote.origin.url', 'https://example.invalid/unused');
  git('config', 'remote.origin.fetch', '+refs/heads/*:refs/remotes/origin/*');
  git('update-ref', 'refs/remotes/origin/main', base);
  git('update-ref', 'refs/remotes/origin/feature', target);
  git('symbolic-ref', 'refs/remotes/origin/HEAD', 'refs/remotes/origin/main');
  const listed = await service.branches(payload);
  assert.deepEqual([listed.ok, listed.current, listed.defaultRef, listed.localBranches, listed.remoteBranches],
    [true, 'main', 'origin/main', ['destination', 'main'], ['origin/feature', 'origin/main']]);
  assert.deepEqual(listed.candidates.map(row => [row.kind, row.name]), [
    ['local', 'destination'], ['local', 'main'], ['remote', 'origin/feature'], ['remote', 'origin/main'],
  ]);
  for (const invalid of ['-rf', '../evil', '@{-1}', 'bad..ref', 'bad\nref']) {
    assert.deepEqual(await service.switchBranch({ ...payload, branch: invalid }), { ok: false, code: 'invalid_branch' });
    assert.deepEqual(await service.createBranch({ ...payload, name: invalid, startPoint: 'origin/main' }), { ok: false, code: 'invalid_branch' });
    assert.deepEqual(await service.createBranch({ ...payload, name: 'new', startPoint: invalid }), { ok: false, code: 'invalid_start_point' });
  }
  put('tracked.txt', 'keep this work\n');
  const before = readFileSync(join(root, 'tracked.txt'));
  const index = readFileSync(join(root, '.git', 'index'));
  assert.deepEqual(await service.switchBranch({ ...payload, branch: 'destination' }), { ok: false, code: 'worktree_conflict' });
  assert.deepEqual(await service.createBranch({ ...payload, name: 'new-conflict', startPoint: 'destination' }), { ok: false, code: 'worktree_conflict' });
  assert.equal(git('branch', '--list', 'new-conflict'), '');
  assert.equal(git('branch', '--show-current'), 'main');
  assert.deepEqual(readFileSync(join(root, 'tracked.txt')), before);
  assert.deepEqual(readFileSync(join(root, '.git', 'index')), index);
  git('restore', 'tracked.txt');
  assert.deepEqual(await service.switchBranch({ ...payload, branch: 'destination' }), { ok: true, branch: 'destination' });
  assert.deepEqual(await service.createBranch({ ...payload, name: 'dev/new', startPoint: 'origin/main' }), { ok: true, branch: 'dev/new' });
  assert.equal(git('rev-parse', 'HEAD'), base);
  assert.deepEqual(await service.switchBranch({ ...payload, branch: 'refs/remotes/origin/feature' }), { ok: true, branch: 'feature' });
  assert.equal(git('rev-parse', '--abbrev-ref', '@{u}'), 'origin/feature');
});

test('external checkout filters are blocked before touching the worktree', async t => {
  const { root, request, service, repository } = fixture(t);
  const { git, put, commit } = repository(root);
  git('switch', '-qc', 'filtered');
  put('.gitattributes', '*.txt filter=probe\n');
  put('tracked.txt', 'filtered content\n');
  commit();
  git('switch', '-q', 'main');
  git('config', 'filter.probe.smudge', 'touch filter-ran; cat');
  assert.deepEqual(await service.switchBranch({ ...request, repoKey: '.', branch: 'filtered' }), { ok: false, code: 'external_filter' });
  assert.equal(git('branch', '--show-current'), 'main');
  assert.equal(readFileSync(join(root, 'tracked.txt'), 'utf8'), 'baseline\n');
  assert.equal(existsSync(join(root, '.gitattributes')), false);
  assert.equal(existsSync(join(root, 'filter-ran')), false);
});

test('active and reconciling resource claims block changing the current checkout', async t => {
  const { root, request, service, repository, scheduler } = fixture(t);
  const { git } = repository(root);
  git('branch', 'destination');
  const plan = { planId: 'plan', title: 'Writing task', targetWorkspacePath: root,
    delegationOrigin: { workspaceId: 'bot', sessionId: 'session' } };
  assert.equal(scheduler.reserveResources(plan).allowed, true);
  assert.equal(scheduler.activateResources(plan), true);
  const requestAtRoot = { ...request, repoKey: '.', branch: 'destination' };
  assert.deepEqual(await service.switchBranch(requestAtRoot), { ok: false, code: 'repository_busy' });
  scheduler.protectResources(plan, { state: 'reconciling', evidenceCalls: ['unknown-call'] });
  assert.deepEqual(await service.switchBranch(requestAtRoot), { ok: false, code: 'repository_busy' });
  assert.equal(git('branch', '--show-current'), 'main');
});

test('a second execution host can read existing claims but cannot reserve during user checkout', async t => {
  const { folder, root, repository, scheduler } = fixture(t);
  repository(root);
  const otherHost = createExecutionScheduler({ rootDir: join(folder, 'project-runtime') });
  t.after(() => otherHost.close());
  const plan = { planId: 'next', targetWorkspacePath: root,
    delegationOrigin: { workspaceId: 'bot', sessionId: 'next' } };
  otherHost.prepareResources();
  const entered = Promise.withResolvers();
  const complete = Promise.withResolvers();
  const operation = scheduler.withUserDirectoryMutation([root], async () => {
    entered.resolve();
    await complete.promise;
    return { ok: true };
  });
  await entered.promise;
  try {
    assert.deepEqual(otherHost.resourceSnapshot(), []);
    assert.equal(otherHost.reserveResources(plan).allowed, false);
  } finally { complete.resolve(); }
  assert.deepEqual(await operation, { ok: true });
  assert.equal(otherHost.reserveResources(plan).allowed, true);
});

test('panel and pill share one observed worktree, with explicit refresh, TTL and policy invalidation', async t => {
  const { root, request, repository, scheduler } = fixture(t);
  const { put } = repository(root);
  let now = 0, revision = 'active';
  const service = createBotGitService({ resolveWorkspaceRoot: () => root,
    withUserDirectoryMutation: scheduler.withUserDirectoryMutation,
    scopeRevision: () => revision, clock: () => now });
  const [overview, panel] = await Promise.all([service.overview(request), service.readGitStatus(request)]);
  assert.equal(overview.repos[0].clean, true);
  assert.equal(panel.kind, 'status');
  assert.strictEqual((await service.readGitStatus(request)).observedAt, panel.observedAt);
  put('new.txt', 'change');
  assert.equal((await service.overview(request)).repos[0].clean, true);
  assert.equal((await service.readGitStatus({ ...request, refresh: true })).clean, false);
  assert.equal((await service.overview(request)).repos[0].changedCount, 1);
  put('another.txt', 'change');
  now += 1501;
  assert.equal((await service.overview(request)).repos[0].changedCount, 2);
  put('third.txt', 'change');
  revision = 'downgraded';
  assert.equal((await service.overview(request)).repos[0].changedCount, 3);
  revision = null;
  assert.deepEqual(await service.overview(request), { ok: false, code: 'invalid_workspace' });
  assert.equal((await service.readGitStatus(request)).kind, 'invalid-workspace');
});

test('overlapping seven-worktree reads launch one status per canonical index', { skip: process.platform === 'win32' }, async t => {
  const { root, request, repository, service, commands } = fixture(t);
  const parent = join(root, 'repo-0');
  const { git } = repository(parent);
  for (let i = 1; i < 7; i++) git('worktree', 'add', '-qb', `branch-${i}`, join(root, `repo-${i}`));
  writeFileSync(join(root, 'repo-2', 'tracked.txt'), 'staged on worktree two\n');
  execFileSync('git', ['add', 'tracked.txt'], { cwd: join(root, 'repo-2') });

  const [pill, panel] = await Promise.all([
    service.overview(request),
    service.readGitStatus(request).then(async status => {
      assert.equal(status.kind, 'not-git');
      assert.equal('clean' in status, false);
      return service.overview(request);
    }),
  ]);
  assert.deepEqual(pill, panel);
  assert.equal(pill.repos.length, 7);
  assert.deepEqual(pill.repos.map(repo => [repo.repoKey, repo.stagedCount, repo.clean]),
    Array.from({ length: 7 }, (_, i) => [`repo-${i}`, i === 2 ? 1 : 0, i !== 2]));
  const statusRuns = readFileSync(commands, 'utf8').split('\n').filter(row => row.includes('status --porcelain=v2'));
  assert.equal(statusRuns.length, 7);
  assert.equal(new Set(statusRuns.map(row => row.split('\t')[0])).size, 7);
});

test('saving a default baseline persists the ref and leaves the main checkout untouched', async t => {
  const { root, request, service, repository, commands, dataHome } = fixture(t);
  const { git } = repository(root);
  git('update-ref', 'refs/remotes/origin/main', git('rev-parse', 'HEAD'));
  git('symbolic-ref', 'refs/remotes/origin/HEAD', 'refs/remotes/origin/main');
  const head = git('rev-parse', 'HEAD');
  const before = existsSync(commands) ? readFileSync(commands, 'utf8').length : 0;
  assert.deepEqual(await service.setDefaultBase({ ...request, repoKey: '.', baseRef: 'origin/main' }),
    { ok: true, baseRef: 'origin/main' });
  assert.equal(git('rev-parse', 'HEAD'), head);
  assert.equal(git('branch', '--show-current'), 'main');
  assert.equal((await service.overview(request)).defaultBases['.'], 'origin/main');
  assert.deepEqual(JSON.parse(readFileSync(join(dataHome, 'projects', 'bot', 'git-default-bases.json'), 'utf8')),
    { schemaVersion: 1, bases: { '.': 'origin/main' } });
  if (existsSync(commands)) {
    assert.doesNotMatch(readFileSync(commands, 'utf8').slice(before), /\b(checkout|switch)\b/);
  }
});

test('configured filters remain unknown when the scan cannot confirm a clean worktree', async t => {
  const { root, request, repository, service } = fixture(t);
  const { git } = repository(root);
  git('config', 'filter.fixture.clean', 'cat');
  const [overview, panel] = await Promise.all([service.overview(request), service.readGitStatus(request)]);
  assert.equal(panel.kind, 'status');
  assert.equal(panel.filtersDisabled, true);
  assert.deepEqual([panel.changedCount, panel.clean], [0, null]);
  assert.deepEqual([overview.repos[0].changedCount, overview.repos[0].clean], [0, null]);
});
