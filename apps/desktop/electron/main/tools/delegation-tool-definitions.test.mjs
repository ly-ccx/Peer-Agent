import assert from 'node:assert/strict';
import { test } from 'node:test';

import { DELEGATION_TOOL_DEFINITIONS } from './delegation-tool-definitions.mjs';
import {
  createRuntimeProjectionFromToolRegistry,
  createRuntimeToolRegistry,
} from './index.mjs';

test('delegation prompts are loaded and only project_agent can see them', () => {
  for (const tool of DELEGATION_TOOL_DEFINITIONS) {
    assert.ok(tool.prompt().length > 0, tool.name);
    assert.equal(tool.prompt().includes('function '), false);
    assert.deepEqual(tool.availableInModes, tool.name === 'send_agent_message' ? ['project_agent', 'goal'] : ['project_agent']);
  }
  const registry = createRuntimeToolRegistry();
  const projection = createRuntimeProjectionFromToolRegistry(registry, { mode: 'project_agent' });
  const spawn = projection.capabilities.find((capability) => capability.name === 'spawn_session');
  assert.equal(spawn.health, 'available');
  assert.equal(spawn.riskLevel, 'L0_inert');
  const chat = createRuntimeProjectionFromToolRegistry(registry, { mode: 'chat' });
  assert.equal(
    chat.capabilities.find((capability) => capability.name === 'spawn_session')?.health,
    'mode_excluded',
  );
});
