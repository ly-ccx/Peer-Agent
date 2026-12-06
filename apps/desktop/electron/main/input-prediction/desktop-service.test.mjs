import { test } from 'node:test';
import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { mkdtempSync, rmSync } from 'node:fs';
import path from 'node:path';
import os from 'node:os';
import { createDesktopInputPrediction } from './desktop-service.mjs';
import { createUsageRequestLog } from '../usage-request-log.mjs';

function fixture(t, decorateDirectory = directory => directory) {
  const directory = mkdtempSync(path.join(os.tmpdir(), 'peer-prediction-host-'));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const sender = new EventEmitter(); sender.id = 1;
  const settings = { workspaces: [{ id: 'w', path: directory }],
    inputPrediction: { enabled: true, continuationEnabled: true },
    modelRouting: { roles: { input_predictor: { mode: 'fixed', modelProviderId: 'p' } } } };
  const meta = { id: 'c', workspacePath: directory, contentRevision: 1 };
  const history = { messages: [{ id: 'u', role: 'user', kind: 'user_input', content: '修改文章，先不发布。' },
    { id: 'private', role: 'assistant', kind: 'agent_turn', content: 'HIDDEN_TOOL_SECRET' },
    { id: 'a', role: 'assistant', kind: 'agent_reply', content: '已修改文章。' }] };
  const bodies = []; let onChange = () => {};
  const bot = { ok: true, path: directory, profile: { agentConversationId: 'c' }, item: { state: { needsYou: 0 } } };
  const service = createDesktopInputPrediction({ getSettings: () => settings,
    listModels: () => [{ id: 'p', model: 'fixture', provider: 'openai-compatible', baseUrl: 'http://127.0.0.1:1/v1',
      enabled: true, apiKeyConfigured: true, supportsTools: false, contextWindow: 8192 }],
    conversationStore: { listConversations: () => [meta], getPersistedConversationHistory: () => history,
      subscribeChanges(listener) { onChange = listener; return () => {}; } },
    getProjectAgent: () => ({ projectAccess: { directory: decorateDirectory({ get: () => bot }) } }),
    llmConfigStore: { getDecryptedApiKey: () => 'fixture-key' },
    trustedWindows: { getRole: value => value === sender ? 'main' : null },
    usageLog: createUsageRequestLog({ logFile: path.join(directory, 'usage.jsonl') }),
    fetchImpl: async (_url, init) => {
      bodies.push(JSON.parse(init.body));
      return new Response(`data: ${JSON.stringify({ choices: [{ delta: { content: '{"kind":"next_turn","text":"检查一下过渡。"}' } }], usage: { prompt_tokens: 10, completion_tokens: 10 } })}\n\ndata: [DONE]\n\n`);
    },
  });
  t.after(service.dispose);
  const request = { requestId: 'r', composerInstanceId: 'i', workspaceId: 'w', conversationId: 'c',
    surface: 'desktop_classic', mode: 'next_turn', draftVersion: 1, draftText: '', selectionStart: 0, selectionEnd: 0 };
  return { service, sender, settings, meta, history, bodies, bot, request, publish: event => onChange(event) };
}

test('production host builds a bounded public-only Context and never admits private turns or credentials', async t => {
  const f = fixture(t);
  // Default-on settings still require the explicitly selected prediction role in the fixture.
  delete f.settings.inputPrediction;
  const result = await f.service.request(f.request, f.sender);
  assert.equal(result.kind, 'candidate'); assert.equal(f.bodies.length, 1);
  const body = JSON.stringify(f.bodies[0]);
  assert.match(body, /修改文章/); assert.doesNotMatch(body, /HIDDEN_TOOL_SECRET|fixture-key/);
  assert.ok(!f.bodies[0].tools?.length);
  assert.equal(f.service.status(f.sender).requests, 1);
});

test('untrusted windows, cross-workspace conversations and read-only task surfaces cannot request a prediction', async t => {
  const f = fixture(t);
  await assert.rejects(f.service.request(f.request, { id: 2 }), /UNTRUSTED/);
  assert.notEqual((await f.service.request({ ...f.request, workspaceId: 'other' }, f.sender)).kind, 'candidate');
  f.meta.role = 'work_session';
  assert.notEqual((await f.service.request(f.request, f.sender)).kind, 'candidate');
  assert.equal(f.bodies.length, 0);
});

test('explicit role selection is required; current Bot decisions suspend the real prediction service', async t => {
  const f = fixture(t);
  delete f.settings.inputPrediction;
  delete f.settings.modelRouting.roles.input_predictor;
  assert.equal((await f.service.request(f.request, f.sender)).reason, 'model_unconfigured');
  assert.equal(f.service.status(f.sender).reason, 'model_unconfigured');
  assert.equal(f.bodies.length, 0);
  f.settings.modelRouting.roles.input_predictor = { mode: 'fixed', modelProviderId: 'p' };
  f.bot.item.state.needsYou = 1;
  assert.equal((await f.service.request({ ...f.request, surface: 'desktop_bot' }, f.sender)).reason, 'decision_or_reply');
  assert.equal(f.bodies.length, 0);
});

