import test from 'node:test';
import assert from 'node:assert/strict';

import { encodeAnthropicMessagesRequest, encodeOpenAIChatRequest } from './provider-encoders/request-encoder.mjs';
import { encodeOpenAIResponsesRequest } from './provider-encoders/responses-encoder.mjs';
import { DELEGATION_TOOL_SPECS } from './project-agent/tool-specs.mjs';

test('DeepSeek thinking admits text-only historical replies as labelled context, without inventing reasoning', () => {
  const messages = [{ role: 'user', content: '先熟悉项目' }, { role: 'assistant', content: '已给出项目概述' }, { role: 'user', content: '继续' }];
  const input = { model: 'deepseek-flash', messages, tools: [{ name: 'read_file' }], supportsReasoning: true,
    reasoningParamStyle: 'anthropic-enabled-output-effort', effort: 'high', promptCaching: false };
  const body = encodeAnthropicMessagesRequest(input);
  assert.equal(body.messages[1].role, 'user');
  assert.match(body.messages[1].content, /Historical assistant reply/);
  assert.match(body.messages[1].content, /已给出项目概述/);
  assert.equal(body.messages.some(message => message.role === 'assistant'), false);
  assert.equal(messages[1].role, 'assistant', 'canonical history must stay unchanged');
  for (const overrides of [{ effort: 'off' }, { supportsReasoning: false }, { tools: [] }, { reasoningParamStyle: 'anthropic-enabled-budget' }]) {
    assert.equal(encodeAnthropicMessagesRequest({ ...input, ...overrides }).messages[1].role, 'assistant');
  }
});

test('DeepSeek history admission preserves authentic thinking and structured tool pairs', () => {
  const thinking = { type: 'thinking', thinking: 'original reasoning', signature: 'original-signature' };
  const messages = [{ role: 'user', content: 'read' },
    { role: 'assistant', content: [thinking, { type: 'tool_use', id: 'read-1', name: 'read_file', input: { path: 'README.md' } }] },
    { role: 'user', content: [{ type: 'tool_result', tool_use_id: 'read-1', content: 'result' }] },
    { role: 'assistant', content: [{ type: 'text', text: 'old visible reply' }] },
    { role: 'assistant', content: [{ type: 'tool_use', id: 'unsigned-legacy', name: 'read_file', input: {} }] }];
  const body = encodeAnthropicMessagesRequest({ model: 'deepseek-flash', messages, tools: [{ name: 'read_file' }], supportsReasoning: true,
    reasoningParamStyle: 'anthropic-enabled-output-effort', effort: 'high', promptCaching: false });
  assert.deepEqual(body.messages[1], messages[1]);
  assert.deepEqual(body.messages[2], messages[2]);
  assert.equal(body.messages[3].role, 'user');
  assert.deepEqual(body.messages[4], messages[4], 'never reclassify a real tool call or fabricate missing reasoning');
});

test('portable Responses encoding preserves optional Manifest fields and explicit strict policy', () => {
  const spawn = DELEGATION_TOOL_SPECS.find(tool => tool.name === 'spawn_session');
  const schema = structuredClone(spawn.inputSchema);
  const original = structuredClone(schema);
  const tools = [
    { function: { name: spawn.name, parameters: schema } },
    { name: 'flat', parameters: schema },
    { name: 'strict', parameters: schema, strict: true },
    { function: { name: 'non_strict', parameters: schema, strict: false } },
  ];
  const encoded = encodeOpenAIResponsesRequest({ model: 'test', messages: [], tools });
  assert.deepEqual(encoded.tools.map(tool => tool.strict), [false, false, true, false]);
  for (const tool of encoded.tools) assert.deepEqual(tool.parameters, original);
  assert.deepEqual(schema, original);
});

// 回归背景（线上 400 复现）: GLM Coding Plan(国区) 走 anthropic-messages wire，
// 渠道声明的输出上限 maxOutputTokens = 131072（models.dev limit.output）。
// effort = xhigh 时 thinking.budget_tokens = 32768，编码器把 max_tokens 算成
// 32768 + 131072 = 163840，越过上游校验区间 [1, 131072]：
//   HTTP 400 {"code":"1210","message":"[1210][max_tokens参数非法：限制数值范围[1,131072]]"}
// 不变式: max_tokens 必须 ≤ 渠道输出上限，且严格大于 budget_tokens。
const GLM_OUTPUT_CEILING = 131072;

function encodeAnthropic({ effort, supportsReasoning = true, maxOutputTokens, reasoningParamStyle = 'anthropic-enabled-budget' }) {
  return encodeAnthropicMessagesRequest({
    model: 'glm-5.3',
    system: 'system prompt',
    messages: [{ role: 'user', content: 'hello' }],
    tools: [{ name: 'bash' }],
    effort,
    supportsReasoning,
    reasoningParamStyle,
    maxOutputTokens,
  });
}

