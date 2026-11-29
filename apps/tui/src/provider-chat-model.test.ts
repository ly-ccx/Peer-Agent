import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { describe, expect, test } from 'bun:test';
import {
  COMPACTION_SUMMARY_PROMPT,
  COMPACTION_SUMMARY_SYSTEM_PROMPT,
  createRestoredObservedContextAccountingSnapshot,
  type RuntimeToolDefinition,
} from '@peer-agent/runtime-core';
import type {
  ModelProvider,
  ModelProviderRequest,
  ModelProviderResult,
} from '@peer-agent/runtime-node';
import {
  estimateContextMessagesTokens as estimateTokensFromMessages,
  estimateContextTextTokens as estimateTextTokens,
} from '@peer-agent/runtime-core';
import type { RuntimeSdkProviderExecution } from '@peer-agent/runtime-sdk';

import { createAnthropicMessagesProvider } from './anthropic-messages-provider.ts';
import { createChatController } from './chat-controller.ts';
import {
  createProviderChatModel,
  createUnavailableChatModel,
} from './provider-chat-model.ts';
import type { TuiHost } from './tui-host.ts';
import { buildTuiSystemPrompt } from './tui-language.ts';
import { resolveTuiSummaryInputMaxChars, truncateSummaryInputPreferTail } from './provider-chat-model.ts';

const toolDefinitions: RuntimeToolDefinition[] = [{
  name: 'read_file',
  capabilityId: 'local.file.read',
  description: 'Read a workspace file',
  inputSchema: {
    type: 'object',
    properties: { path: { type: 'string' } },
    required: ['path'],
  },
}];

function execution(outputPreview: string): RuntimeSdkProviderExecution {
  return {
    result: {
      status: 'completed',
      outputPreview,
      output: { content: outputPreview },
      evidence: { source: 'test' },
    },
  };
}

function host(
  run: (capabilityId: string, arguments_: Record<string, unknown>) => RuntimeSdkProviderExecution =
    () => execution('file contents'),
): TuiHost {
  return {
    workspaceRoot: '/tmp/test',
    capabilities: ['local.file.read'],
    toolDefinitions,
    getAccessLevel: () => 'ask_before_local',
    setAccessLevel: () => 'ask_before_local',
    execute: async (capabilityId, arguments_) => run(capabilityId, arguments_),
    executeRead: async () => execution('file contents'),
    executeShell: async () => execution('shell'),
    subscribe: () => () => {},
    subscribeApproval(listener) {
      listener(null);
      return () => {};
    },
    dispose: async () => {},
  };
}

function completed(content: string): ModelProviderResult {
  return { content, toolCalls: [] };
}

