import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, realpathSync, renameSync, rmSync, statSync, utimesSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { createGoalPlanStore } from './goal-plan-store.mjs';
import { createBotDocumentResolver } from './bot-document-reference.mjs';
import { createBotDocumentSources } from './bot-document-sources.mjs';

test('Desktop document sources merge current Bot registrations with legacy workspace settings', () => {
  const root = path.resolve('test-workspaces');
  const bot = path.join(root, 'bot'), classic = path.join(root, 'classic');
  const active = path.join(root, 'active'), otherBot = path.join(root, 'other-bot');
  let registered = [bot, otherBot];
  const directory = { workspacePaths: () => registered, get: id => id === 'bot' ? { ok: true, path: bot } : null };
  const sources = createBotDocumentSources({
    getProjectAccess: () => ({ directory }),
    getSettings: () => ({ workspaces: [{ path: classic }, bot, 'relative', null, `${root}\0`], activeWorkspace: active }),
  });
  assert.deepEqual(sources.getKnownRoots(), [classic, bot, active, otherBot]);
  assert.deepEqual(sources.getWorkspace('bot'), { ok: true, path: bot });
  registered = [bot];
  assert.deepEqual(sources.getKnownRoots(), [classic, bot, active]);
});

test('task document reads use the Native Core session and see newly published and replaced GoalPlans', async t => {
  const home = realpathSync(mkdtempSync(path.join(tmpdir(), 'peer-document-sources-')));
  t.after(() => rmSync(home, { recursive: true, force: true }));
  const workspace = path.join(home, 'project'), storeDir = path.join(home, 'goal-plans');
  const worktree = path.join(storeDir, 'worktree-a'), updatedWorktree = path.join(storeDir, 'worktree-b');
  for (const folder of [workspace, worktree, updatedWorktree]) mkdirSync(folder, { recursive: true });
  for (const folder of [worktree, updatedWorktree]) writeFileSync(path.join(folder, 'result.md'), 'result');

  const plans = createGoalPlanStore({ storeDir });
  const task = { planId: 'native-plan', sessionId: 'native-session' };
  const workspaceId = 'bot';
  const session = { sessionId: task.sessionId, workspaceId, report: { planId: task.planId } };
  const role = { providerId: 'provider', modelId: 'model', modelProviderId: 'provider', family: 'family' };
  const stamped = new Date('2026-11-30T00:00:00Z');
  const plan = { planId: task.planId, status: 'executing', tasks: [],
    delegationOrigin: { workspaceId, sessionId: task.sessionId, anchorMessageId: 'anchor', inputId: 'input',
      modelSelection: { worker: role, explorer: role, verifier: role, resolvedAt: stamped.toISOString() } },
    deliveryBinding: { executionIsolation: 'worktree', worktreePath: worktree, repoId: 'repo',
      targetBranch: 'main', targetBranchSource: 'workspace_head', baseCommit: 'a'.repeat(40) } };
  const file = path.join(storeDir, `${task.planId}.json`);
  function publishPlan(record) {
    const temp = `${file}.tmp`;
    writeFileSync(temp, `${JSON.stringify(record, null, 2)}\n`);
    utimesSync(temp, stamped, stamped);
    renameSync(temp, file);
  }

  let nativeSession = session;
  const access = { directory: { get: () => ({ ok: true, path: workspace }) },
    getSessionAsync: async id => id === task.sessionId ? nativeSession : null,
    getSession: () => assert.fail('an asynchronous miss must not fall back to stale JS session facts') };
  const sources = createBotDocumentSources({ getSettings: () => ({}), getProjectAccess: () => access });
  const resolve = createBotDocumentResolver({ ...sources, environment: {}, getTaskPlan: plans.getPlan });
  const reference = { workspaceId, task, path: 'result.md' };
  assert.equal((await resolve(reference)).status, 'scope_denied');
  publishPlan(plan);
  assert.equal((await resolve(reference)).target, path.join(worktree, 'result.md'));
  const first = statSync(file);
  publishPlan({ ...plan, deliveryBinding: { ...plan.deliveryBinding, worktreePath: updatedWorktree } });
  const replacement = statSync(file);
  assert.equal(replacement.size, first.size);
  assert.equal(replacement.mtimeMs, first.mtimeMs);
  assert.equal((await resolve(reference)).target, path.join(updatedWorktree, 'result.md'));
  nativeSession = null;
  assert.equal((await resolve(reference)).status, 'scope_denied');
  delete access.getSessionAsync;
  access.getSession = () => session;
  assert.equal((await resolve(reference)).target, path.join(updatedWorktree, 'result.md'));
});
