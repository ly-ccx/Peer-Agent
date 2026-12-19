import assert from 'node:assert/strict';
import test from 'node:test';

import { createProjectAgentApplicationService } from '../project-agent/project-agent-application-service.mjs';
import { createProjectAgentIpcRegistrations } from './register-project-agent-ipc.mjs';

const CHANNELS = [
  'project-agent:list-attention',
  'project-agent:list',
  'project-agent:get',
  'project-agent:read-access-policy',
  'project-agent:update-access-policy',
  'project-agent:read-avatar',
  'project-agent:read-inline-canvas',
  'project-agent:create',
  'project-agent:update-profile',
  'project-agent:rebind-folder',
  'project-agent:delete',
  'project-agent:act-handoff-card',
  'project-agent:submit-input',
  'project-agent:read-input-draft',
  'project-agent:write-input-draft',
  'project-agent:matter',
  'project-agent:read-projection-v1',
  'project-agent:retry-attempt',
  'project-agent:reopen-finalization',
  'project-agent:answer-decision-gate',
  'project-agent:reconcile-effect-unknown',
  'project-agent:resolve-legacy-deep-link',
  'project-agent:read-archived-matter',
  'project-agent:read-conversation',
  'project-agent:read-quiet-item-detail',
  'project-agent:read-input-image',
  'project-agent:stop-response',
  'project-agent:read-evidence',
  'project-agent:list-sessions',
  'project-agent:get-session',
  'project-agent:read-coordination-log',
  'project-agent:submit-coordination-decision',
  'project-agent:cancel-session',
  'project-agent:list-obligation-grants',
  'project-agent:decide-obligation',
  'project-agent:request-claim-closure',
  'project-agent:read-unknown-outcome-policy',
  'project-agent:set-unknown-outcome-policy',
  'project-agent:resume-session',
  'project-agent:verify-session',
  'project-agent:list-approvals',
  'project-agent:decide-approval',
  'project-agent:mark-read',
  'project-agent:search',
  'project-agent:list-history',
  'project-agent:continue-history',
  'project-agent:start-familiarize',
  'project-agent:confirm-result',
  'project-agent:accept-readme',
  'project-agent:retry',
  'project-agent:takeover-host',
  'project-agent:recovery',
  'project-agent:diagnostics',
];

function harness() {
  const calls = [];
  const port = (name) => (...args) => {
    calls.push([name, ...args]);
    return { ok: true, name };
  };
  const [registration] = createProjectAgentIpcRegistrations({
    projectAgent: {
      list: port('list'),
      listAttention: port('list-attention'),
      get: port('get'),
      readAccessPolicy: port('read-access-policy'),
      updateAccessPolicy: port('update-access-policy'),
      readAvatar: port('read-avatar'),
      create: port('create'),
      updateProfile: port('update-profile'),
      rebindFolder: port('rebind-folder'),
      deleteBot: port('delete'),
      actHandoffCard: port('act-handoff-card'),
      submitInput: port('submit-input'),
      readInputDraft: port('read-input-draft'),
      writeInputDraft: port('write-input-draft'),
      readProjectionV1: port('read-projection-v1'),
      retryAttempt: port('retry-attempt'),
      reopenFinalization: port('reopen-finalization'),
      answerDecisionGate: port('answer-decision-gate'),
      reconcileEffectUnknown: port('reconcile-effect-unknown'),
      resolveLegacyDeepLink: port('resolve-legacy-deep-link'),
      readArchivedMatter: port('read-archived-matter'),
      readConversation: port('read-conversation'),
      readQuietItemDetail: port('read-quiet-item-detail'),
      matter: port('matter'),
      readInputImage: port('read-input-image'),
      readEvidence: port('read-evidence'),
      listSessions: port('list-sessions'),
      getSession: port('get-session'),
      readCoordinationLog: port('read-coordination-log'),
      submitCoordinationDecision: port('submit-coordination-decision'),
      cancelSession: port('cancel-session'),
      listObligationGrants: port('list-obligation-grants'),
      decideObligation: port('decide-obligation'),
      requestClaimClosure: port('request-claim-closure'),
      readUnknownOutcomePolicy: port('read-unknown-outcome-policy'),
      setUnknownOutcomePolicy: port('set-unknown-outcome-policy'),
      resumeSession: port('resume-session'),
      verifySession: port('verify-session'),
      listApprovals: port('list-approvals'),
      decideApproval: port('decide-approval'),
      markRead: port('mark-read'),
      search: port('search'),
      listHistory: port('list-history'),
      continueHistory: port('continue-history'),
      startFamiliarize: port('start-familiarize'),
      confirmResult: port('confirm-result'),
      acceptReadme: port('accept-readme'),
      takeoverHost: port('takeover-host'),
      controlRecovery: port('recovery'),
      retry: port('retry'),
      stopResponse: port('stop-response'),
      diagnostics: port('diagnostics'),
    },
  });
  const handlers = new Map();
  registration.register({
    handle(channel, handler) {
      handlers.set(channel, handler);
    },
  });
  return { registration, handlers, calls };
}