describe('OpenAI-compatible TUI chat adapter', () => {
  test('reads model and reasoning selection at turn start', async () => {
    const requests: ModelProviderRequest[] = [];
    let modelId = 'model-a';
    let effort: 'default' | 'high' = 'default';
    let contextWindow = 128_000;
    const provider: ModelProvider = {
      async stream(request) {
        requests.push(request);
        return {
          ...completed('done'),
          usage: {
            inputTokens: Math.ceil(
              estimateTokensFromMessages(request.messages)
              + estimateTextTokens(JSON.stringify(request.tools ?? [])),
            ),
          },
        };
      },
    };
    const controller = createChatController({
      host: host(),
      model: createProviderChatModel({
        provider,
        model: modelId,
        getModel: () => modelId,
        getReasoningEffort: () => effort,
        getContextWindow: () => contextWindow,
      }),
    });

    await controller.send('first');
    modelId = 'model-b';
    effort = 'high';
    contextWindow = 500_000;
    await controller.send('second');

    expect(requests[0]?.model).toBe('model-a');
    expect(requests[0]?.reasoningEffort).toBeUndefined();
    expect(requests[1]?.model).toBe('model-b');
    expect(requests[1]?.reasoningEffort).toBe('high');
    expect(requests[0]?.fastMode).toBeUndefined();
    expect(requests[1]?.fastMode).toBeUndefined();
    const finalSnapshot = controller.getSnapshot();
    expect(finalSnapshot.contextAccounting?.modelKey).toBe('model-b');
    expect(finalSnapshot.contextAccounting?.contextWindow).toBe(500_000);
    const sentRequestTokens = Math.ceil(
      estimateTokensFromMessages(requests[1]!.messages)
      + estimateTextTokens(JSON.stringify(requests[1]!.tools ?? [])),
    );
    expect(finalSnapshot.contextAccounting?.authoritativeInputTokens).toBe(sentRequestTokens);
  });

  test('forwards Fast mode onto provider stream requests', async () => {
    const requests: ModelProviderRequest[] = [];
    let fastMode = false;
    const provider: ModelProvider = {
      async stream(request) {
        requests.push(request);
        return completed('done');
      },
    };
    const controller = createChatController({
      host: host(),
      model: createProviderChatModel({
        provider,
        model: 'model-a',
        getFastMode: () => fastMode,
      }),
    });

    await controller.send('first');
    fastMode = true;
    await controller.send('second');

    expect(requests[0]?.fastMode).toBeUndefined();
    expect(requests[1]?.fastMode).toBe(true);
  });

  test('compacts before the next send when provider usage observed 498K input', async () => {
    const requests: ModelProviderRequest[] = [];
    const provider: ModelProvider = {
      async stream(request) {
        requests.push(request);
        return {
          ...completed(`done-${requests.length}`),
          usage: { inputTokens: requests.length === 1 ? 498_138 : 2_000 },
        };
      },
    };
    const controller = createChatController({
      host: host(),
      model: createProviderChatModel({
        provider,
        model: 'grok-4.5',
        getContextWindow: () => 500_000,
      }),
    });

    await controller.send('first');
    await controller.send('second');

    const isCompactionRequest = (request: ModelProviderRequest) =>
      request.messages.some(
        (message) =>
          message.role === 'system'
          && typeof message.content === 'string'
          && message.content.includes(COMPACTION_SUMMARY_SYSTEM_PROMPT.slice(0, 40)),
      );
    const mainRequests = requests.filter((request) => !isCompactionRequest(request));
    expect(mainRequests.length).toBeGreaterThanOrEqual(2);
    expect(requests.some(isCompactionRequest)).toBe(true);
    expect(mainRequests[1]?.messages).toHaveLength(2);
    expect(String(mainRequests[1]?.messages[0]?.content)).toContain('[Context handoff');
    expect(mainRequests[1]?.messages[1]?.content).toBe('second');
  });

  test('routes each turn through the provider selected at turn start', async () => {
    const calls: string[] = [];
    let selectedProvider = 'provider-a';
    const provider = (id: string): ModelProvider => ({
      async stream() {
        calls.push(id);
        return completed(id);
      },
    });
    const providers = new Map([
      ['provider-a', provider('provider-a')],
      ['provider-b', provider('provider-b')],
    ]);
    const controller = createChatController({
      host: host(),
      model: createProviderChatModel({
        provider: providers.get('provider-a')!,
        model: 'model-test',
        getProvider: () => providers.get(selectedProvider)!,
      }),
    });

    await controller.send('first');
    selectedProvider = 'provider-b';
    await controller.send('second');

    expect(calls).toEqual(['provider-a', 'provider-b']);
  });

  test('does not fall back to the previous provider when selected provider resolution fails', async () => {
    let fallbackCalls = 0;
    const controller = createChatController({
      host: host(),
      model: createProviderChatModel({
        provider: { async stream() { fallbackCalls += 1; return completed('fallback'); } },
        model: 'model-test',
        getProvider: () => { throw new Error('Selected provider is no longer available.'); },
      }),
    });

    await controller.send('hello');

    expect(fallbackCalls).toBe(0);
    expect(controller.getSnapshot().error).toContain('Selected provider is no longer available');
  });

  test('exposes only the tool definitions projected for the active mode', async () => {
    const requests: ModelProviderRequest[] = [];
    const writeTool: RuntimeToolDefinition = {
      name: 'write_file',
      capabilityId: 'local.file.write',
      description: 'Write a workspace file',
    };
    const goalCreatePlanTool: RuntimeToolDefinition = {
      name: 'goal_create_plan',
      capabilityId: 'local.goal.create_plan',
      description: 'Create a persistent GoalPlan',
    };
    const provider: ModelProvider = {
      async stream(request) {
        requests.push(request);
        return completed('done');
      },
    };
    const model = createProviderChatModel({
      provider,
      model: 'model-test',
      toolDefinitionsForMode: (mode) => {
        if (mode === 'chat') return [...toolDefinitions, goalCreatePlanTool];
        if (mode === 'goal') return [...toolDefinitions, writeTool];
        return toolDefinitions;
      },
    });
    const controller = createChatController({ host: host(), model, initialMode: 'chat' });

    await controller.send('plan and execute');
    expect(requests[0]?.tools?.map((tool) => tool.name)).toEqual([
      'read_file',
      'goal_create_plan',
    ]);

    expect(controller.setMode('goal')).toBe(true);
    await controller.send('execute');
    expect(requests[1]?.tools?.map((tool) => tool.name)).toEqual(['read_file', 'write_file']);
  });

  test('rejects a model tool call that is absent from the active mode projection', async () => {
    const provider: ModelProvider = {
      async stream() {
        return {
          content: '',
          toolCalls: [{ id: 'write-1', name: 'write_file', arguments: '{}' }],
        };
      },
    };
    const controller = createChatController({
      host: host(),
      initialMode: 'explorer',
      model: createProviderChatModel({
        provider,
        model: 'model-test',
        toolDefinitionsForMode: () => toolDefinitions,
      }),
    });

    await controller.send('write anyway');

    expect(controller.getSnapshot().error).toContain('unavailable tool "write_file"');
  });

  test('streams text through the chat controller and exposes projected tools', async () => {
    const requests: ModelProviderRequest[] = [];
    const provider: ModelProvider = {
      async stream(request) {
        requests.push(request);
        request.onEvent?.({ type: 'text.delta', content: 'hello ' });
        request.onEvent?.({ type: 'text.delta', content: 'world' });
        return {
          ...completed('hello world'),
          usage: { inputTokens: 3, outputTokens: 2, totalTokens: 5 },
        };
      },
    };
    const controller = createChatController({
      host: host(),
      model: createProviderChatModel({ provider, model: 'model-test', toolDefinitions }),
    });

    await controller.send('hi');

    expect(controller.getSnapshot().messages.at(-1)?.content).toBe('hello world');
    expect(controller.getSnapshot().usage as unknown).toEqual({
      usageScope: 'runtime_turn',
      providerRequestCount: 1,
      inputTokens: 3,
      outputTokens: 2,
      cacheReadTokens: 0,
      cacheWriteTokens: 0,
      totalTokens: 5,
    });
    expect(requests[0]?.model).toBe('model-test');
    expect(requests[0]?.messages.at(-1)).toEqual({ role: 'user', content: 'hi' });
    expect(requests[0]?.tools).toEqual([{
      name: 'read_file',
      description: 'Read a workspace file',
      parameters: {
        type: 'object',
        properties: { path: { type: 'string' } },
        required: ['path'],
      },
    }]);
  });

  test('replays authentic Anthropic thinking through the live tool loop only', async () => {
    const calls: Record<string, unknown>[] = [];
    const provider = createAnthropicMessagesProvider({
      providerId: 'fixture-anthropic', getApiKey: async () => 'fixture-key',
      async sendStream(args) {
        calls.push(args);
        return calls.length === 1
          ? { ok: true, thinkingContent: 'provider-native', thinkingSignature: 'provider-signature',
            toolUseBlocks: [{ id: 'native-call', name: 'read_file', inputJson: '{"path":"note.txt"}' }] }
          : { ok: true, textContent: 'done' };
      },
    });
    const controller = createChatController({
      host: host(),
      model: createProviderChatModel({ provider, model: 'deepseek-flash', toolDefinitions }),
    });
    await controller.send('read note');
    expect(calls).toHaveLength(2);
    expect(calls[1]?.messages).toContainEqual({
      role: 'assistant',
      content: [{ type: 'thinking', thinking: 'provider-native', signature: 'provider-signature' }],
      tool_calls: [{ id: 'native-call', type: 'function', function: { name: 'read_file', arguments: '{"path":"note.txt"}' } }],
    });
  });

  test('materializes oversized tool results in the configured host data root', async () => {
    const toolArtifactBaseDir = mkdtempSync(path.join(os.tmpdir(), 'peer-tui-tool-output-'));
    try {
      const requests: ModelProviderRequest[] = [];
      const provider: ModelProvider = { async stream(request) {
        requests.push(request);
        return requests.length === 1
          ? { content: '', toolCalls: [{ id: 'isolated-call', name: 'read_file', arguments: '{"path":"note.txt"}' }] }
          : completed('done');
      } };
      const output = 'bounded fixture output '.repeat(800);
      const controller = createChatController({
        host: host(() => execution(output)),
        model: createProviderChatModel({ provider, model: 'model-test', toolDefinitions, toolArtifactBaseDir }),
      });
      await controller.send('read note');
      const reference = JSON.parse(String(requests[1]?.messages.find(message => message.role === 'tool')?.content));
      expect(reference.kind).toBe('local_tool_result_ref');
      expect(path.relative(toolArtifactBaseDir, reference.artifactRef)).not.toMatch(/^\.\./);
      expect(JSON.parse(readFileSync(reference.artifactRef, 'utf8')).output.content).toBe(output);
    } finally { rmSync(toolArtifactBaseDir, { recursive: true, force: true }); }
  });

  test('executes model tool calls through Runtime and resumes with assistant/tool history', async () => {
    const requests: ModelProviderRequest[] = [];
    const executions: Array<{ capabilityId: string; arguments_: Record<string, unknown> }> = [];
    const provider: ModelProvider = {
      async stream(request) {
        requests.push(request);
        if (requests.length === 1) {
          return {
            content: '',
            toolCalls: [{ id: 'call-1', name: 'read_file', arguments: '{"path":"note.txt"}' }],
            usage: {
              inputTokens: 30,
              outputTokens: 2,
              cacheReadTokens: 5,
            },
          };
        }
        request.onEvent?.({ type: 'text.delta', content: 'read complete' });
        return {
          ...completed('read complete'),
          usage: {
            inputTokens: 40,
            outputTokens: 3,
            cacheReadTokens: 5,
          },
        };
      },
    };
    const controller = createChatController({
      host: host((capabilityId, arguments_) => {
        executions.push({ capabilityId, arguments_ });
        return execution('note contents');
      }),
      model: createProviderChatModel({ provider, model: 'model-test', toolDefinitions }),
    });

    await controller.send('read note');

    expect(executions).toEqual([{
      capabilityId: 'local.file.read',
      arguments_: { path: 'note.txt' },
    }]);
    expect(requests).toHaveLength(2);
    expect(requests[1]?.messages).toEqual([
      { role: 'user', content: 'read note' },
      {
        role: 'assistant',
        content: null,
        toolCalls: [{ id: 'call-1', name: 'read_file', arguments: '{"path":"note.txt"}' }],
      },
      {
        role: 'tool',
        toolCallId: 'call-1',
        content: JSON.stringify({
          status: 'completed',
          output: { content: 'note contents' },
        }),
      },
    ]);
    expect(controller.getSnapshot().messages.at(-1)?.content).toBe('read complete');
    // Billing covers both provider requests, while context capacity remains
    // bound to the final provider request only.
    expect(controller.getSnapshot().usage as unknown).toEqual({
      usageScope: 'runtime_turn',
      providerRequestCount: 2,
      inputTokens: 70,
      outputTokens: 5,
      cacheReadTokens: 10,
      cacheWriteTokens: 0,
      totalTokens: 85,
    });
    expect(controller.getSnapshot().contextAccounting?.authoritativeInputTokens).toBe(45);
  });

  test('pins system and tools bytes across inner-loop provider requests', async () => {
    let promptBuilds = 0;
    let toolProjectionBuilds = 0;
    const requests: ModelProviderRequest[] = [];
    const provider: ModelProvider = {
      async stream(request) {
        requests.push(request);
        if (requests.length === 1) {
          return {
            content: '',
            toolCalls: [{ id: 'call-1', name: 'read_file', arguments: '{"path":"note.txt"}' }],
            usage: { inputTokens: 20, outputTokens: 2 },
          };
        }
        return completed('done');
      },
    };
    const controller = createChatController({
      host: host(),
      model: createProviderChatModel({
        provider,
        model: 'model-test',
        getSystemPrompt: () => {
          promptBuilds += 1;
          return `system-v${promptBuilds}`;
        },
        toolDefinitionsForMode: () => {
          toolProjectionBuilds += 1;
          return [{
            ...toolDefinitions[0]!,
            description: `Read a workspace file #${toolProjectionBuilds}`,
          }];
        },
      }),
    });

    await controller.send('read note');

    expect(requests).toHaveLength(2);
    expect(requests[0]?.messages[0]).toEqual(requests[1]?.messages[0]);
    expect(requests[0]?.tools).toEqual(requests[1]?.tools);
    expect(requests[0]?.messages[0]).toEqual({ role: 'system', content: 'system-v1' });
    expect(requests[0]?.tools?.[0]?.description).toBe('Read a workspace file #1');
  });

  test('skips exact token count when the last observation is far below the trigger', async () => {
    const countCalls: number[] = [];
    const requests: ModelProviderRequest[] = [];
    const provider: ModelProvider = {
      async countInputTokens() {
        countCalls.push(Date.now());
        return { inputTokens: 1_000, source: 'provider_tokenizer' };
      },
      async stream(request) {
        requests.push(request);
        if (requests.length === 1) {
          return {
            content: '',
            toolCalls: [{ id: 'call-1', name: 'read_file', arguments: '{"path":"note.txt"}' }],
            usage: { inputTokens: 1_000, outputTokens: 2 },
          };
        }
        return {
          ...completed('done'),
          usage: { inputTokens: 1_100, outputTokens: 3 },
        };
      },
    };
    const controller = createChatController({
      host: host(),
      model: createProviderChatModel({
        provider,
        model: 'model-test',
        toolDefinitions,
        getContextWindow: () => 100_000,
      }),
    });

    await controller.send('read note');

    expect(requests).toHaveLength(2);
    expect(countCalls).toHaveLength(1);
  });

  test('keeps prior request billing and counts a later failed provider request', async () => {
    let requests = 0;
    const provider: ModelProvider = {
      async stream() {
        requests += 1;
        if (requests === 1) {
          return {
            content: '',
            toolCalls: [{ id: 'call-1', name: 'read_file', arguments: '{"path":"note.txt"}' }],
            usage: { inputTokens: 30, outputTokens: 2 },
          };
        }
        throw new Error('provider failed after tool result');
      },
    };
    const controller = createChatController({
      host: host(),
      model: createProviderChatModel({ provider, model: 'model-test', toolDefinitions }),
    });

    await controller.send('read then fail');

    expect(controller.getSnapshot().error).toContain('provider failed after tool result');
    expect(controller.getSnapshot().usage as unknown).toEqual({
      usageScope: 'runtime_turn',
      providerRequestCount: 2,
      inputTokens: 30,
      outputTokens: 2,
      cacheReadTokens: 0,
      cacheWriteTokens: 0,
      totalTokens: 32,
    });
  });

  test('recovers invalid JSON tool arguments without crashing the turn', async () => {
    const requests: ModelProviderRequest[] = [];
    const executions: Array<{ capabilityId: string; arguments_: Record<string, unknown> }> = [];
    const provider: ModelProvider = {
      async stream(request) {
        requests.push(request);
        if (requests.length === 1) {
          return {
            content: '',
            toolCalls: [{
              id: 'call-bad-json',
              name: 'local_file_list',
              arguments: '{"path":"/tmp"',
            }],
          };
        }
        request.onEvent?.({ type: 'text.delta', content: 'recovered from bad args' });
        return completed('recovered from bad args');
      },
    };
    const controller = createChatController({
      host: host((capabilityId, arguments_) => {
        executions.push({ capabilityId, arguments_ });
        return execution('invalid args wrapped');
      }),
      model: createProviderChatModel({
        provider,
        model: 'model-test',
        toolDefinitions: [{
          capabilityId: 'local.file.list',
          name: 'local_file_list',
          description: 'List files',
          inputSchema: {
            type: 'object',
            properties: { path: { type: 'string' } },
          },
        }],
      }),
    });

    await controller.send('list files');

    expect(controller.getSnapshot().error).toBeUndefined();
    expect(controller.getSnapshot().status).toBe('idle');
    expect(executions).toEqual([{
      capabilityId: 'local.file.list',
      arguments_: { raw_arguments: '{"path":"/tmp"' },
    }]);
    expect(requests).toHaveLength(2);
    expect(controller.getSnapshot().messages.at(-1)?.content).toBe('recovered from bad args');
  });

  test('recovers non-object tool arguments without crashing the turn', async () => {
    const requests: ModelProviderRequest[] = [];
    const executions: Array<{ capabilityId: string; arguments_: Record<string, unknown> }> = [];
    const provider: ModelProvider = {
      async stream(request) {
        requests.push(request);
        if (requests.length === 1) {
          return {
            content: '',
            toolCalls: [{
              id: 'call-array-args',
              name: 'local_file_list',
              arguments: '["/tmp"]',
            }],
          };
        }
        request.onEvent?.({ type: 'text.delta', content: 'recovered from array args' });
        return completed('recovered from array args');
      },
    };
    const controller = createChatController({
      host: host((capabilityId, arguments_) => {
        executions.push({ capabilityId, arguments_ });
        return execution('non-object args wrapped');
      }),
      model: createProviderChatModel({
        provider,
        model: 'model-test',
        toolDefinitions: [{
          capabilityId: 'local.file.list',
          name: 'local_file_list',
          description: 'List files',
          inputSchema: {
            type: 'object',
            properties: { path: { type: 'string' } },
          },
        }],
      }),
    });

    await controller.send('list files as array');

    expect(controller.getSnapshot().error).toBeUndefined();
    expect(controller.getSnapshot().status).toBe('idle');
    expect(executions).toEqual([{
      capabilityId: 'local.file.list',
      arguments_: { raw_arguments: '["/tmp"]' },
    }]);
    expect(requests).toHaveLength(2);
    expect(controller.getSnapshot().messages.at(-1)?.content).toBe('recovered from array args');
  });

  test('preserves completed model history across user turns', async () => {
    const requests: ModelProviderRequest[] = [];
    const provider: ModelProvider = {
      async stream(request) {
        requests.push(request);
        const answer = `answer-${requests.length}`;
        request.onEvent?.({ type: 'text.delta', content: answer });
        return completed(answer);
      },
    };
    const controller = createChatController({
      host: host(),
      model: createProviderChatModel({
        provider,
        model: 'model-test',
        toolDefinitions: [],
        getSystemPrompt: () => 'canonical shared System Context',
      }),
    });

    await controller.send('first');
    await controller.send('second');

    expect(requests[1]?.messages).toEqual([
      { role: 'system', content: 'canonical shared System Context' },
      { role: 'user', content: 'first' },
      { role: 'assistant', content: 'answer-1' },
      { role: 'user', content: 'second' },
    ]);
    expect(requests[1]?.messages.filter((message) => message.role === 'system')).toHaveLength(1);
  });

  test('cancels the provider request through AbortSignal', async () => {
    let started!: () => void;
    const didStart = new Promise<void>((resolve) => { started = resolve; });
    const provider: ModelProvider = {
      async stream(request) {
        started();
        return await new Promise<ModelProviderResult>((_resolve, reject) => {
          request.signal?.addEventListener('abort', () => reject(new DOMException('Aborted', 'AbortError')));
        });
      },
    };
    const controller = createChatController({
      host: host(),
      model: createProviderChatModel({ provider, model: 'model-test', toolDefinitions: [] }),
    });

    const running = controller.send('wait');
    await didStart;
    controller.cancel();
    await running;

    expect(controller.getSnapshot().status).toBe('idle');
    expect(controller.getSnapshot().error).toBeUndefined();
  });

  test('keeps provider errors useful without leaking a credential into chat', async () => {
    const secret = 'super-secret-value';
    const provider: ModelProvider = {
      async stream() {
        throw new Error('Model request failed with HTTP 401.');
      },
    };
    const controller = createChatController({
      host: host(),
      model: createProviderChatModel({ provider, model: 'model-test', toolDefinitions: [] }),
    });

    await controller.send('hi');

    expect(controller.getSnapshot().error).toBe('Model request failed with HTTP 401.');
    expect(JSON.stringify(controller.getSnapshot())).not.toContain(secret);
  });

  test('shows an actionable message when no credential is configured', async () => {
    const controller = createChatController({
      host: host(),
      model: createUnavailableChatModel('Set PEER_MODEL_API_KEY to continue.'),
    });

    await controller.send('hi');

    expect(controller.getSnapshot().messages.at(-1)?.content).toContain('PEER_MODEL_API_KEY');
  });

  test('injects the shared Agent self-driven prompt for the legacy Goal wire mode', async () => {
    const requests: ModelProviderRequest[] = [];
    const provider: ModelProvider = {
      async stream(request) {
        requests.push(request);
        return completed('ok');
      },
    };
    const controller = createChatController({
      host: host(),
      initialMode: 'goal',
      model: createProviderChatModel({
        provider,
        model: 'model-test',
        toolDefinitions: [],
        getSystemPrompt: (context) => buildTuiSystemPrompt('en-US', {
          mode: context.mode,
          conversationId: context.conversationId,
        }),
      }),
    });

    await controller.send('build a feature');

    const system = requests[0]?.messages.find((message) => message.role === 'system');
    const content = typeof system?.content === 'string'
      ? system.content
      : JSON.stringify(system?.content ?? '');
    expect(content).toContain('Mode: agent');
    expect(content).toContain('Self-driven agent mode');
    expect(content).toContain('goal_create_plan');
    expect(content).toContain('side-effect');
  });

  test('uses the active provider and shared prompts for compaction without exposing tools', async () => {
    const requests: ModelProviderRequest[] = [];
    const progress: number[] = [];
    const provider: ModelProvider = {
      async stream(request) {
        requests.push(request);
        request.onEvent?.({ type: 'text.delta', content: 'semantic summary' });
        return completed('semantic summary');
      },
    };
    const model = createProviderChatModel({
      provider,
      model: 'model-test',
      toolDefinitions,
    });

    const summary = await model.summarizeCompaction?.({
      messages: [{ role: 'user', content: 'old turn' }],
      formattedHistory: '[user]: old turn',
      onProgress: (percent) => progress.push(percent),
    });

    expect(summary).toBe('semantic summary');
    expect(requests).toHaveLength(1);
    expect(requests[0]?.model).toBe('model-test');
    expect(requests[0]?.tools).toEqual([]);
    expect(requests[0]?.temperature).toBe(0.2);
    expect(requests[0]?.messages).toEqual([
      { role: 'system', content: COMPACTION_SUMMARY_SYSTEM_PROMPT },
      { role: 'user', content: '[user]: old turn' },
      { role: 'user', content: COMPACTION_SUMMARY_PROMPT },
    ]);
    // Live summary stream reports received/estimated progress and intentionally stays below 100.
    expect(progress.length).toBeGreaterThan(0);
    expect(progress.at(-1)!).toBeGreaterThanOrEqual(15);
    expect(progress.at(-1)!).toBeLessThan(100);
  });

  test('injects a Plan-mode system prompt for plan turns', async () => {
    const requests: ModelProviderRequest[] = [];
    const provider: ModelProvider = {
      async stream(request) {
        requests.push(request);
        return completed('ok');
      },
    };
    const controller = createChatController({
      host: host(),
      initialMode: 'plan',
      model: createProviderChatModel({
        provider,
        model: 'model-test',
        toolDefinitions: [],
        getSystemPrompt: (context) => buildTuiSystemPrompt('en-US', {
          mode: context.mode,
          conversationId: context.conversationId,
        }),
      }),
    });

    await controller.send('investigate');

    const system = requests[0]?.messages.find((message) => message.role === 'system');
    const content = typeof system?.content === 'string'
      ? system.content
      : JSON.stringify(system?.content ?? '');
    expect(content).toContain('Mode: plan');
    expect(content).toContain('Plan-before-execute');
  });
});


