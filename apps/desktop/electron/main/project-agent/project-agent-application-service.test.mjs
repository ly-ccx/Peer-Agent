import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, rmSync, statSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';

import { createInputQueue } from '../host-runtime/project-agent/input-queue.mjs';
import { createProjectAgentApplicationService } from './project-agent-application-service.mjs';

const METHODS = [
  ['list', {}],
  ['get', { workspaceId: 'ws-1' }],
  ['readAvatar', { workspaceId: 'ws-1' }],
  ['create', { kind: 'managed', name: '笔记' }],
  ['updateProfile', { workspaceId: 'ws-1', displayName: '新名字' }],
  ['rebindFolder', { workspaceId: 'ws-1', workspacePath: '/tmp/next' }],
  ['deleteBot', { workspaceId: 'ws-1' }],
  ['readInputDraft', { workspaceId: 'ws-1', surface: 'desktop' }],
  ['writeInputDraft', { workspaceId: 'ws-1', surface: 'desktop' }],
  ['submitInput', { workspaceId: 'ws-1', inputId: 'in-1', text: '你好' }],
  ['readConversation', { workspaceId: 'ws-1' }],
  ['stopResponse', { workspaceId: 'ws-1', turnId: 't' }],
  ['listSessions', { workspaceId: 'ws-1' }],
  ['getSession', { sessionId: 'sess-1' }],
  ['cancelSession', { sessionId: 'sess-1' }],
  ['resumeSession', { sessionId: 'sess-1', workspaceId: 'ws-1', requestId: 'request' }],
  ['listApprovals', { workspaceId: 'ws-1' }],
  ['decideApproval', { workspaceId: 'ws-1', approvalId: 'ap-1', decision: 'approve' }],
  ['markRead', { workspaceId: 'ws-1' }],
  ['search', { query: '笔记' }],
  ['listHistory', { workspaceId: 'ws-1' }],
  ['continueHistory', { workspaceId: 'ws-1', conversationId: 'conv-1' }],
  ['startFamiliarize', { workspaceId: 'ws-1' }],
];

test('开关关闭时每个通道都拒绝，并且不写文件', async () => {
  const service = createProjectAgentApplicationService({ enabled: () => false });
  for (const [method, payload] of METHODS) {
    const result = await service[method](payload);
    assert.equal(result.ok, false, method);
    assert.equal(result.code, 'PROJECT_AGENT_DISABLED', method);
  }
  service.dispose();
});

test('100ms 内的多次变化合并成一次，并带上全部 workspaceId', async () => {
  const scheduled = [];
  const broadcasts = [];
  const service = createProjectAgentApplicationService({
    enabled: () => true,
    classicCoreBridge: {
      isAvailable: () => true,
      isProjectBotHostActive: () => true,
      projectBotMarkRead: async () => ({ ok: true, changed: true }),
    },
    broadcast: (channel, payload) => broadcasts.push({ channel, payload }),
    schedule: (fn, ms) => {
      scheduled.push({ fn, ms });
      return scheduled.length;
    },
  });
  await service.markRead({ workspaceId: 'ws-1' });
  await service.markRead({ workspaceId: 'ws-2' });
  await service.markRead({ workspaceId: 'ws-1' });
  assert.equal(scheduled.length, 1);
  assert.equal(scheduled[0].ms, 100);
  scheduled[0].fn();
  assert.deepEqual(broadcasts, [{ channel: 'project-agent:changed', payload: { workspaceIds: ['ws-1', 'ws-2'] } }]);
  service.dispose();
});

