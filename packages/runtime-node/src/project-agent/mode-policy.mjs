import { CONTINUITY_CAPABILITY_IDS } from './working-context-specs.mjs';
import { INTERACTIVE_INSPECT_CAPABILITY } from '@peer-agent/protocol';
import { DELEGATION_CAPABILITY_IDS, MEMORY_CAPABILITY_IDS } from './tool-specs.mjs';

/**
 * Compatibility host ceiling for Bot chat and Matter. Native direct turns
 * use the Rust provider projection and its durable authorization chain.
 */
export const PROJECT_AGENT_ALLOWED_CAPABILITIES = Object.freeze([
  'local.file.list',
  'local.file.read',
  'local.git.query',
  'local.tool-result.read',
  INTERACTIVE_INSPECT_CAPABILITY,
  'local.image.read',
  'local.file.search',
  'local.search.aggregate',
  ...DELEGATION_CAPABILITY_IDS,
  ...MEMORY_CAPABILITY_IDS,
  ...CONTINUITY_CAPABILITY_IDS,
]);

const ALLOWED = new Set(PROJECT_AGENT_ALLOWED_CAPABILITIES);

/** The compatibility route keeps its existing write and browser ceiling. */
const DENIED_PERMISSION_KINDS = new Set(['file-write', 'shell']);

export function isProjectAgentTurn({ mode, role } = {}) {
  return mode === 'project_agent' || role === 'project_agent' || role === 'matter_thread';
}

export function isProjectAgentCapabilityAllowed(capabilityId) {
  return typeof capabilityId === 'string' && ALLOWED.has(capabilityId);
}

export function isProjectAgentDeniedPermissionKind(kind) {
  if (typeof kind !== 'string' || !kind) return false;
  if (DENIED_PERMISSION_KINDS.has(kind)) return true;
  return kind === 'browser' || kind.startsWith('browser-') || kind.startsWith('browser_');
}

/**
 * 回合不是 project_agent 时不介入（applies: false）。
 * 是该回合时：capabilityId 不在白名单，或 kind 属于文件写 / Shell / 浏览器，一律拒绝。
 * 放行时 accessLevel 固定为 restricted_local。
 */
export function evaluateProjectAgentTurn({
  mode,
  role,
  capabilityId,
  permissionKind,
} = {}) {
  if (!isProjectAgentTurn({ mode, role })) {
    return { applies: false, allowed: true };
  }
  const accessLevel = 'restricted_local';
  if (!isProjectAgentCapabilityAllowed(capabilityId)) {
    return {
      applies: true,
      allowed: false,
      reason: 'project_agent_capability_denied',
      detail: 'capability',
      accessLevel,
    };
  }
  if (isProjectAgentDeniedPermissionKind(permissionKind)) {
    return {
      applies: true,
      allowed: false,
      reason: 'project_agent_capability_denied',
      detail: 'permission_kind',
      accessLevel,
    };
  }
  return { applies: true, allowed: true, accessLevel };
}