describe('createProviderChatModel stream recovery', () => {
  test('retries recoverable stream failure before any deltas', async () => {
    let attempts = 0;
    const waits: number[] = [];
    const provider: ModelProvider = {
      async stream(request) {
        attempts += 1;
        if (attempts === 1) {
          throw connectionError('The socket connection was closed unexpectedly.');
        }
        request.onEvent?.({ type: 'text.delta', content: 'ok after retry' });
        return completed('ok after retry');
      },
    };
    const controller = createChatController({
      host: host(),
      model: createProviderChatModel({
        provider,
        model: 'model-test',
        toolDefinitions: [],
      }),
    });
    const realSetTimeout = globalThis.setTimeout;
    globalThis.setTimeout = ((fn: (...args: unknown[]) => void, _ms?: number, ...args: unknown[]) => {
      waits.push(typeof _ms === 'number' ? _ms : 0);
      return realSetTimeout(fn, 0, ...args);
    }) as typeof setTimeout;

    try {
      await controller.send('hello');
    } finally {
      globalThis.setTimeout = realSetTimeout;
    }

    expect(attempts).toBe(2);
    expect(waits.length).toBeGreaterThan(0);
    expect(controller.getSnapshot().error).toBeUndefined();
    expect(controller.getSnapshot().messages.at(-1)?.content).toContain('ok after retry');
  });

  test('retries a dropped socket after partial deltas and keeps only the successful attempt', async () => {
    let attempts = 0;
    const provider: ModelProvider = {
      async stream(request) {
        attempts += 1;
        if (attempts === 1) {
          request.onEvent?.({ type: 'text.delta', content: 'partial ' });
          request.onEvent?.({ type: 'reasoning.delta', content: 'thinking' });
          throw connectionError('The socket connection was closed unexpectedly.');
        }
        request.onEvent?.({ type: 'text.delta', content: 'ok after retry' });
        return completed('ok after retry');
      },
    };
    const controller = createChatController({
      host: host(),
      model: createProviderChatModel({
        provider,
        model: 'model-test',
        toolDefinitions: [],
        streamRetryDelaysMs: [0],
      }),
    });
    await controller.send('hello');
    expect(attempts).toBe(2);
    expect(controller.getSnapshot().error).toBeUndefined();
    const content = controller.getSnapshot().messages.at(-1)?.content ?? '';
    expect(content).toBe('ok after retry');
    expect(content).not.toContain('partial');
    expect(controller.getSnapshot().messages.at(-1)?.thinkingContent).toBeUndefined();
  });

  test('stops after the socket stays closed and explains the failure', async () => {
    let attempts = 0;
    const provider: ModelProvider = {
      async stream() {
        attempts += 1;
        throw connectionError('The socket connection was closed unexpectedly. For more information, pass verbose: true in the second argument to fetch()');
      },
    };
    const controller = createChatController({
      host: host(),
      getLocale: () => 'zh-CN',
      model: createProviderChatModel({
        provider,
        model: 'model-test',
        toolDefinitions: [],
        streamRetryDelaysMs: [0, 0],
      }),
    });
    await controller.send('hello');
    expect(attempts).toBe(3);
    expect(controller.getSnapshot().error).toBe('模型连接中断，这次回复没有完成。可以再发一次。');
    expect(controller.getSnapshot().error).not.toContain('verbose: true');
  });

  test('does not retry non-recoverable provider errors', async () => {
    let attempts = 0;
    const provider: ModelProvider = {
      async stream() {
        attempts += 1;
        throw new Error('invalid api key');
      },
    };
    const controller = createChatController({
      host: host(),
      model: createProviderChatModel({
        provider,
        model: 'model-test',
        toolDefinitions: [],
      }),
    });
    await controller.send('hello');
    expect(attempts).toBe(1);
    expect(controller.getSnapshot().error).toContain('invalid api key');
  });
});