test('project-agent-ipc 注册全部项目代理通道', () => {
  const { registration, handlers } = harness();
  assert.equal(registration.owner, 'project-agent-ipc');
  assert.deepEqual([...handlers.keys()], CHANNELS);
});

test('每个通道把载荷交给应用服务，创建和改档案带上发送方', async () => {
  const { handlers, calls } = harness();
  const sender = { id: 7 };
  const canvasChannel = 'project-agent:read-inline-canvas';
  assert.deepEqual(await handlers.get(canvasChannel)({ sender, senderFrame: {} }, { workspaceId: 'w', file: 'a.html' }), { ok: false, code: 'SCOPE_DENIED' });
  assert.deepEqual(await handlers.get(canvasChannel)({ sender }, { channel: canvasChannel }), { ok: false, code: 'INVALID_INPUT' });
  for (const channel of CHANNELS) {
    if (channel === canvasChannel) continue;
    const payload = { channel };
    await handlers.get(channel)({ sender }, payload);
  }
  assert.equal(calls.length, CHANNELS.length - 1);
  assert.deepEqual(calls.find(row => row[0] === 'create'), ['create', { channel: 'project-agent:create' }, sender]);
  assert.deepEqual(calls.find(row => row[0] === 'update-profile'), ['update-profile', { channel: 'project-agent:update-profile' }, sender]);
  assert.deepEqual(calls.find(row => row[0] === 'rebind-folder'), ['rebind-folder', { channel: 'project-agent:rebind-folder' }, sender]);
  assert.ok(calls.some(row => row[0] === 'list' && row[1].channel === 'project-agent:list'));
  assert.equal(calls.some((call) => call[0] === 'act-handoff-card'), true);
  assert.equal(calls.some((call) => call[0] === 'submit-input'), true);
  assert.equal(calls.some((call) => call[0] === 'decide-approval'), true);
  assert.deepEqual(calls.at(-1), ['diagnostics', { channel: 'project-agent:diagnostics' }, sender]);
});

test('matter IPC forwards collaboration methods without rewriting them', async () => {
  const { handlers, calls } = harness();
  const methods = [
    'project.matter.read_artifact',
    'project.matter.events',
    'project.matter.request_revision',
  ];
  for (const method of methods) {
    await handlers.get('project-agent:matter')({ sender: { id: 1 } }, {
      method,
      workspaceId: 'w',
      matterId: 'm',
    });
  }
  assert.deepEqual(calls.map((row) => row[1].method), methods);
});

test('Git status and botGit IPC channels forward payloads cleanly to Rust Core bridge ports', async () => {
  const calls = [];
  const readGitStatus = async (payload) => { calls.push(['read-git-status', payload]); return { kind: 'not-git' }; };
  const botGit = {
    overview: async (payload) => { calls.push(['overview', payload]); return { ok: true, isGitRepo: false }; },
    branches: async (payload) => { calls.push(['branches', payload]); return { ok: true, branches: [] }; },
    switchBranch: async (payload) => { calls.push(['switch-branch', payload]); return { ok: true }; },
    createBranch: async (payload) => { calls.push(['create-branch', payload]); return { ok: true }; },
    setDefaultBase: async (payload) => { calls.push(['set-default-base', payload]); return { ok: true }; },
    invalidateWorkspace: (id) => { calls.push(['invalidate', id]); },
  };
  const projectAgent = createProjectAgentApplicationService({ enabled: () => true });
  const handlers = new Map();
  const [registration] = createProjectAgentIpcRegistrations({ projectAgent, readGitStatus, botGit });
  registration.register({ handle: (channel, handler) => handlers.set(channel, handler) });

  assert.deepEqual(await handlers.get('project-agent:read-git-status')({}, { workspaceId: 'known' }), { kind: 'not-git' });
  assert.deepEqual(await handlers.get('project-agent:git-overview')({}, { workspaceId: 'known' }), { ok: true, isGitRepo: false });
  assert.deepEqual(await handlers.get('project-agent:git-branches')({}, { workspaceId: 'known' }), { ok: true, branches: [] });
  assert.deepEqual(await handlers.get('project-agent:git-switch-branch')({}, { workspaceId: 'known', branch: 'main' }), { ok: true });
  assert.deepEqual(await handlers.get('project-agent:git-create-branch')({}, { workspaceId: 'known', name: 'feat/test' }), { ok: true });
  assert.deepEqual(await handlers.get('project-agent:git-set-default-base')({}, { workspaceId: 'known', baseBranch: 'main' }), { ok: true });
  assert.deepEqual(calls.map(([op]) => op), [
    'read-git-status', 'overview', 'branches', 'switch-branch', 'create-branch', 'set-default-base',
  ]);
});

