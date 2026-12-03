import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import {
  buildAnthropicTools,
  buildAnthropicToolsFromModelProjection,
  buildOpenAITools,
  buildOpenAIToolsFromModelProjection,
  buildOpenAIToolsFromRuntimeProjection,
  buildOpenAIToolsFromRegistry,
  createRuntimeProjectionFromToolRegistry,
  createRuntimeToolProjection,
  createRuntimeToolRegistry,
  createToolRegistry,
  getToolDefinition,
  listToolDefinitions,
  TOOL_NAMES,
} from './tools/index.mjs';

function makeTool(name) {
  return {
    name,
    capabilityId: `test.${name}`,
    prompt: () => `Prompt for ${name}`,
    inputSchema: {
      type: 'object',
      properties: {},
      additionalProperties: false,
    },
  };
}

describe('Tool Registry', () => {
  it('lists default legacy local tool definitions with migration metadata', () => {
    const names = listToolDefinitions().map((tool) => tool.name);

    assert.deepEqual(names, [
      TOOL_NAMES.bash,
      TOOL_NAMES.shellStop,
      TOOL_NAMES.listFiles,
      TOOL_NAMES.readFile,
      TOOL_NAMES.searchFiles,
      TOOL_NAMES.editFile,
      TOOL_NAMES.writeFile,
    ]);

    const editTool = getToolDefinition(TOOL_NAMES.editFile);
    assert.equal(editTool.capabilityId, 'legacy.local.file.edit');
    assert.equal(editTool.runtime.adapter, 'runtime-gateway.legacy-llm-local-tool-provider');
    assert.equal(editTool.runtime.migrationTarget, 'runtime-gateway.local-tool-host');
    assert.equal(editTool.runtime.executorCapabilityId, 'local.file.edit');
    assert.equal(editTool.permissionPolicy.requiresFreshRead, true);

    const shellStopTool = getToolDefinition(TOOL_NAMES.shellStop);
    assert.equal(shellStopTool.capabilityId, 'legacy.local.shell.stop');
    assert.equal(shellStopTool.runtime.executorCapabilityId, 'local.shell.stop');
  });

  it('rejects duplicate tool names', () => {
    assert.throws(
      () => createToolRegistry({
        tools: [
          makeTool('dup'),
          makeTool('dup'),
        ],
      }),
      /Duplicate tool definition: dup/,
    );
  });

  it('materializes provider tool schemas from registry definitions', () => {
    const registry = createToolRegistry({
      tools: [
        makeTool('alpha'),
      ],
    });

    assert.deepEqual(buildOpenAIToolsFromRegistry(registry), [{
      type: 'function',
      function: {
        name: 'alpha',
        description: 'Prompt for alpha',
        parameters: {
          type: 'object',
          properties: {},
          additionalProperties: false,
        },
      },
    }]);
  });

  it('keeps internal runtime metadata out of provider tool schemas', () => {
    const openAiTools = buildOpenAITools();
    const anthropicTools = buildAnthropicTools();
    const openAiSerialized = JSON.stringify(openAiTools);
    const anthropicSerialized = JSON.stringify(anthropicTools);

    assert.match(openAiSerialized, /read_file/);
    assert.match(anthropicSerialized, /read_file/);
    assert.doesNotMatch(openAiSerialized, /runtime-gateway\.legacy-llm-local-tool-provider/);
    assert.doesNotMatch(anthropicSerialized, /runtime-gateway\.legacy-llm-local-tool-provider/);
    assert.doesNotMatch(openAiSerialized, /permissionPolicy/);
    assert.doesNotMatch(anthropicSerialized, /permissionPolicy/);
  });

  it('loads default tool prompts from prompt asset files', () => {
    const bashTool = getToolDefinition(TOOL_NAMES.bash);
    const readTool = getToolDefinition(TOOL_NAMES.readFile);

    assert.match(bashTool.prompt(), /Use read_file instead of bash cat/);
    assert.match(readTool.prompt(), /Use bash for broad search/);
  });

  it('creates Runtime Projection manifests with formal executor capabilities', () => {
    const projection = createRuntimeProjectionFromToolRegistry(createToolRegistry({
      tools: [
        makeTool('alpha'),
        {
          ...makeTool('read_file'),
          runtime: { executorCapabilityId: 'local.file.read' },
          permissionPolicy: { kind: 'file-read' },
        },
      ],
    }), {
      projectionId: 'p1',
      sessionId: 's1',
      createdAt: '2026-06-10T00:00:00.000Z',
    });

    assert.equal(projection.projectionId, 'p1');
    assert.equal(projection.sessionId, 's1');
    assert.equal(projection.capabilities.length, 2);
    assert.equal(projection.capabilities[0].capabilityId, 'test.alpha');
    assert.equal(projection.capabilities[1].capabilityId, 'local.file.read');
    assert.equal(projection.capabilities[1].source, 'native');
    assert.equal(projection.capabilities[1].riskLevel, 'L1_local_read');
  });

  it('materializes provider tools from Runtime Projection availability', () => {
    const registry = createToolRegistry({
      tools: [
        {
          ...makeTool('bash'),
          runtime: { executorCapabilityId: 'local.shell.exec' },
          permissionPolicy: { kind: 'shell' },
        },
        {
          ...makeTool('write_file'),
          runtime: { executorCapabilityId: 'local.file.write' },
          permissionPolicy: { kind: 'file-write' },
        },
      ],
    });
    const projection = createRuntimeProjectionFromToolRegistry(registry);
    const [shellCapability, fileCapability] = projection.capabilities;
    const limitedProjection = {
      ...projection,
      capabilities: [
        shellCapability,
        { ...fileCapability, health: 'policy_disabled' },
      ],
    };

    const openAiTools = buildOpenAIToolsFromRuntimeProjection(limitedProjection, registry);

    assert.deepEqual(openAiTools.map((tool) => tool.function.name), ['bash']);
  });
});