test('rust bot host deleteBot finalizes cleanup errors', async () => {
  const rustCalls = [];
  const bridge = {
    isAvailable: () => true,
    isProjectBotHostActive: () => true,
    projectBotDelete: async (payload) => {
      rustCalls.push(['delete', payload]);
      if (payload.phase === 'prepare') {
        return {
          ok: true,
          archived: true,
          managed: true,
          path: '/tmp/nonexistent-managed-folder-for-test',
          profile: {
            workspaceId: payload.workspaceId,
            managed: true,
            status: 'archived',
            deletionCleanup: {
              folder: '/tmp/nonexistent-managed-folder-for-test',
              trashPending: true,
              removePending: true,
            },
          },
        };
      }
      return {
        ok: false,
        archived: true,
        cleanupPending: true,
        code: payload.cleanupError || 'CLEANUP_FAILED',
      };
    },
  };
  const service = createProjectAgentApplicationService({
    enabled: () => true,
    classicCoreBridge: bridge,
    moveToTrash: async () => ({ ok: true }),
    removeWorkspace: async () => {
      throw Object.assign(new Error('disk locked'), { code: 'REMOVE_FAILED' });
    },
  });

  const delFailed = await service.deleteBot({ workspaceId: 'w1', confirmManaged: true });
  assert.equal(delFailed.ok, false);
  assert.equal(delFailed.cleanupPending, true);
  assert.equal(delFailed.code, 'REMOVE_FAILED');
  assert.equal(rustCalls[1][0], 'delete');
  assert.equal(rustCalls[1][1].phase, 'finalize');
  assert.equal(rustCalls[1][1].folderRemoved, false);
  service.dispose();
});