test('证据正文只经 read-evidence 通道从 main 读出', async () => {
  const calls = [];
  const service = createProjectAgentApplicationService({
    enabled: () => true,
    classicCoreBridge: {
      isAvailable: () => true,
      projectBotReadEvidence(payload) {
        calls.push(payload);
        if (payload.evidenceRef === '../secret') return { ok: false, code: 'INVALID_REF' };
        return {
          ok: true,
          kind: 'command',
          evidenceRef: payload.evidenceRef,
          summary: payload.evidenceRef === 'ev-1' ? 'x'.repeat(2000) : 'npm test',
          truncated: payload.evidenceRef === 'ev-1',
        };
      },
    },
    broadcast() {},
  });
  const [registration] = createProjectAgentIpcRegistrations({ projectAgent: service });
  const handlers = new Map();
  registration.register({
    handle(channel, handler) {
      handlers.set(channel, handler);
    },
  });
  const opened = await handlers.get('project-agent:read-evidence')({}, { evidenceRef: 'ev-1' });
  assert.equal(opened.ok, true);
  assert.equal(opened.kind, 'command');
  assert.equal(opened.evidenceRef, 'ev-1');
  assert.equal(opened.truncated, true);
  assert.equal(Array.from(opened.summary).length, 2000);
  const escaped = await handlers.get('project-agent:read-evidence')({}, { evidenceRef: '../secret' });
  assert.equal(escaped.ok, false);
  assert.equal(escaped.code, 'INVALID_REF');
  const toolResult = await handlers.get('project-agent:read-evidence')({}, { evidenceRef: 'tool-result://host-verifier' });
  assert.equal(toolResult.ok, true);
  assert.equal(toolResult.summary, 'npm test');
  const stdout = await handlers.get('project-agent:read-evidence')({}, { evidenceRef: 'local-shell-artifact://task/stdout' });
  assert.equal(stdout.ok, true);
  assert.equal(stdout.evidenceRef, 'local-shell-artifact://task/stdout');
  assert.equal(calls.length, 4);
});

test('coordination IPC validates scope, pagination and action unions before forwarding to Core', async () => {
  const calls = [];
  const changed = [];
  const scheduled = [];
  let answer = { ok: false, code: 'coordination_sensitive_payload' };
  const service = createProjectAgentApplicationService({
    enabled: () => true,
    classicCoreBridge: {
      isAvailable: () => true,
      projectSessionCoordinationLog: query => {
        calls.push(query);
        return query.beforeCursor ? { ok: false, code: 'coordination_cursor_invalid' }
          : { items: [], highWatermark: '18446744073709551615' };
      },
      projectSessionSubmitCoordinationDecision: input => {
        calls.push(input);
        return answer;
      },
    },
    schedule: (callback) => scheduled.push(callback),
    broadcast: (channel, event) => changed.push([channel, event]),
  });
  const handles = new Map();
  const [reg] = createProjectAgentIpcRegistrations({ projectAgent: service });
  reg.register({ handle: (channel, handler) => handles.set(channel, handler) });
  const log = (payload) => handles.get('project-agent:read-coordination-log')({}, payload);
  const submit = (payload) => handles.get('project-agent:submit-coordination-decision')({}, payload);

  const workspaceId = 'workspace';
  const query = { workspaceId, sessionId: 'sid', followUpEpoch: 0 };
  const base = { workspaceId, requestId: 'request', inputId: 'new-input', expectedRevision: 2 };
  for (const invalid of [null, [], { workspaceId }, { ...query, matterId: 'matter' },
    { workspaceId, matterId: 'matter', followUpEpoch: 0 }, { ...query, limit: 0 }, { ...query, limit: 51 },
    { ...query, followUpEpoch: -1 }, { ...query, workspaceId: '../escape' }, { ...query, cursor: 'bad' }]) {
    assert.deepEqual(await log(invalid), { ok: false, code: 'coordination_query_invalid' });
  }
  for (const invalid of [null, { ...base, actionKind: 'free_text', freeText: 'text' },
    { ...base, actionKind: 'cancel', chosenOptionId: 'one' },
    { ...base, actionKind: 'answer', chosenOptionId: 'one', freeText: 'text' },
    { ...base, actionKind: 'answer' }, { ...base, actionKind: 'cancel', actorRef: 'forged-actor' },
    { ...base, actionKind: 'cancel', expectedRevision: Number.MAX_SAFE_INTEGER + 1 }]) {
    assert.deepEqual(await submit(invalid), { ok: false, code: 'coordination_decision_invalid' });
  }
  assert.deepEqual(calls, []);
  assert.deepEqual(await log(query), { items: [], highWatermark: '18446744073709551615' });
  assert.deepEqual(await log({ workspaceId, matterId: 'matter', beforeCursor: 'expired', limit: 20 }),
    { ok: false, code: 'coordination_cursor_invalid' });

  const freeText = { ...base, actionKind: 'answer', freeText: 'Synthetic sensitive reply' };
  assert.deepEqual(await submit(freeText), answer);
  assert.deepEqual(calls.at(-1), { ...freeText, actorRef: 'user:desktop' });
  assert.deepEqual(scheduled, []);
  answer = { ok: false, code: 'coordination_request_stale' };
  assert.deepEqual(await submit({ ...base, actionKind: 'answer', chosenOptionId: 'one' }), answer);
  answer = { ok: true, receipt: { requestId: base.requestId, inputId: base.inputId, actionKind: 'cancel' } };
  assert.deepEqual(await submit({ ...base, actionKind: 'cancel' }), answer);
  assert.deepEqual(calls.at(-1), { ...base, actionKind: 'cancel', actorRef: 'user:desktop' });
  scheduled.shift()();
  assert.deepEqual(changed, [['project-agent:changed', { workspaceIds: [workspaceId] }]]);
});