describe('Goal mode runtime tool exposure', () => {
  it('exposes goal_update_task through the runtime tool registry and projection', () => {
    const registry = createRuntimeToolRegistry();
    const goalTool = registry.getTool('goal_update_task');
    assert.ok(goalTool, 'goal_update_task should be registered in the runtime tool registry');
    assert.equal(goalTool.runtime.executorCapabilityId, 'local.goal.update_task');

    const projection = createRuntimeProjectionFromToolRegistry(registry);
    const goalCapability = projection.capabilities.find(
      (cap) => cap.capabilityId === 'local.goal.update_task',
    );
    assert.ok(goalCapability, 'local.goal.update_task should appear in the runtime projection');

    const openAiTools = buildOpenAIToolsFromRuntimeProjection(projection, registry);
    const names = openAiTools.map((tool) => tool.function.name);
    assert.ok(
      names.includes('goal_update_task'),
      'goal_update_task should be materialized as a provider tool',
    );
  });
});

describe('Mode-scoped tool projection (ADR 35)', () => {
  const GOAL_TOOL_NAMES = ['goal_create_plan', 'goal_update_task', 'goal_get_plan'];

  it('tells the agent to show explicit next steps after creating a plan', () => {
    const registry = createRuntimeToolRegistry();
    const createPlan = registry.getTool('goal_create_plan');
    const prompt = createPlan?.prompt?.() ?? '';
    assert.match(prompt, /start execution/);
    assert.match(prompt, /adjust the plan/);
    assert.match(prompt, /cancel the plan/);
  });

  function materializedNames(mode) {
    const registry = createRuntimeToolRegistry();
    const projection = createRuntimeProjectionFromToolRegistry(registry, { mode });
    return buildOpenAIToolsFromRuntimeProjection(projection, registry).map(
      (tool) => tool.function.name,
    );
  }

  it('projects goal tools when mode is goal', () => {
    const names = materializedNames('goal');
    for (const goalTool of GOAL_TOOL_NAMES) {
      assert.ok(
        names.includes(goalTool),
        `${goalTool} should be materialized in goal mode`,
      );
    }
  });

  it('projects goal tools when mode is plan', () => {
    const names = materializedNames('plan');
    for (const goalTool of GOAL_TOOL_NAMES) {
      assert.ok(
        names.includes(goalTool),
        `${goalTool} should be materialized in plan mode`,
      );
    }
  });

  it('projects execution tools so goal mode can self-drive (explore→act→verify)', () => {
    const names = materializedNames('goal');
    for (const execTool of ['bash', 'shell_stop', 'read_file', 'search_files', 'edit_file', 'write_file', 'batch_search']) {
      assert.ok(
        names.includes(execTool),
        `${execTool} should be materialized in goal mode so it can execute, not just plan`,
      );
    }
  });

  it('marks execution capabilities as available (not mode_excluded) in the goal projection', () => {
    const registry = createRuntimeToolRegistry();
    const projection = createRuntimeProjectionFromToolRegistry(registry, { mode: 'goal' });
    const byName = new Map(projection.capabilities.map((capability) => [capability.name, capability]));
    for (const execTool of ['bash', 'shell_stop', 'read_file', 'search_files', 'edit_file', 'write_file', 'batch_search']) {
      assert.equal(
        byName.get(execTool)?.health,
        'available',
        `${execTool} should be available (not mode_excluded) in goal mode`,
      );
    }
  });

  it('projects goal tools when mode is chat (Agent default shares self-driven kernel)', () => {
    const names = materializedNames('chat');
    for (const goalTool of GOAL_TOOL_NAMES) {
      assert.ok(
        names.includes(goalTool),
        `${goalTool} should be materialized in chat/Agent mode`,
      );
    }
  });

  it('marks goal capabilities as available in the chat projection', () => {
    const registry = createRuntimeToolRegistry();
    const projection = createRuntimeProjectionFromToolRegistry(registry, { mode: 'chat' });
    const goalCapability = projection.capabilities.find(
      (cap) => cap.capabilityId === 'local.goal.update_task',
    );
    assert.ok(goalCapability, 'goal capability should appear in the projection');
    assert.equal(goalCapability.health, 'available');
  });

  it('keeps shared shell execution and stop tools available in chat mode', () => {
    const names = materializedNames('chat');
    assert.ok(names.includes('bash'), 'bash should remain available in chat mode');
    assert.ok(names.includes('shell_stop'), 'shell_stop should remain available in chat mode');
  });

  it('projects only explicitly allowed readonly tools in explorer mode', () => {
    const names = materializedNames('explorer');
    assert.deepEqual(names, ['list_files', 'read_file', 'search_files', 'view_image', 'git_query', 'batch_search']);
  });

  it('keeps the public model projection aligned with the host capability projection', () => {
    const { projection, modelProjection } = createRuntimeToolProjection({
      projectionOptions: {
        mode: 'explorer',
        projectionId: 'host-projection-1',
        createdAt: '2026-07-10T00:00:00.000Z',
      },
    });
    const availableNames = projection.capabilities
      .filter((capability) => capability.health !== 'mode_excluded')
      .map((capability) => capability.name);

    assert.deepEqual(modelProjection.tools.map((tool) => tool.name), availableNames);
    assert.equal(modelProjection.mode, 'explorer');
    assert.equal(modelProjection.createdAt, projection.createdAt);
    assert.equal(modelProjection.metadata?.hostProjectionId, projection.projectionId);
    assert.deepEqual(
      buildOpenAIToolsFromModelProjection(modelProjection).map((tool) => tool.function.name),
      availableNames,
    );
    assert.deepEqual(
      buildAnthropicToolsFromModelProjection(modelProjection).map((tool) => tool.name),
      availableNames,
    );
  });

  it('marks write and goal capabilities as mode_excluded in explorer mode', () => {
    const registry = createRuntimeToolRegistry();
    const projection = createRuntimeProjectionFromToolRegistry(registry, { mode: 'explorer' });
    const byName = new Map(projection.capabilities.map((capability) => [capability.name, capability]));
    assert.equal(byName.get('read_file')?.health, 'available');
    assert.equal(byName.get('bash')?.health, 'mode_excluded');
    assert.equal(byName.get('edit_file')?.health, 'mode_excluded');
    assert.equal(byName.get('write_file')?.health, 'mode_excluded');
    assert.equal(byName.get('goal_update_task')?.health, 'mode_excluded');
  });

  it('projects the read and delegation whitelist in project_agent mode', () => {
    const names = materializedNames('project_agent');
    assert.deepEqual(names, [
      'list_files', 'read_file', 'search_files', 'view_image', 'git_query', 'batch_search',
      'create_objective', 'update_objective', 'pause_objective', 'resume_objective', 'list_objectives', 'get_objective', 'close_objective',
      'coordinate_work', 'send_agent_message', 'spawn_session', 'resume_session', 'reprioritize_session', 'control_work', 'list_sessions', 'get_session', 'inspect_execution_obligation', 'request_obligation_authorization', 'resolve_execution_obligation', 'cancel_session', 'message_session', 'get_verification_detail', 'verify_session', 'set_proactivity', 'wait_for_sessions', 'post_reply',
      'memory_search', 'memory_remember', 'memory_forget',
      'read_work_notes', 'write_work_note', 'search_work_history', 'prepare_context_handoff',
    ]);
  });

  it('keeps classic projections unchanged when the turn is not project_agent', () => {
    const chat = materializedNames('chat');
    assert.ok(chat.includes('bash'));
    assert.ok(chat.includes('shell_stop'));
    assert.ok(chat.includes('edit_file'));
    assert.ok(chat.includes('write_file'));
    for (const goalTool of GOAL_TOOL_NAMES) {
      assert.ok(chat.includes(goalTool));
    }
    assert.deepEqual(materializedNames('explorer'), ['list_files', 'read_file', 'search_files', 'view_image', 'git_query', 'batch_search']);
    for (const mode of ['chat', 'plan', 'goal', 'explorer']) {
      const names = materializedNames(mode);
      for (const obligationTool of ['inspect_execution_obligation', 'request_obligation_authorization', 'resolve_execution_obligation']) {
        assert.equal(names.includes(obligationTool), false, `${obligationTool} stays off ${mode}`);
      }
    }
    const registry = createRuntimeToolRegistry();
    const chatProjection = createRuntimeProjectionFromToolRegistry(registry, { mode: 'chat' });
    assert.equal(chatProjection.accessLevel, 'ask_before_local');
    const scoped = registry.listTools().filter((tool) => tool.availableInModes?.includes('project_agent'));
    assert.deepEqual(
      scoped.map((tool) => tool.name),
      [
        'list_files', 'read_file', 'search_files', 'view_image', 'git_query', 'batch_search',
        'create_objective', 'update_objective', 'pause_objective', 'resume_objective', 'list_objectives', 'get_objective', 'close_objective',
        'coordinate_work', 'send_agent_message', 'spawn_session', 'resume_session', 'reprioritize_session', 'control_work', 'list_sessions', 'get_session', 'inspect_execution_obligation', 'request_obligation_authorization', 'resolve_execution_obligation', 'cancel_session', 'message_session', 'get_verification_detail', 'verify_session', 'set_proactivity', 'wait_for_sessions', 'post_reply',
        'memory_search', 'memory_remember', 'memory_forget',
      'read_work_notes', 'write_work_note', 'search_work_history', 'prepare_context_handoff',
      ],
    );
  });

  it('hides MCP, Skill, shell, browser, and write tools from project_agent', () => {
    const mcpRegistry = {
      listCapabilityManifests: () => [{
        name: 'mcp__demo',
        capabilityId: 'local.mcp.demo.echo',
        description: 'echo',
        inputSchema: { type: 'object' },
      }],
    };
    const skillStore = {
      listSkills: () => [{
        skillId: 'weather-plus',
        name: 'weather-plus',
        description: 'weather',
        enabled: true,
      }],
    };
    const registry = createRuntimeToolRegistry({ mcpRegistry, skillStore });
    registry.register({ ...makeTool('browser_observe'), capabilityId: 'local.browser.observe', availableInModes: ['chat'] });
    const projection = createRuntimeProjectionFromToolRegistry(registry, { mode: 'project_agent' });
    const names = buildOpenAIToolsFromRuntimeProjection(projection, registry).map(
      (tool) => tool.function.name,
    );
    assert.deepEqual(names, [
      'list_files', 'read_file', 'search_files', 'view_image', 'git_query', 'batch_search',
      'create_objective', 'update_objective', 'pause_objective', 'resume_objective', 'list_objectives', 'get_objective', 'close_objective',
      'coordinate_work', 'send_agent_message', 'spawn_session', 'resume_session', 'reprioritize_session', 'control_work', 'list_sessions', 'get_session', 'inspect_execution_obligation', 'request_obligation_authorization', 'resolve_execution_obligation', 'cancel_session', 'message_session', 'get_verification_detail', 'verify_session', 'set_proactivity', 'wait_for_sessions', 'post_reply',
      'memory_search', 'memory_remember', 'memory_forget',
      'read_work_notes', 'write_work_note', 'search_work_history', 'prepare_context_handoff',
    ]);
    const byName = new Map(projection.capabilities.map((capability) => [capability.name, capability]));
    for (const hidden of ['bash', 'edit_file', 'write_file', 'web_fetch', 'mcp__demo', 'skill__weather-plus']) {
      assert.equal(byName.get(hidden)?.health, 'mode_excluded', hidden);
    }
    const browser = [...byName.keys()].filter((name) => name.startsWith('browser_'));
    assert.ok(browser.length > 0);
    for (const name of browser) assert.equal(byName.get(name).health, 'mode_excluded');
    const chatNames = buildOpenAIToolsFromRuntimeProjection(
      createRuntimeProjectionFromToolRegistry(registry, { mode: 'chat' }),
      registry,
    ).map((tool) => tool.function.name);
    assert.ok(chatNames.includes('browser_observe'));
    assert.ok(chatNames.includes('bash'));
    assert.ok(chatNames.includes('mcp__demo'));
    assert.ok(chatNames.includes('skill__weather-plus'));
  });

  it('preserves the all-modes view when mode is omitted', () => {
    const registry = createRuntimeToolRegistry();
    const projection = createRuntimeProjectionFromToolRegistry(registry);
    const names = buildOpenAIToolsFromRuntimeProjection(projection, registry).map(
      (tool) => tool.function.name,
    );
    for (const goalTool of GOAL_TOOL_NAMES) {
      assert.ok(
        names.includes(goalTool),
        `${goalTool} should be present when no mode is provided (backward compatibility)`,
      );
    }
  });
});

