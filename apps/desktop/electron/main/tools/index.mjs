import { CONTINUITY_TOOL_DEFINITIONS } from './continuity-tool-definitions.mjs';
import { AUTOMATION_TOOL_DEFINITIONS } from './automation-tool-definitions.mjs';
import { GOAL_TOOL_DEFINITIONS } from './goal-tool-definitions.mjs';
import { INTERACTION_TOOL_DEFINITIONS } from './interaction-tool-definitions.mjs';
import { LEGACY_LOCAL_TOOL_DEFINITIONS } from './legacy-local-tool-definitions.mjs';
import { LOCAL_IMAGE_TOOL_DEFINITIONS } from "../host-runtime/local-image-tools.mjs";
import { LOCAL_GIT_TOOL_DEFINITIONS } from "../host-runtime/local-git-tools.mjs";
import { createMcpToolDefinitionsFromRegistry } from './mcp-tool-definitions.mjs';
import { createSkillToolDefinitionsFromStore } from './skill-tool-definitions.mjs';
import { DELEGATION_TOOL_DEFINITIONS } from './delegation-tool-definitions.mjs';
import { MEMORY_TOOL_DEFINITIONS } from './memory-tool-definitions.mjs';
import { SEARCH_TOOL_DEFINITIONS } from './search-tool-definitions.mjs';
import { WEB_TOOL_DEFINITIONS } from './web-tool-definitions.mjs';
import { DESKTOP_PREVIEW_TOOL_DEFINITIONS } from './desktop-preview-tool-definitions.mjs';
import { isDesktopPreviewAvailable } from '../runtime-gateway/desktop-preview-service.mjs';
import {
  buildAnthropicToolsFromModelProjection,
  buildAnthropicToolsFromRegistry,
  buildOpenAIToolsFromModelProjection,
  buildOpenAIToolsFromRegistry,
  createModelToolProjectionFromRegistry,
} from './provider-tool-materializer.mjs';
import {
  buildAnthropicToolsFromRuntimeProjection,
  buildOpenAIToolsFromRuntimeProjection,
  createModelToolProjectionFromRuntimeProjection,
  createRuntimeProjectionFromToolRegistry,
} from './runtime-projection-tool-materializer.mjs';
import { createToolRegistry } from './tool-registry.mjs';

export { TOOL_NAMES } from './legacy-local-tool-definitions.mjs';
export { createToolRegistry } from './tool-registry.mjs';
export {
  buildAnthropicToolsFromModelProjection,
  buildAnthropicToolsFromRegistry,
  buildOpenAIToolsFromModelProjection,
  buildOpenAIToolsFromRegistry,
  createModelToolProjectionFromRegistry,
  createRuntimeToolDefinition,
  createRuntimeToolDefinitionsFromRegistry,
} from './provider-tool-materializer.mjs';
export {
  buildAnthropicToolsFromRuntimeProjection,
  buildOpenAIToolsFromRuntimeProjection,
  createModelToolProjectionFromRuntimeProjection,
  createProjectedToolRegistry,
  createRuntimeProjectionFromToolRegistry,
} from './runtime-projection-tool-materializer.mjs';

export function createDefaultToolRegistry() {
  return createToolRegistry({
    tools: LEGACY_LOCAL_TOOL_DEFINITIONS,
  });
}

export function createRuntimeToolRegistry({ mcpRegistry, skillStore } = {}) {
  return createToolRegistry({
    tools: [
      ...LEGACY_LOCAL_TOOL_DEFINITIONS,
      ...LOCAL_IMAGE_TOOL_DEFINITIONS,
      ...LOCAL_GIT_TOOL_DEFINITIONS,
      ...SEARCH_TOOL_DEFINITIONS,
      ...DELEGATION_TOOL_DEFINITIONS,
      ...MEMORY_TOOL_DEFINITIONS,
      ...CONTINUITY_TOOL_DEFINITIONS,
      ...GOAL_TOOL_DEFINITIONS,
      ...INTERACTION_TOOL_DEFINITIONS,
      ...AUTOMATION_TOOL_DEFINITIONS,
      ...WEB_TOOL_DEFINITIONS,
      ...(isDesktopPreviewAvailable() ? DESKTOP_PREVIEW_TOOL_DEFINITIONS : []),
      ...createMcpToolDefinitionsFromRegistry(mcpRegistry),
      ...createSkillToolDefinitionsFromStore(skillStore),
    ],
  });
}

import { INTERACTIVE_INSPECT_CAPABILITY, INTERACTIVE_INSPECT_TOOL, INTERACTIVE_PUBLISH_CAPABILITY, INTERACTIVE_PUBLISH_TOOL } from '@peer-agent/protocol';
import { isSelectionDiscussion } from '../selection-background-context.mjs';

function interactiveRoleAllows(capabilityId, profile, required) {
  if (capabilityId !== INTERACTIVE_PUBLISH_CAPABILITY && capabilityId !== INTERACTIVE_INSPECT_CAPABILITY) return true;
  if (!profile || typeof profile !== 'object' || Array.isArray(profile)) return false;
  const role = profile.role === 'project_agent'
    ? 'project_agent'
    : (profile.role === 'work_session'
      ? ((profile.agentKind ?? profile.turnContext?.agentKind) === 'worker'
        ? 'session_worker'
        : (['verifier', 'visual_verifier'].includes(profile.agentKind ?? profile.turnContext?.agentKind)
          ? (profile.agentKind ?? profile.turnContext?.agentKind) : null))
      : null);
  if (role !== 'session_worker') return role ? capabilityId === INTERACTIVE_INSPECT_CAPABILITY : false;
  const req = required ?? profile.requiredCapabilities ?? profile.turnContext?.requiredCapabilities;
  const requested = Array.isArray(req) ? req.filter(id => typeof id === 'string').map(id => id.trim().toLowerCase()) : [];
  if (requested.includes(INTERACTIVE_PUBLISH_CAPABILITY) || requested.includes(INTERACTIVE_PUBLISH_TOOL)) return true;
  return capabilityId === INTERACTIVE_INSPECT_CAPABILITY
    && (requested.includes(INTERACTIVE_INSPECT_CAPABILITY) || requested.includes(INTERACTIVE_INSPECT_TOOL));
}