describe('createProviderChatModel mid-turn LLM compaction', () => {
  function makeContext(emit?: (event: { type: string; percent?: number }) => void) {
    return {
      run: {
        mode: 'agent' as const,
        streamId: 'test-stream',
        conversationId: 'conv-test',
      },
      signal: new AbortController().signal,
      emit(event: { type: string; percent?: number }) {
        emit?.(event);
        return null;
      },
    } as any;
  }

  function makeInput(content: string, usageInputTokens: number) {
    const modelMessages = [
      { role: 'user' as const, content: 'old-1' },
      { role: 'assistant' as const, content: 'old-reply-1' },
      { role: 'user' as const, content: 'old-2' },
      { role: 'assistant' as const, content: 'old-reply-2' },
    ];
    const history = [
      { id: 'u1', role: 'user' as const, content: 'old-1' },
      { id: 'a1', role: 'assistant' as const, content: 'old-reply-1' },
      { id: 'u2', role: 'user' as const, content: 'old-2' },
      { id: 'a2', role: 'assistant' as const, content: 'old-reply-2' },
    ];
    return {
      input: {
        content,
        history,
        modelMessages,
        mode: 'agent' as const,
        usage: { inputTokens: usageInputTokens },
        contextAccounting: createRestoredObservedContextAccountingSnapshot({
          identity: {
            conversationId: 'conv-test',
            contentRevision: 0,
            modelKey: 'model-test',
          },
          contextWindow: 1_000,
          countCapability: { kind: 'observed_usage_only' },
          usage: { inputTokens: usageInputTokens },
        }),
      },
    } as any;
  }

  test('mid-turn compact prefers LLM summary and emits compaction.progress', async () => {
    const streams: ModelProviderRequest[] = [];
    const progressEvents: number[] = [];
    let mainTurns = 0;
    const provider: ModelProvider = {
      async stream(request) {
        streams.push(request);
        const isCompaction = request.messages.some(
          (message) =>
            message.role === 'system'
            && typeof message.content === 'string'
            && message.content.includes(COMPACTION_SUMMARY_SYSTEM_PROMPT.slice(0, 40)),
        );
        if (isCompaction) {
          request.onEvent?.({ type: 'text.delta', content: 'LLM mid-turn summary body' });
          return {
            content: 'LLM mid-turn summary body',
            toolCalls: [],
            usage: { inputTokens: 80 },
          };
        }
        mainTurns += 1;
        return {
          content: `reply-${mainTurns}`,
          toolCalls: [],
          usage: { inputTokens: 120 },
        };
      },
    };

    const model = createProviderChatModel({
      provider,
      model: 'model-test',
      getContextWindow: () => 1_000,
      toolDefinitions: [],
    });

    const state = await model.initialize(
      makeInput('latest-user', 900),
      makeContext(),
    );
    const result = await model.runTurn(
      state,
      makeContext((event) => {
        if (event.type === 'compaction.progress' && typeof event.percent === 'number') {
          progressEvents.push(event.percent);
        }
      }),
    );
    if (result.kind !== 'completed') throw new Error(`Expected completed, got ${result.kind}`);

    expect(result.kind).toBe('completed');
    expect(progressEvents.some((percent) => percent >= 8)).toBe(true);
    expect(
      streams.some((request) =>
        request.messages.some(
          (message) =>
            message.role === 'system'
            && typeof message.content === 'string'
            && message.content.includes(COMPACTION_SUMMARY_SYSTEM_PROMPT.slice(0, 40)),
        ),
      ),
    ).toBe(true);
    expect(result.state.midTurnCompactions?.length ?? 0).toBeGreaterThanOrEqual(1);
    expect(result.state.midTurnCompactions?.[0]?.method).toBe('llm');
    expect(result.state.usage as unknown).toEqual({
      usageScope: 'runtime_turn',
      providerRequestCount: 2,
      inputTokens: 200,
      outputTokens: 0,
      cacheReadTokens: 0,
      cacheWriteTokens: 0,
      totalTokens: 200,
    });
    expect(result.state.contextAccounting?.authoritativeInputTokens).toBe(120);
    expect(result.state.modelMessages.some((message) =>
      typeof message.content === 'string' && message.content.includes('[Context handoff'),
    )).toBe(true);
    expect(result.output).toBe('reply-1');
  });

  test('mid-turn compact falls back to structural when LLM summary fails', async () => {
    let mainTurns = 0;
    const provider: ModelProvider = {
      async stream(request) {
        const isCompaction = request.messages.some(
          (message) =>
            message.role === 'system'
            && typeof message.content === 'string'
            && message.content.includes(COMPACTION_SUMMARY_SYSTEM_PROMPT.slice(0, 40)),
        );
        if (isCompaction) {
          throw new Error('summary provider unavailable');
        }
        mainTurns += 1;
        return {
          content: `ok-${mainTurns}`,
          toolCalls: [],
          usage: { inputTokens: 150 },
        };
      },
    };

    const model = createProviderChatModel({
      provider,
      model: 'model-test',
      getContextWindow: () => 1_000,
      toolDefinitions: [],
    });

    const state = await model.initialize(
      makeInput('latest-user', 950),
      makeContext(),
    );
    const result = await model.runTurn(state, makeContext());
    if (result.kind !== 'completed') throw new Error(`Expected completed, got ${result.kind}`);

    expect(result.kind).toBe('completed');
    expect(result.state.midTurnCompactions?.length ?? 0).toBeGreaterThanOrEqual(1);
    expect(result.state.midTurnCompactions?.[0]?.method).toBe('structured');
    expect((result.state.usage as { providerRequestCount?: number })?.providerRequestCount).toBe(2);
    expect(result.state.usage?.inputTokens).toBe(150);
    expect(result.state.modelMessages.some((message) =>
      typeof message.content === 'string' && message.content.includes('[Context handoff'),
    )).toBe(true);
    expect(result.output).toBe('ok-1');
  });
});


