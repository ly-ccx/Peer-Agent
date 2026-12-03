// Replay the same wire bytes as the native decoder and public CLI integration suites.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createOpenAICompatibleProvider } from '../../packages/runtime-node/src/openai-compatible-provider.ts';
import { createChatGptResponsesProvider } from '../../packages/runtime-node/src/chatgpt-responses-provider.ts';
import { sendAnthropicMessagesStream } from '../../packages/runtime-node/src/provider-adapters/anthropic-messages-adapter.mjs';
import { sendGeminiStream } from '../../packages/runtime-node/src/provider-adapters/gemini-adapter.mjs';
import { createRuntimeUsageAccounting } from '../../packages/runtime-core/src/runtime-usage-accounting.ts';

const golden = JSON.parse(
  readFileSync(
    new URL('../../packages/protocol/contracts/native-cli/model-streams.json', import.meta.url),
    'utf8',
  ),
);
const tool = {
  name: 'read_file',
  description: 'Read a file',
  parameters: { type: 'object', properties: { path: { type: 'string' } }, required: ['path'] },
};
const user = { role: 'user' as const, content: 'inspect' };
const messages = [{ role: 'system' as const, content: 'shared system' }, user];
const request = { model: 'model', messages, tools: [tool] };
for (const fixture of golden.cases) {
  let requestBody: unknown;
  const fetchImpl = async (_url: unknown, options: RequestInit) => {
    requestBody = JSON.parse(String(options.body));
    return new Response(fixture.stream, { headers: { 'content-type': 'text/event-stream' } });
  };
  const baseUrl = 'https://fixture.invalid',
    apiKey = 'synthetic-key';
  const shared = { baseUrl, apiKey, model: request.model, fetchImpl };
  let content, calls, usage;
  switch (fixture.wire) {
    case 'anthropic-messages': {
      const result = await sendAnthropicMessagesStream({
        ...shared,
        system: 'shared system',
        messages: [user],
        tools: [{ name: tool.name, description: tool.description, input_schema: tool.parameters }],
        effort: 'off',
        supportsReasoning: false,
        promptCaching: true,
      });
      assert.equal(result.ok, true);
      content = result.textContent;
      calls = result.toolUseBlocks.map((block) => ({
        name: block.name,
        arguments: JSON.parse(block.inputJson),
      }));
      usage = result.streamUsage;
      break;
    }
    case 'gemini': {
      const result = await sendGeminiStream({
        ...shared,
        messages,
        tools: [{ type: 'function', function: tool }],
      });
      assert.equal(result.ok, true);
      content = result.content;
      calls = result.toolCalls.map((call) => ({ name: call.name, arguments: JSON.parse(call.arguments) }));
      usage = result.streamUsage;
      break;
    }
    case 'openai-chat':
    case 'openai-responses': {
      const provider =
        fixture.wire === 'openai-chat'
          ? createOpenAICompatibleProvider({
              config: { providerId: 'fixture', apiKey, baseUrl },
              fetch: fetchImpl,
            })
          : createChatGptResponsesProvider({ baseUrl, tokens: { access: apiKey }, fetch: fetchImpl });
      const result = await provider.stream(request);
      content = result.content;
      calls = result.toolCalls.map((call) => ({ name: call.name, arguments: JSON.parse(call.arguments) }));
      usage = result.usage;
      break;
    }
    default:
      throw Error('Unknown wire: ' + fixture.wire);
  }
  const observed = createRuntimeUsageAccounting().observeProviderRequest(usage).lastRequest;
  const counts =
    observed && Object.fromEntries(Object.keys(fixture.expected.usage).map((key) => [key, observed[key]]));
  assert.deepEqual(requestBody, fixture.requestBody);
  assert.deepEqual({ content, calls, usage: counts }, fixture.expected);
}