test('rebindFolder delegates folder selection and syncs workspace settings through Rust Core bridge', async t => {
  const root = mkdtempSync(path.join(os.tmpdir(), 'rebind-folder-app-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const oldFolder = path.join(root, 'old-repo');
  const nextFolder = path.join(root, 'next-repo');
  mkdirSync(oldFolder);
  mkdirSync(nextFolder);

  const bridgeCalls = [];
  const bridgeSynced = [];
  let picked = null;
  let sawCurrentPath = null;
  const rustService = createProjectAgentApplicationService({
    enabled: () => true,
    classicCoreBridge: {
      isAvailable: () => true,
      async projectBotGet() { return { ok: true, path: oldFolder }; },
      async projectBotRebindFolder(params) {
        bridgeCalls.push(params);
        return {
          ok: true,
          workspaceId: params.workspaceId,
          path: params.workspacePath,
          previousPath: oldFolder,
          pathExists: true,
          unchanged: false,
          profile: { workspaceId: params.workspaceId, displayName: 'Moved Bot', managed: false },
        };
      },
    },
    chooseFolder: async (_sender, currentPath) => {
      sawCurrentPath = currentPath;
      return picked;
    },
    syncReboundWorkspace: (info) => bridgeSynced.push(info),
    schedule: () => 1,
  });

  assert.deepEqual(await rustService.rebindFolder({ workspaceId: 'ws-rust-1' }), { ok: false, code: 'CANCELLED' });
  assert.equal(sawCurrentPath, oldFolder);

  picked = nextFolder;
  const rustRes = await rustService.rebindFolder({ workspaceId: 'ws-rust-1' });
  assert.equal(rustRes.ok, true);
  assert.deepEqual(bridgeCalls, [{ workspaceId: 'ws-rust-1', workspacePath: nextFolder }]);
  assert.equal(bridgeSynced.length, 1);
  assert.equal(bridgeSynced[0].path, nextFolder);
  rustService.dispose();
});

test('rust bot host compacts draft-backed images to draftBlobDigest on submit and falls back on DRAFT_TOO_LARGE_FOR_RPC read', async t => {
  const root = mkdtempSync(path.join(os.tmpdir(), 'draft-compact-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const workspaceId = 'ws-img-compact';
  const digest = 'a'.repeat(64);
  const wsRoot = path.join(root, workspaceId);
  mkdirSync(path.join(wsRoot, 'input-drafts'), { recursive: true });
  mkdirSync(path.join(wsRoot, 'input-draft-blobs'), { recursive: true });
  writeFileSync(
    path.join(wsRoot, 'input-drafts', 'desktop.json'),
    JSON.stringify({ schemaVersion: 1, revision: 1, draft: { text: '', quote: null, attachmentIds: ['att-1'] }, pending: [], uploads: { 'att-1': digest } }),
  );
  writeFileSync(
    path.join(wsRoot, 'input-draft-blobs', `${digest}.json`),
    JSON.stringify({ id: 'att-1', name: '8k.png', mimeType: 'image/png', size: 123456, sourceKind: 'user_upload', kind: 'image', dataUrl: 'data:image/png;base64,AAAA' }),
  );

  const submittedCalls = [];
  let localReadCalled = false;
  const service = createProjectAgentApplicationService({
    enabled: () => true,
    draftRootDir: root,
    inputDrafts: {
      read(payload) {
        localReadCalled = true;
        return { ok: true, snapshot: { revision: 1, draft: { text: 'huge-draft', quote: null, attachments: [] }, pending: [] }, fromLocal: payload.workspaceId };
      },
      write() { return { ok: true, revision: 2 }; },
    },
    classicCoreBridge: {
      isAvailable: () => true,
      isProjectBotHostActive: () => true,
      async projectBotReadInputDraft() { return { ok: false, code: 'DRAFT_TOO_LARGE_FOR_RPC' }; },
      async projectBotSubmitInput(params) {
        submittedCalls.push(params);
        return { ok: true, input: { inputId: params.inputId }, delivery: 'queued' };
      },
    },
    schedule: () => 1,
  });

  const draftRes = await service.readInputDraft({ workspaceId, surface: 'desktop' });
  assert.equal(draftRes.ok, true);
  assert.equal(localReadCalled, true);
  assert.equal(draftRes.snapshot.draft.text, 'huge-draft');

  const submitRes = await service.submitInput({
    workspaceId,
    inputId: 'in-big-1',
    surface: 'desktop',
    text: 'look at these',
    attachments: [
      { id: 'att-1', name: '8k.png', mimeType: 'image/png', size: 123456, sourceKind: 'user_upload', kind: 'image', dataUrl: 'data:image/png;base64,AAAA' },
      { id: 'att-inline', name: 'quick.png', mimeType: 'image/png', size: 100, sourceKind: 'user_upload', kind: 'image', dataUrl: 'data:image/png;base64,BBBB' },
    ],
  });
  assert.equal(submitRes.ok, true);
  assert.equal(submittedCalls.length, 1);
  assert.equal(submittedCalls[0].attachments[0].draftBlobDigest, digest);
  assert.equal('dataUrl' in submittedCalls[0].attachments[0], false);
  assert.equal(submittedCalls[0].attachments[1].dataUrl, 'data:image/png;base64,BBBB');
  service.dispose();
});

test('browser upload uses the requesting window picker after Core requests a file', async () => {
  const sender = { id: 4 };
  const payload = { workspaceId: 'w', approvalId: 'upload', operationId: 'op', decision: 'allow_once' };
  const requests = [];
  let selection = null;
  const service = createProjectAgentApplicationService({
    enabled: () => true,
    classicCoreBridge: {
      isProjectBotHostActive: () => true,
      projectBotDecideApproval: async request => {
        requests.push(request);
        return request.selectedUploadPath ? { ok: true } : { ok: false, code: 'BROWSER_UPLOAD_SELECTION_REQUIRED' };
      },
    },
    chooseUploadFile: async window => {
      assert.equal(window, sender);
      return selection;
    },
  });
  assert.equal((await service.decideApproval({ ...payload, selectedUploadPath: '/forged' }, sender)).code, 'INVALID_INPUT');
  assert.equal(requests.length, 0);
  assert.equal((await service.decideApproval(payload, sender)).code, 'FILE_SELECTION_CANCELLED');
  assert.deepEqual(requests, [payload]);
  selection = '/fixture/selected-file';
  assert.deepEqual(await service.decideApproval(payload, sender), { ok: true });
  assert.deepEqual(requests.slice(1), [payload, { ...payload, selectedUploadPath: selection }]);
  service.dispose();
});

test('search reports SEARCH_UNAVAILABLE when Rust Core fails or is unavailable', async () => {
  const offline = createProjectAgentApplicationService({ enabled: () => true });
  assert.deepEqual(await offline.search({ query: 'notes' }), { ok: false, code: 'SEARCH_UNAVAILABLE' });
  offline.dispose();

  const nativeService = createProjectAgentApplicationService({
    enabled: () => true,
    classicCoreBridge: { isAvailable: () => true, projectBotSearch: async () => { throw new Error('Core offline'); } },
  });
  assert.deepEqual(await nativeService.search({ query: 'notes' }), { ok: false, code: 'SEARCH_UNAVAILABLE' });
  nativeService.dispose();
});

test('Core receives runtime binding patches, explicit clears and single-input overrides without reinterpretation', async () => {
  const calls = [];
  const bridge = {
    isAvailable: () => true, isProjectBotHostActive: () => true,
    projectProfileUpdate: async request => { calls.push(request); return { ok: false, code: 'runtime_model_outside_scope' }; },
    projectBotSubmitInput: async request => { calls.push(request); return { ok: true }; },
  };
  const service = createProjectAgentApplicationService({ enabled: () => true, directory: { list: () => [] }, classicCoreBridge: bridge });
  const runtime = { kind: 'codex', model: 'test-model', effort: 'high' };
  const profile = { workspaceId: 'w', runtimeBinding: runtime };
  assert.equal((await service.updateProfile(profile)).code, 'runtime_model_outside_scope');
  await service.updateProfile({ ...profile, runtimeBinding: null });
  await service.submitInput({ workspaceId: 'w', inputId: 'i', text: 'test', runtimeOverride: runtime });
  assert.deepEqual(calls, [profile, { workspaceId: 'w', runtimeBinding: null },
    { workspaceId: 'w', inputId: 'i', text: 'test', surface: 'desktop', runtimeOverride: runtime }]);
  bridge.isAvailable = bridge.isProjectBotHostActive = () => false;
  assert.equal((await service.updateProfile(profile)).code, 'peer_core_not_ready');
  assert.equal((await service.submitInput({ workspaceId: 'w', runtimeOverride: runtime })).code, 'peer_core_not_ready');
  service.dispose();
});

test('compatibility queue creates a private input log', { skip: process.platform === 'win32' }, t => {
  const rootDir = mkdtempSync(path.join(os.tmpdir(), 'peer-private-queue-'));
  t.after(() => rmSync(rootDir, { recursive: true, force: true }));
  createInputQueue({ rootDir }).submitInput({ workspaceId: 'ws', inputId: 'i', surface: 'desktop', text: 'Hello' });
  assert.equal(statSync(path.join(rootDir, 'ws', 'input-queue.jsonl')).mode & 0o777, 0o600);
});

test('compatibility feedback enters the Core first-input lock with its original input ID and no JS queue write', async t => {
  const rootDir = mkdtempSync(path.join(os.tmpdir(), 'peer-runtime-feedback-'));
  t.after(() => rmSync(rootDir, { recursive: true, force: true }));
  const calls = [];
  const queue = () => createInputQueue({ rootDir, resolveConversationId: () => 'parent' });
  const service = () => createProjectAgentApplicationService({
    enabled: () => true, resolveConversationId: () => 'parent',
    classicCoreBridge: {
      isAvailable: () => true, isProjectBotHostActive: () => true,
      projectBotSubmitInput: async request => {
        calls.push(request);
        assert.equal(queue().findSubmission(request.workspaceId, request.inputId), null);
        return request.runtimeOverride.kind === 'codex' ? { ok: true } : { ok: false, code: 'CONVERSATION_RUNTIME_LOCKED' };
      },
    },
  });
  const hash = 'sha256:' + 'a'.repeat(64);
  const request = {
    workspaceId: 'w', inputId: 'stable-id', text: 'Review the selection', runtimeOverride: { kind: 'codex', effort: 'high' },
    resourceFeedback: [{
      id: 'feedback', recipient: { workspaceId: 'w', conversationId: 'parent' }, capturedAt: '2026-12-05T00:00:00.000Z',
      resource: { kind: 'document', mode: 'preview', reference: { workspaceId: 'w', path: '/repo/readme.md', kind: 'file' } },
      version: { kind: 'content', resourceId: hash, contentVersion: hash },
      excerpt: 'selected lines', selection: { kind: 'discussion' },
    }],
  };
  assert.equal((await service().submitInput(request)).ok, true);
  assert.equal((await service().submitInput(request)).ok, true);
  assert.deepEqual(calls[0], calls[1]);
  assert.deepEqual(JSON.parse(calls[0].attachments[0].text), request.resourceFeedback);
  assert.equal(calls[0].conversationId, 'parent');
  assert.equal((await service().submitInput({ ...request, runtimeOverride: { kind: 'peer' } })).code, 'CONVERSATION_RUNTIME_LOCKED');
  assert.equal((await service().submitInput({ ...request, conversationId: 'another' })).code, 'RESOURCE_FEEDBACK_RECIPIENT_CHANGED');
  assert.equal(calls.length, 3);
});

test('submitInput awaits bridge rejections and preserves controlled domain error codes', async () => {
  for (const [thrownCode, expectedCode] of [
    ['RESOURCE_FEEDBACK_ATTACHMENT_LIMIT', 'RESOURCE_FEEDBACK_ATTACHMENT_LIMIT'],
    ['INTERACTIVE_FEEDBACK_UNAVAILABLE', 'INTERACTIVE_FEEDBACK_UNAVAILABLE'],
    ['RESOURCE_FEEDBACK_SOURCE_CHANGED', 'RESOURCE_FEEDBACK_SOURCE_CHANGED'],
    ['MATTER_RUN_UNAVAILABLE', 'MATTER_RUN_UNAVAILABLE'],
    ['EMPTY_INPUT', 'EMPTY_INPUT'],
    ['invalid_runtime_binding', 'invalid_runtime_binding'],
    ['runtime_attachment_unsupported', 'RUNTIME_ATTACHMENT_UNSUPPORTED'],
    ['UNEXPECTED_CRASH', 'INPUT_SUBMISSION_FAILED'],
  ]) {
    const service = createProjectAgentApplicationService({
      enabled: () => true,
      classicCoreBridge: {
        isAvailable: () => true,
        isProjectBotHostActive: () => true,
        projectBotSubmitInput: async () => {
          throw Object.assign(new Error(`boom:${thrownCode}`), { code: thrownCode });
        },
      },
    });
    const res = await service.submitInput({ workspaceId: 'w', inputId: 'id-1', text: 'hello' });
    assert.equal(res.ok, false, thrownCode);
    assert.equal(res.code, expectedCode, thrownCode);
    service.dispose();
  }
});

test('readConversation preserves matching matter activity and filters cross-thread or unresolved activity', async () => {
  const matterActivity = {
    workspaceId: 'ws-1',
    conversationId: 'matter-42',
    turnId: 'turn-matter-42',
    phase: 'thinking',
    replyText: 'streaming',
    segments: [],
  };
  const service = createProjectAgentApplicationService({
    enabled: () => true,
    resolveConversationId: () => 'conv-main',
    readActivity: () => matterActivity,
    classicCoreBridge: {
      isAvailable: () => true,
      isProjectBotHostActive: () => true,
      projectBotReadConversation: async payload => (
        payload.matterId
          ? { ok: true, messages: [], activity: matterActivity }
          : { ok: true, messages: [], threadRuntime: { conversationId: 'conv-main', runtimeState: 'locked' } }
      ),
    },
  });

  const matterPage = await service.readConversation({ workspaceId: 'ws-1', matterId: 'matter-42' });
  assert.equal(matterPage.ok, true);
  assert.deepEqual(matterPage.activity, matterActivity);

  const mainPage = await service.readConversation({ workspaceId: 'ws-1' });
  assert.equal(mainPage.ok, true);
  assert.equal(mainPage.activity, null);

  // Also ensure an unresolved targetConversationId never leaks cross-thread activity.
  const unresolvedService = createProjectAgentApplicationService({
    enabled: () => true,
    readActivity: () => matterActivity,
    classicCoreBridge: {
      isAvailable: () => true,
      isProjectBotHostActive: () => true,
      projectBotReadConversation: async () => ({ ok: true, messages: [] }),
    },
  });
  const unresolvedPage = await unresolvedService.readConversation({ workspaceId: 'ws-1' });
  assert.equal(unresolvedPage.ok, true);
  assert.equal(unresolvedPage.activity, null);

  service.dispose();
  unresolvedService.dispose();
});

test('handoff decisions keep their identity and never fall back to input on Core failure', async () => {
  const request = { workspaceId: 'w', sessionId: 's', questionId: 'q', cardId: 'c', action: 'merge_now', operationId: 'op' };
  const bridge = {
    isAvailable: () => true, isProjectBotHostActive: () => true,
    projectBotSubmitInput: () => assert.fail('handoff entered chat'),
    projectBotActHandoffCard: async payload => {
      assert.deepEqual(payload, request);
      return { ok: false, handled: true, status: 'stopped', reason: 'target_workspace_dirty' };
    },
  };
  const service = createProjectAgentApplicationService({ enabled: () => true, directory: { list: () => [] }, classicCoreBridge: bridge });
  assert.equal((await service.actHandoffCard(request)).reason, 'target_workspace_dirty');
  bridge.isProjectBotHostActive = () => false;
  assert.equal((await service.actHandoffCard(request)).handled, false);
  service.dispose();
});