describe('Skill runtime tool projection', () => {
  it('projects enabled skills into the runtime registry and OpenAI tools', () => {
    const skillStore = {
      listSkills: () => ([
        {
          skillId: 'weather-plus',
          name: 'weather-plus',
          description: '查询中国城市天气信息并提供穿衣建议。',
          whenToUse: '用户询问天气时使用。',
          enabled: true,
        },
        {
          skillId: 'disabled-skill',
          name: 'disabled-skill',
          description: 'should not project',
          enabled: false,
        },
      ]),
    };

    const { registry, modelProjection } = createRuntimeToolProjection({
      skillStore,
      projectionOptions: { mode: 'chat' },
    });

    const skillTool = registry.getTool('skill__weather-plus');
    assert.ok(skillTool, 'skill__weather-plus should be registered');
    assert.equal(skillTool.capabilityId, 'local.skill.weather-plus');
    assert.equal(skillTool.runtime.executorCapabilityId, 'local.skill.weather-plus');
    assert.equal(registry.getTool('skill__disabled-skill'), null);

    const openAiNames = buildOpenAIToolsFromModelProjection(modelProjection).map(
      (tool) => tool.function.name,
    );
    assert.ok(
      openAiNames.includes('skill__weather-plus'),
      'OpenAI tools should include skill__weather-plus',
    );
    assert.ok(
      !openAiNames.includes('skill__disabled-skill'),
      'disabled skills must not appear in provider tools',
    );
  });
});