function connectionError(message: string): Error {
  return new TypeError(message);
}

describe('TUI summary input budget', () => {
  test('truncateSummaryInputPreferTail keeps recent tail under budget', () => {
    const input = 'HEAD-' + 'x'.repeat(1000) + '-TAIL';
    const out = truncateSummaryInputPreferTail(input, 240);
    expect(out.length).toBeLessThanOrEqual(240);
    expect(out.endsWith('-TAIL')).toBe(true);
    expect(out).toContain('summary input truncated');
    expect(out.startsWith('HEAD-')).toBe(false);
  });

  test('resolveTuiSummaryInputMaxChars respects context window', () => {
    const maxChars = resolveTuiSummaryInputMaxChars({ contextWindow: 32_000, maxOutputTokens: 4_096 });
    // usable ~= 32000 - 4096 - 4000 = 23904 tokens * 4 chars
    expect(maxChars).toBeLessThanOrEqual(80_000 * 4);
    expect(maxChars).toBeGreaterThan(2_000 * 4);
  });
});

test('Agent communication tools are projected only to the main Bot and its worker', async () => {
  for (const [role, agentKind, allowed] of [
    ['project_agent', undefined, true], ['work_session', 'worker', true],
    ['goal_runner', undefined, false], ['work_session', 'explorer', false], ['work_session', 'verifier', false],
  ] as const) {
    const requests: ModelProviderRequest[] = [];
    const model = createProviderChatModel({model: 'test-model', provider: {async stream(request) {requests.push(request); return completed('done');}},
      toolDefinitions: [{name: 'send_agent_message', capabilityId: 'local.delegation.send_agent_message', description: 'Work communication', inputSchema: {type: 'object'}}]});
    const context = {run: {mode: 'goal', streamId: 'test', conversationId: 'test'}, signal: new AbortController().signal, emit() {return null;}} as any;
    const state = await model.initialize({input: {content: 'Continue', history: [], modelMessages: [], turnId: 'test', turnIndex: 0,
      systemContextInput: {role, turnContext: {agentKind}}}} as any, context);
    context.run.input = {content: 'Continue', history: [], modelMessages: [], turnId: 'test', turnIndex: 0, systemContextInput: {role, turnContext: {agentKind}}};
    await model.runTurn(state, context);
    expect(requests[0]?.tools?.some(tool => tool.name === 'send_agent_message') ?? false).toBe(allowed);
  }
});

