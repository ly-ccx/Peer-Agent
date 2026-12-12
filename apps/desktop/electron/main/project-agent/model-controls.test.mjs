import assert from 'node:assert/strict';
import test from 'node:test';
import { mkdtempSync, rmSync } from 'node:fs';
import path from 'node:path';
import os from 'node:os';
import { createBotProfileStore } from '../host-runtime/index.mjs';
import { createBotModelDirectory, projectBotModelViews } from './model-controls.mjs';
import { profilePolicyPatch } from './profile-policy.mjs';

const model = { id: 'm', model: 'test', apiKeyConfigured: true, supportsTools: true,
  supportsReasoning: true, reasoningEffortLevels: ['low', 'high'], defaultEffort: 'low' };

test('bot projection resolves inherited model and filters role capabilities and scope', () => {
  const providers = [model, { ...model, id: 'vision', supportsVision: true }, { ...model, id: 'unavailable', apiKeyConfigured: false }];
  const views = projectBotModelViews({ providers });
  assert.equal(views.project_agent.resolution.selection.modelProviderId, 'm');
  assert.equal(views.project_agent.resolution.selection.reasoningEffort, 'low');
  assert.deepEqual(views.visual_verifier.eligibleModelIds, ['vision']);
  const restricted = projectBotModelViews({ providers, projectPolicy: { scope: { modelProviderIds: ['vision'] } } });
  assert.deepEqual(restricted.project_agent.eligibleModelIds, ['vision']);
  assert.equal(restricted.project_agent.resolution.ok, false);
});

test('profile effort is validated before any write and persists across restart', () => {
  const home = mkdtempSync(path.join(os.tmpdir(), 'peer-model-profile-'));
  try {
    const store = createBotProfileStore({ rootDir: home });
    store.create({ workspaceId: 'workspace', displayName: 'test', agentConversationId: 'c' });
    const policy = { overrides: { project_agent: { mode: 'fixed', modelProviderId: 'm', reasoningEffort: 'high' } } };
    const valid = profilePolicyPatch({ modelPolicy: policy }, [model]);
    assert.equal(valid.ok, true);
    assert.equal(store.save({ ...store.read('workspace'), ...valid.patch }).ok, true);
    const reopened = createBotProfileStore({ rootDir: home });
    assert.equal(reopened.read('workspace').modelPolicy.overrides.project_agent.reasoningEffort, 'high');
    for (const effort of ['max', 'bogus']) {
      const invalid = profilePolicyPatch({ displayName: 'wrong', modelPolicy: { overrides: { project_agent: { mode: 'fixed', modelProviderId: 'm', reasoningEffort: effort } } } }, [model]);
      assert.equal(invalid.ok, false);
      assert.equal(invalid.code, 'INVALID_REASONING_EFFORT');
    }
    assert.equal(reopened.read('workspace').modelPolicy.overrides.project_agent.reasoningEffort, 'high');
    assert.equal(profilePolicyPatch({ modelPolicy: policy }, [{ ...model, supportsReasoning: false }]).ok, false);
  } finally { rmSync(home, { recursive: true, force: true }); }
});

test('editing one role is not blocked by an untouched stale role or scope entry', () => {
  const currentPolicy = {
    scope: { modelProviderIds: ['removed-model', 'm'] },
    overrides: {
      session_worker: { mode: 'fixed', modelProviderId: 'removed-model', reasoningEffort: 'max' },
      verifier: { mode: 'fixed', modelProviderId: 'm', reasoningEffort: 'default' },
    },
  };
  const nextPolicy = {
    ...currentPolicy,
    overrides: {
      ...currentPolicy.overrides,
      project_agent: { mode: 'fixed', modelProviderId: 'm', reasoningEffort: 'low' },
    },
  };
  assert.equal(profilePolicyPatch({ modelPolicy: nextPolicy }, [model], currentPolicy).ok, true);
  // Modifying the stale role to another invalid model/effort still fails validation.
  const badEdit = {
    ...currentPolicy,
    overrides: {
      ...currentPolicy.overrides,
      session_worker: { mode: 'fixed', modelProviderId: 'still-missing', reasoningEffort: 'low' },
    },
  };
  assert.equal(profilePolicyPatch({ modelPolicy: badEdit }, [model], currentPolicy).ok, false);
});

test('Bot detail shares the model catalogue across policies, revisions and the OAuth expiry boundary', () => {
  let now = 1, modelRevision = 1, routingRevision = 1;
  let modelReads = 0, routingReads = 0;
  const directory = createBotModelDirectory({
    clock: () => now,
    revision: () => `${modelRevision}:${routingRevision}`,
    listModels: () => {
      modelReads++;
      return [model, { ...model, id: 'oauth', supportsVision: true, apiKeyConfigured: now < 10,
        oauthStatus: { status: now < 10 ? 'connected' : 'expired', expiresAt: new Date(10).toISOString() } }];
    },
    readRouting: () => { routingReads++; return undefined; },
  });
  const first = directory.project();
  assert.equal(directory.project().modelViews, first.modelViews);
  const scoped = directory.project({ scope: { modelProviderIds: ['oauth'] } });
  assert.equal(scoped.modelOptions, first.modelOptions);
  assert.deepEqual(scoped.modelViews.visual_verifier.eligibleModelIds, ['oauth']);
  assert.deepEqual([modelReads, routingReads], [1, 1]);
  modelRevision++;
  assert.notEqual(directory.project().modelOptions, first.modelOptions);
  routingRevision++;
  directory.project();
  now = 10;
  assert.deepEqual(directory.project().modelViews.visual_verifier.eligibleModelIds, []);
  directory.invalidate();
  directory.project();
  assert.deepEqual([modelReads, routingReads], [5, 5]);
});