test('all delivery choices keep operation identity and cleanup intent on the dedicated port', async () => {
  const { handlers, calls } = harness();
  for (const [i, action] of ['merge_to_base_branch', 'publish_branch_for_pr', 'mark_already_landed', 'mark_already_landed'].entries()) {
    const request = { workspaceId: 'w', sessionId: 's', cardId: 'card', questionId: 'q', operationId: String(i), action,
      ...(action === 'mark_already_landed' ? { cleanupWorktree: i === 2 } : {}) };
    await handlers.get('project-agent:act-handoff-card')({}, request);
    assert.deepEqual(calls[i], ['act-handoff-card', request]);
  }
  assert.equal(calls.length, 4);
});

test('projection ports enforce scope, page bounds and safe structured RPC failures', async () => {
  const calls = [];
  const fail = data => { throw Object.assign(new Error('private details'), {data}); };
  const service = createProjectAgentApplicationService({
    enabled: () => true,
    classicCoreBridge: {
      isAvailable: () => true,
      projectBotList: async () => fail({code:'offline_cutover_required',userVersion:9,stderr:'private'}),
      projectBotGet: async () => ({ok:true,item:{workspaceId:'w',botId:'b',logicalConversationId:'L'}}),
      projectBotReadProjectionV1: async q => { calls.push(q); return {logicalConversationId:'L'}; },
      projectBotReadArchivedMatter: async q => { calls.push(q); return {messages:[],nextCursor:null}; },
      projectBotRetryAttempt: async () => fail({code:'VERSION_CONFLICT',path:'private'}),
    },
  });
  const handlers = new Map();
  createProjectAgentIpcRegistrations({projectAgent:service})[0].register({handle:(k,fn)=>handlers.set(k,fn)});
  const call = (key,q) => handlers.get('project-agent:'+key)({},q);
  const scope = {workspaceId:'w',botId:'b',logicalConversationId:'L'};
  assert.deepEqual(await call('list',{}),{ok:false,code:'offline_cutover_required',userVersion:9});
  assert.equal((await call('get',{workspaceId:'w'})).item.logicalConversationId,'L');
  for (const q of [{...scope,limit:513,locale:'en'},{...scope,locale:'zh',limit:1,workspaceId:'../x'},
    {...scope,limit:1,locale:'zh',path:'unexpected'}]) assert.equal((await call('read-projection-v1',q)).code,'INVALID_INPUT');
  for (const limit of [0,201,1.5]) assert.equal((await call('read-archived-matter',{...scope,matterId:'m',limit})).code,'INVALID_INPUT');
  assert.equal(calls.length,0);
  await call('read-projection-v1',{...scope,limit:512,locale:'zh'});
  await call('read-archived-matter',{...scope,matterId:'m',limit:200,cursor:'50'});
  assert.equal(calls.length,2);
  assert.deepEqual(await call('retry-attempt',{...scope,actionId:'a',expectedVersion:1,operationId:'o'}),{ok:false,code:'VERSION_CONFLICT'});
});

test('signed binding rejection reaches the Bot list and projection without fallback or private data', async () => {
  const block = { ok: false, code: 'BINDING_INVALID' };
  const service = createProjectAgentApplicationService({
    enabled: () => true,
    classicCoreBridge: { getStartupBlock: () => block, isAvailable: () => false },
  });
  const handlers = new Map();
  createProjectAgentIpcRegistrations({projectAgent:service})[0].register({handle:(k,fn)=>handlers.set(k,fn)});
  for (const method of ['list', 'get', 'read-projection-v1']) {
    assert.deepEqual(await handlers.get('project-agent:' + method)({}, {}), block);
  }
});