test('interactive language enters actual model System Context only with the corresponding role projection', async () => {
  for (const [role, agentKind, requiredCapabilities, inspectorAvailable, publish, inspect] of [
    ['work_session', 'worker', [], true, false, false],
    ['work_session', 'worker', ['local.interactive.inspect'], true, false, true],
    ['work_session', 'worker', ['local.interactive.publish'], true, true, true],
    ['work_session', 'worker', ['local.interactive.publish'], false, false, false],
    ['project_agent', undefined, [], true, false, true],
    ['work_session', 'verifier', [], true, false, true],
    ['work_session', 'explorer', [], true, false, false],
  ] as const) {
    const requests: ModelProviderRequest[] = [];
    const model = createProviderChatModel({ model: 'test-model', provider: { async stream(request) { requests.push(request); return completed('done'); } },
      toolDefinitions: [{ name: 'publish_interactive_result', capabilityId: 'local.interactive.publish', description: 'Internal publication', inputSchema: { type: 'object' } },
        ...(inspectorAvailable ? [{ name: 'inspect_interactive_result', capabilityId: 'local.interactive.inspect', description: 'Read fixed result', inputSchema: { type: 'object' } }] : [])],
      getSystemPrompt: context => buildTuiSystemPrompt({}, context.systemContextInput),
    });
    const input = { content: 'Compare', history: [], modelMessages: [], turnId: 'test', turnIndex: 0,
      systemContextInput: { role, turnContext: { agentKind, requiredCapabilities }, interactiveResultCapabilities: ['local.interactive.publish', 'local.interactive.inspect'] } };
    const context = { run: { mode: 'goal', streamId: 'test', conversationId: 'test', input }, signal: new AbortController().signal, emit() { return null; } } as any;
    const state = await model.initialize({ input } as any, context);
    await model.runTurn(state, context);
    expect(requests[0]?.tools?.some(tool => tool.name === 'publish_interactive_result') ?? false).toBe(publish);
    expect(requests[0]?.tools?.some(tool => tool.name === 'inspect_interactive_result') ?? false).toBe(inspect);
    const system = requests[0]?.messages.filter(message => message.role === 'system').map(message => message.content).join('\n') ?? '';
    expect(system.includes('Components:\nCol(')).toBe(publish);
    expect(system.includes('Peer interactive result')).toBe(inspect);
  }
});

test('the provider receives session wait only on a bound background wake', async () => {
  const requests: ModelProviderRequest[] = [];
  const model = createProviderChatModel({ model: 'test-model', provider: {
    async stream(request) { requests.push(request); return completed('done'); },
  }, toolDefinitions: [{ name: 'wait_for_sessions', capabilityId: 'local.delegation.wait_for_sessions',
    description: 'Background wait', inputSchema: { type: 'object' } }] });
  for (const turnKind of ['user', 'wake'] as const) {
    const input = { content: 'Continue', history: [], modelMessages: [], turnId: turnKind, turnIndex: 0,
      systemContextInput: { role: 'project_agent', workId: 'work', turnContext: { turnKind, events: [{ sessionId: 's' }] } } };
    const context = { run: { mode: 'project_agent', streamId: turnKind, conversationId: 'test', input },
      signal: new AbortController().signal, emit() { return null; } } as any;
    const state = await model.initialize({ input } as any, context);
    await model.runTurn(state, context);
  }
  expect(requests.map(request => request.tools?.some(tool => tool.name === 'wait_for_sessions') ?? false)).toEqual([false, true]);
});
