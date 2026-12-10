import assert from 'node:assert/strict';
import { test } from 'node:test';

import { MEMORY_TOOL_DEFINITIONS } from './memory-tool-definitions.mjs';
import {
  createRuntimeProjectionFromToolRegistry,
  createRuntimeToolRegistry,
} from './index.mjs';

test('memory prompts are loaded and only project_agent can see them', () => {
  for (const tool of MEMORY_TOOL_DEFINITIONS) {
    assert.ok(tool.prompt().length > 0, tool.name);
    assert.equal(tool.prompt().includes('function '), false);
    assert.deepEqual(tool.availableInModes, ['project_agent']);
  }
  const registry = createRuntimeToolRegistry();
  const projection = createRuntimeProjectionFromToolRegistry(registry, { mode: 'project_agent' });
  const remember = projection.capabilities.find((capability) => capability.name === 'memory_remember');
  assert.equal(remember.health, 'available');
  assert.equal(remember.riskLevel, 'L0_inert');
  const chat = createRuntimeProjectionFromToolRegistry(registry, { mode: 'chat' });
  assert.equal(
    chat.capabilities.find((capability) => capability.name === 'memory_remember')?.health,
    'mode_excluded',
  );
});