function assertWithinCeiling(body, ceiling) {
  assert.ok(
    body.max_tokens <= ceiling,
    `max_tokens ${body.max_tokens} 越过渠道输出上限 ${ceiling}`,
  );
  assert.ok(body.max_tokens > (body.thinking?.budget_tokens ?? 0), 'max_tokens 必须严格大于 budget_tokens');
}

test('keeps GLM max_tokens inside the channel output ceiling (400 code 1210 regression)', () => {
  const body = encodeAnthropic({ effort: 'xhigh', maxOutputTokens: GLM_OUTPUT_CEILING });

  // 复现前: 32768 + 131072 = 163840 → 上游 400。
  assert.notEqual(body.max_tokens, 32768 + GLM_OUTPUT_CEILING);
  assert.equal(body.max_tokens, GLM_OUTPUT_CEILING);
  // 思考预算没有被压缩: 天花板足够大, 回复预算吃到剩余空间。
  assert.equal(body.thinking.budget_tokens, 32768);
  assertWithinCeiling(body, GLM_OUTPUT_CEILING);
});

test('keeps every Anthropic effort tier inside the channel output ceiling', () => {
  for (const effort of ['off', 'low', 'default', 'high', 'xhigh']) {
    const body = encodeAnthropic({ effort, maxOutputTokens: GLM_OUTPUT_CEILING });
    assertWithinCeiling(body, GLM_OUTPUT_CEILING);
  }
});

test('shrinks the thinking budget when the ceiling is smaller than budget plus reply', () => {
  const body = encodeAnthropic({ effort: 'high', maxOutputTokens: 8192 });

  // 天花板 8192 < 32768 + 8192, 思考预算退让到半个窗口, 回复保留另一半。
  assert.equal(body.thinking.budget_tokens, 4096);
  assert.equal(body.max_tokens, 8192);
  assertWithinCeiling(body, 8192);
});

test('preserves the additive reply budget when the channel declares no output ceiling', () => {
  const body = encodeAnthropic({ effort: 'high' });

  assert.equal(body.thinking.budget_tokens, 32768);
  assert.equal(body.max_tokens, 32768 + 16384);
});

test('sends reply-only max_tokens when thinking is off', () => {
  const body = encodeAnthropic({ effort: 'off', maxOutputTokens: 8192 });

  assert.equal(body.thinking, undefined);
  assert.equal(body.max_tokens, 8192);
  assertWithinCeiling(body, 8192);
});

test('keeps adaptive-effort channels inside the ceiling without stacking a thinking budget', () => {
  const body = encodeAnthropic({
    effort: 'high',
    maxOutputTokens: 8192,
    reasoningParamStyle: 'anthropic-adaptive-effort',
  });

  assert.equal(body.thinking.budget_tokens, undefined);
  assert.equal(body.max_tokens, 8192);
  assertWithinCeiling(body, 8192);
});

test('stays inside a degenerate ceiling instead of overflowing it', () => {
  const body = encodeAnthropic({ effort: 'high', maxOutputTokens: 1 });

  assert.ok(body.max_tokens <= 1, `max_tokens ${body.max_tokens} 越过退化上限 1`);
});

test('strips message-level name from chat-completions history (opencode-go 400 回归)', () => {
  // 线上 400: messages[4]: "name" is not supported by this endpoint。
  // 恢复历史里的 tool 消息由 conversation-history-projector 附带 name，
  // chat-completions 编码边界必须剥离（工具身份由 tool_call_id 配对承载）。
  const body = encodeOpenAIChatRequest({
    model: 'glm-5.3-flash',
    messages: [
      { role: 'user', name: 'peer', content: 'hello' },
      {
        role: 'assistant',
        content: 'run',
        tool_calls: [{ id: 'call_1', type: 'function', function: { name: 'bash', arguments: '{}' } }],
      },
      { role: 'tool', tool_call_id: 'call_1', name: 'bash', content: 'ok' },
    ],
    tools: [{ type: 'function', function: { name: 'bash', parameters: { type: 'object', properties: {} } } }],
  });

  assert.equal(body.messages[0].name, undefined);
  assert.equal(body.messages[1].name, undefined);
  assert.equal(body.messages[2].name, undefined);
  assert.equal(body.messages[2].tool_call_id, 'call_1');
  assert.equal(body.messages[2].content, 'ok');
});

test('sends max_completion_tokens for new OpenAI chat models', () => {
  for (const model of ['gpt-6.2-sol', 'gpt-6.2-astra', 'o3-mini', 'openai/gpt-6.2-sol']) {
    const body = encodeOpenAIChatRequest({
      model,
      messages: [{ role: 'user', content: 'hi' }],
      maxOutputTokens: 128,
    });
    assert.equal(body.max_completion_tokens, 128, model);
    assert.equal(body.max_tokens, undefined, model);
  }
  const legacy = encodeOpenAIChatRequest({
    model: 'gpt-4o',
    messages: [{ role: 'user', content: 'hi' }],
    maxOutputTokens: 128,
  });
  assert.equal(legacy.max_tokens, 128);
  assert.equal(legacy.max_completion_tokens, undefined);
});
