import assert from 'node:assert/strict';
import { execFile, execFileSync } from 'node:child_process';
import { EventEmitter } from 'node:events';
import { chmodSync, existsSync, mkdtempSync, mkdirSync, readFileSync, readdirSync, realpathSync, renameSync,
  rmSync, statSync, symlinkSync, watch, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { promisify } from 'node:util';
import { createBotDocumentResolver } from './bot-document-reference.mjs';
import { createDocumentPreviewAccess } from './document-preview-access.mjs';
import { createDocumentPathPolicy } from './document-preview-path.mjs';
import { createDocumentPreviewSources } from './document-preview-sources.mjs';
import { createFileAccessApplicationService } from './file-access-application-service.mjs';
import { createBotGitService } from './project-agent/bot-git-service.mjs';

function fixture(t) {
  const base = realpathSync(mkdtempSync(path.join(os.tmpdir(), 'preview-access-')));
  t.after(() => rmSync(base, { recursive: true, force: true }));
  const home = path.join(base, '.peer-agent');
  const workspace = path.join(base, 'Documents', 'Develop', 'peer-dev');
  const repo = path.join(workspace, 'Peer-Agent');
  mkdirSync(repo, { recursive: true });
  mkdirSync(home);
  const output = path.join(base, 'Documents', 'Peer-Agent-remote-branch-resume-audit-2026-12-01-final.json');
  const temporary = path.join(base, 'report.md');
  const json = '{"branches":144,"status":"verified"}\n';
  writeFileSync(output, json);
  writeFileSync(temporary, '# Offline report\n');
  const isProtected = createDocumentPathPolicy({ dataHome: home });
  const ws = id => id === 'bot' ? { ok: true, path: workspace } : null;
  const scoped = createBotDocumentResolver({ getWorkspace: ws, environment: {}, isProtected,
    getTaskSession: id => sessions.get(id), getTaskPlan: id => plans.get(id) });
  let policy = { workspaceId: 'bot', conversationId: 'chat', accessLevel: 'full_local', revision: 1 };
  let viewing = 'bot';
  const histories = new Map();
  const plans = new Map();
  const sessions = new Map();
  const git = createBotGitService({ resolveWorkspaceRoot: id => ws(id)?.path, withUserDirectoryMutation: () => {} });
  const ports = createDocumentPreviewSources({
    getProjectAccess: () => ({ directory: { get: ws, conversationId: id => ws(id) ? 'chat' : null },
      readAccessPolicy: () => ({ ok: true, policy }), getSession: id => sessions.get(id), containsDocumentWorktree: git.containsDocumentWorktree }),
    conversations: { readInteractionProcess: id => histories.get(id) },
    goalPlans: { getPlan: id => plans.get(id) }, dataHome: home, getViewingWorkspace: () => viewing,
  });
  const access = createDocumentPreviewAccess({ resolveScoped: scoped, ...ports, isProtected });
  const service = createFileAccessApplicationService({ resolveBotDocument: scoped, resolveDocumentPreview: access.resolve, isProtected,
    getSettings: () => ({}), pathExists: existsSync, statPath: statSync, readDirectory: readdirSync, readFile: readFileSync,
    writeFile: writeFileSync, createDirectory: mkdirSync, watchDirectory: watch,
    executeGit: (cwd, args, options) => promisify(execFile)('git', args, { cwd, ...options }),
  });
  const sender = new EventEmitter();
  const cite = (file, extra = {}) => ({ workspaceId: 'bot', path: file, ...extra });
  const request = (file, extra = {}, reference = cite(file)) => access.request(sender, { reference, conversationId: 'chat', ...extra });
  const read = (file, token, ref = cite(file), owner = sender) => service.readFile({ documentReference: ref }, undefined, { token, sender: owner });
  return { access, service, sender, base, home, workspace, repo, output, temporary, json,
    cite, read, request, histories, plans, sessions, setPolicy: level => { policy = { ...policy, revision: policy.revision + 1, accessLevel: level }; },
    view: id => { viewing = id; } };
}

test('reply click previews a report above peer-dev and a temporary Markdown file in full mode', async t => {
  const f = fixture(t);
  const inside = path.join(f.repo, 'README.md');
  writeFileSync(inside, '# Repository\n');
  assert.equal((await f.request(inside)).status, 'scoped');
  assert.equal((await f.read(inside)).content, '# Repository\n');
  for (const [file, content] of [[f.output, f.json], [f.temporary, '# Offline report\n']]) {
    assert.equal((await f.read(file)).status, 'scope_denied');
    const allowed = await f.request(file);
    assert.equal(allowed.status, 'allowed');
    assert.equal(allowed.source, 'external');
    const metadata = await f.read(file, allowed.token, f.cite(file, { metadataOnly: true }));
    assert.equal(metadata.resolvedPath, realpathSync(file));
    assert.equal(metadata.content, '');
    assert.equal((await f.read(metadata.resolvedPath, allowed.token)).content, content);
    assert.deepEqual(await f.read(file, allowed.token, f.cite(file), new EventEmitter()), { ok: false, status: 'scope_denied', content: '' });
    assert.equal((await f.read(inside, allowed.token)).status, 'scope_denied');
  }
});

test('restricted preview challenge grants one canonical file, survives mode reads and expires on revoke or navigation', async t => {
  const f = fixture(t);
  f.setPolicy('ask_before_local');
  const pending = await f.request(f.output);
  assert.equal(pending.status, 'scope_denied');
  assert.equal(pending.canRequestSingleFilePreview, true);
  assert.equal(pending.path, f.output);
  assert.equal((await f.read(f.output, pending.challenge)).status, 'scope_denied');
  assert.equal((await f.request(f.temporary, { challenge: pending.challenge })).status, 'scope_denied');
  const allowed = await f.request(f.output, { challenge: pending.challenge });
  assert.equal((await f.request(f.output, { challenge: pending.challenge })).status, 'scope_denied');
  assert.equal((await f.read(f.output, allowed.token)).content, f.json);
  f.setPolicy('full_local');
  assert.equal((await f.read(f.output, allowed.token)).status, 'scope_denied');
  const click = await f.request(f.output);
  f.view('other');
  assert.equal((await f.read(f.output, click.token)).status, 'scope_denied');
  f.view('bot');
  f.sender.emit('did-start-navigation', { isMainFrame: true, isSameDocument: false });
  assert.equal((await f.read(f.output, click.token)).status, 'scope_denied');
});

test('provenance uses a successful receipt in the reply turn or its proven child conversation', async t => {
  const f = fixture(t);
  const plan = { planId: 'plan', conversationId: 'child',
    delegationOrigin: { parentConversationId: 'chat', workspaceId: 'bot', sessionId: 'work' } };
  f.plans.set('plan', plan);
  f.sessions.set('work', { workspaceId: 'bot', sessionId: 'work', report: { planId: 'plan' } });
  const messages = [{ id: 'reply', turnId: 'turn', kind: 'agent_reply' }, { id: 'turn', kind: 'agent_turn',
    rounds: [{ toolCalls: [{ name: 'write_file', result: { path: f.temporary, kind: 'file_write_result', tool: 'write_file', status: 'success' } }] }] }];
  f.histories.set('chat', { messages });
  assert.equal((await f.request(f.temporary, { messageId: 'reply' })).source, 'conversation');
  assert.equal((await f.request(f.temporary, { messageId: 'another-reply' })).source, 'external');
  f.histories.set('child', { messages });
  assert.equal((await f.request(f.temporary, { messageId: 'reply' }, f.cite(f.temporary, { task: { planId: 'plan', sessionId: 'work' } }))).source, 'conversation');
  f.setPolicy('ask_before_local');
  assert.equal((await f.request(f.temporary, { messageId: 'reply' })).canRequestSingleFilePreview, true);
});

test('real linked Git worktrees and owned application worktrees remain readable and return a single-file Diff', async t => {
  const f = fixture(t);
  const git = (dir, ...args) => execFileSync('git', ['-C', dir, ...args], { stdio: 'ignore' });
  git(f.repo, 'init');
  writeFileSync(path.join(f.repo, 'README.md'), '# Original\n');
  git(f.repo, 'add', '.');
  git(f.repo, '-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.invalid', 'commit', '-m', 'initial');
  const linked = path.join(f.base, 'sibling-checkout');
  const managed = path.join(f.home, 'goal-plans', 'worktrees', 'plan');
  mkdirSync(path.dirname(managed), { recursive: true });
  git(f.repo, 'worktree', 'add', '--detach', linked, 'HEAD');
  git(f.repo, 'worktree', 'add', '--detach', managed, 'HEAD');
  const file = path.join(linked, 'README.md');
  const managedFile = path.join(managed, 'README.md');
  writeFileSync(file, '# Changed\n');
  f.plans.set('plan', { planId: 'plan', conversationId: 'child', baseCommit: 'a'.repeat(40),
    deliveryBinding: { executionIsolation: 'worktree', worktreePath: managed },
    delegationOrigin: { parentConversationId: 'chat', workspaceId: 'bot', sessionId: 'work' } });
  f.sessions.set('work', { workspaceId: 'bot', sessionId: 'work', report: { planId: 'plan' } });
  f.setPolicy('ask_before_local');
  const allowed = await f.request(file);
  assert.equal(allowed.source, 'worktree');
  const diff = await f.service.getGitDiff({ documentReference: f.cite(file), comparison: 'working' }, { token: allowed.token, sender: f.sender });
  assert.match(diff.diffText, /^\+# Changed$/m);
  assert.equal((await f.read(managedFile)).status, 'sensitive_path');
  const managedAllowed = await f.request(managedFile);
  assert.equal(managedAllowed.source, 'worktree');
  assert.equal((await f.read(managedFile, managedAllowed.token)).content, '# Original\n');
});

test('sensitive lexical and physical paths never offer confirmation, including ordinary preview reads', async t => {
  const f = fixture(t);
  const sensitive = [['.ssh', 'id_rsa'], ['.aws', 'credentials'], ['.gnupg', 'store'], ['.kube', 'config'],
    ['Library', 'Keychains', 'login.keychain-db'], ['.peer-agent', 'tokens.json']];
  for (const parts of sensitive) {
    const target = path.join(f.base, ...parts);
    mkdirSync(path.dirname(target), { recursive: true });
    writeFileSync(target, 'fixture secret');
    const alias = path.join(f.repo, `alias-${parts[0]}.md`);
    symlinkSync(target, alias, 'file');
    for (const file of [target, alias]) {
      const result = await f.request(file);
      assert.deepEqual(result, { ok: false, status: 'sensitive_path' });
      assert.equal((await f.read(file)).status, 'sensitive_path');
      assert.equal((await f.service.readFile({ absPath: file })).status, 'sensitive_path');
    }
  }
  f.setPolicy('ask_before_local');
  const traversal = `${f.repo}/../../../.ssh/id_rsa`;
  assert.equal((await f.request(traversal)).canRequestSingleFilePreview, undefined);
  assert.equal((await f.read(traversal)).status, 'sensitive_path');
  symlinkSync(f.temporary, path.join(f.repo, 'escape.md'), 'file');
  assert.equal((await f.request(path.join(f.repo, 'escape.md'))).canRequestSingleFilePreview, undefined);
  assert.equal((await f.request(path.join(f.base, 'missing.md'))).status, 'not_found');
  assert.equal((await f.request(path.join(f.base, 'Documents'))).status, 'not_file');
  if (process.getuid?.() > 0) {
    chmodSync(f.temporary, 0o000);
    assert.deepEqual(await f.request(f.temporary), { ok: false, status: 'permission_denied' });
  }
});

test('approval and subsequent reads fail when the file is replaced and retain binary and size bounds', async t => {
  const f = fixture(t);
  f.setPolicy('ask_before_local');
  const pending = await f.request(f.temporary);
  renameSync(f.temporary, `${f.temporary}.old`);
  writeFileSync(f.temporary, '# Another file\n');
  assert.equal((await f.request(f.temporary, { challenge: pending.challenge })).status, 'source_changed');
  f.setPolicy('full_local');
  const allowed = await f.request(f.temporary);
  writeFileSync(f.temporary, Buffer.alloc(2 * 1024 * 1024 + 1, 97));
  assert.equal((await f.read(f.temporary, allowed.token)).status, 'too_large');
  writeFileSync(f.temporary, Buffer.from([0, 65]));
  assert.equal((await f.read(f.temporary, allowed.token)).status, 'binary');
  renameSync(f.temporary, `${f.temporary}.new`);
  symlinkSync(f.output, f.temporary, 'file');
  assert.equal((await f.read(f.temporary, allowed.token)).status, 'source_changed');
});