test('an unconfigured predictor does not request the Bot attention projection', async t => {
  let projected = 0;
  const f = fixture(t, ({ get }) => ({
    readIdentity: () => {
      const { ok, path, profile } = get();
      return { ok, path, profile };
    },
    getAsync: async () => {
      projected++;
      return get();
    },
  }));
  const route = f.settings.modelRouting.roles.input_predictor;
  delete f.settings.modelRouting.roles.input_predictor;
  const request = { ...f.request, surface: 'desktop_bot' };
  assert.equal((await f.service.request(request, f.sender)).reason, 'model_unconfigured');
  assert.equal(projected, 0);
  f.settings.modelRouting.roles.input_predictor = route;
  assert.equal((await f.service.request(request, f.sender)).kind, 'candidate');
  assert.ok(projected > 0);
});

test('policy and source revisions invalidate accepted references, even without a new message id', async t => {
  const f = fixture(t), result = await f.service.request(f.request, f.sender);
  f.settings.inputPrediction.enabled = false;
  const reference = { ...f.request, candidateId: result.candidate.candidateId };
  assert.equal((await f.service.validate(reference, f.sender)).kind, 'stale');
  assert.equal(f.service.status(f.sender).reason, 'disabled');
});


test('the real ConversationChangeEvent changeType retires a candidate before acceptance', async t => {
  const f = fixture(t), result = await f.service.request(f.request, f.sender);
  assert.equal(result.kind, 'candidate');
  f.publish({ conversationId: 'c', changeType: 'messages-updated', revision: 'new-revision' });
  assert.equal((await f.service.validate({ ...f.request, candidateId: result.candidate.candidateId }, f.sender)).kind, 'stale');
});

test('reasoning-capable models disable thinking (reasoning_effort=none) and handle long Chinese threads + fenced JSON', async t => {
  const directory = mkdtempSync(path.join(os.tmpdir(), 'peer-prediction-reasoning-'));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const sender = new EventEmitter(); sender.id = 9;
  const settings = { workspaces: [{ id: 'w', path: directory }],
    inputPrediction: { enabled: true, continuationEnabled: true },
    modelRouting: { roles: { input_predictor: { mode: 'fixed', modelProviderId: 'deepseek-flash' } } } };
  const meta = { id: 'c', role: 'project_agent', workspacePath: directory, contentRevision: 1 };
  const history = { messages: [
    { id: 'u1', role: 'user', kind: 'user_input', content: '查一下为什么输入建议没有生效。' },
    { id: 'a1', role: 'assistant', kind: 'agent_reply', content: '详细排查记录：' + '中文分析内容。'.repeat(800) + '要不要一起把这 4 个问题修完？' },
  ] };
  const bodies = [];
  const bot = { ok: true, path: directory, profile: { agentConversationId: 'c' }, item: { state: { needsYou: 0 } } };
  const service = createDesktopInputPrediction({ getSettings: () => settings,
    listModels: () => [{ id: 'deepseek-flash', model: 'deepseek-v4.1-flash', provider: 'openai', baseUrl: 'http://127.0.0.1:1/v1',
      enabled: true, apiKeyConfigured: true, supportsReasoning: true,
      reasoningEffortValues: ['none', 'minimal', 'low', 'medium', 'high'], contextWindow: 1000000 }],
    conversationStore: { listConversations: () => [meta], getPersistedConversationHistory: () => history, subscribeChanges: () => () => {} },
    getProjectAgent: () => ({ projectAccess: { directory: { get: () => bot } } }),
    llmConfigStore: { getDecryptedApiKey: () => 'fixture-key' },
    trustedWindows: { getRole: value => value === sender ? 'main' : null },
    usageLog: createUsageRequestLog({ logFile: path.join(directory, 'usage.jsonl') }),
    fetchImpl: async (_url, init) => {
      bodies.push(JSON.parse(init.body));
      const fenced = '```json\n{"kind":"next_turn","text":"一起修完并提 PR。"}\n```';
      return new Response(`data: ${JSON.stringify({ choices: [{ delta: { content: fenced } }], usage: { prompt_tokens: 180, completion_tokens: 18 } })}\n\ndata: [DONE]\n\n`);
    },
  });
  t.after(service.dispose);
  const result = await service.request({ requestId: 'r-long', composerInstanceId: 'i', workspaceId: 'w', conversationId: 'c',
    surface: 'desktop_bot', mode: 'next_turn', draftVersion: 1, draftText: '', selectionStart: 0, selectionEnd: 0 }, sender);
  assert.equal(result.kind, 'candidate');
  assert.equal(result.candidate.insertionText, '一起修完并提 PR。');
  assert.equal(bodies.length, 1);
  assert.equal(bodies[0].reasoning_effort, 'none', 'reasoning models supporting none must explicitly disable thinking');
});