function admitInteractiveToolSet(tools) {
  return tools.some(tool => tool.capabilityId === INTERACTIVE_INSPECT_CAPABILITY)
    ? tools
    : tools.filter(tool => tool.capabilityId !== INTERACTIVE_PUBLISH_CAPABILITY);
}

const WRITE_CAPABILITIES = new Set(['local.file.write', 'local.file.edit', 'local.shell.exec']);
const WRITE_KINDS = new Set(['file-write', 'shell']);
const WRITE_TOOLS = new Set(['write_file', 'edit_file', 'bash']);
const READ_ONLY_CAPABILITIES = new Set([
  ...CONTINUITY_TOOL_DEFINITIONS.map((t) => t.runtime?.executorCapabilityId || t.capabilityId).filter(Boolean),
  'local.file.read', 'local.file.list', 'local.file.search', 'local.search.aggregate', 'local.image.read',
  'local.git.query',
  INTERACTIVE_INSPECT_CAPABILITY,
  'local.goal.get_plan', 'local.goal.update_task', 'local.goal.revise_plan',
  'local.goal.record_evidence', 'local.interaction.request_user_input',
  'local.goal.explore',
  'local.delegation.send_agent_message',
]);

function readOnlyWorkCapabilityAllowed(action = {}, requiredCapabilities = undefined) {
  const capabilityId = typeof action.capabilityId === 'string' ? action.capabilityId : '';
  const permissionKind = typeof action.permissionKind === 'string' ? action.permissionKind : '';
  const toolName = typeof action.toolName === 'string'
    ? action.toolName
    : (typeof action.name === 'string' ? action.name : '');
  const writing = WRITE_CAPABILITIES.has(capabilityId)
    || WRITE_KINDS.has(permissionKind)
    || WRITE_TOOLS.has(toolName);
  const reading = READ_ONLY_CAPABILITIES.has(capabilityId) || capabilityId.startsWith('local.skill.')
    || (capabilityId.startsWith('local.mcp.') && ['L0_inert', 'L1_local_read'].includes(action.riskLevel));
  const internalPublication = capabilityId === INTERACTIVE_PUBLISH_CAPABILITY
    && (action.riskLevel === undefined || ['L2_local_write', 'L2_low_write'].includes(action.riskLevel));
  return !writing && (reading || internalPublication) && interactiveRoleAllows(capabilityId, action.turnProfile, requiredCapabilities);
}

function excludeCapabilityPrefixes(value) {
  if (!Array.isArray(value)) return [];
  return value.filter((prefix) => typeof prefix === 'string' && prefix.length > 0);
}

export function createRuntimeToolProjection({
  mcpRegistry,
  skillStore,
  registry,
  projectionOptions = {},
} = {}) {
  registry ??= createRuntimeToolRegistry({ mcpRegistry, skillStore, turnProfile: projectionOptions.turnProfile });
  if (isSelectionDiscussion()) registry = createToolRegistry({ tools: [] });
  const prefixes = excludeCapabilityPrefixes(projectionOptions.excludeCapabilityPrefixes);
  if (prefixes.length > 0) {
    registry = createToolRegistry({
      tools: registry.listTools().filter((tool) => {
        const capabilityId = tool.runtime?.executorCapabilityId || tool.capabilityId || '';
        return !prefixes.some((prefix) => capabilityId.startsWith(prefix));
      }),
    });
  }
  registry = createToolRegistry({ tools: admitInteractiveToolSet(registry.listTools()) });
  const projection = createRuntimeProjectionFromToolRegistry(registry, projectionOptions);
  if (projectionOptions.readOnlyWorkSession === true) {
    const allowed = new Set(projection.capabilities.filter(capability => readOnlyWorkCapabilityAllowed(
      { ...capability, turnProfile: projectionOptions.turnProfile },
    )).map(capability => capability.capabilityId));
    registry = createToolRegistry({ tools: registry.listTools().filter(tool => allowed.has(tool.runtime?.executorCapabilityId || tool.capabilityId)) });
    return createRuntimeToolProjection({ registry, projectionOptions: { ...projectionOptions, readOnlyWorkSession: false } });
  }
  const modelProjection = createModelToolProjectionFromRuntimeProjection(
    projection,
    registry,
    { mode: projectionOptions.mode },
  );
  return { registry, projection, modelProjection };
}

export const DEFAULT_TOOL_REGISTRY = createDefaultToolRegistry();
export const DEFAULT_RUNTIME_PROJECTION = createRuntimeProjectionFromToolRegistry(DEFAULT_TOOL_REGISTRY);
export const TOOL_REGISTRY = DEFAULT_TOOL_REGISTRY.listTools();

export function listToolDefinitions() {
  return DEFAULT_TOOL_REGISTRY.listTools();
}

export function getToolDefinition(name) {
  return DEFAULT_TOOL_REGISTRY.getTool(name);
}

export function buildOpenAITools(registry = DEFAULT_TOOL_REGISTRY) {
  return buildOpenAIToolsFromModelProjection(createModelToolProjectionFromRegistry(registry));
}

export function buildAnthropicTools(registry = DEFAULT_TOOL_REGISTRY) {
  return buildAnthropicToolsFromModelProjection(createModelToolProjectionFromRegistry(registry));
}
