import { INTERACTIVE_INSPECT_CAPABILITY as INSPECT, INTERACTIVE_INSPECT_TOOL,
  INTERACTIVE_PUBLISH_CAPABILITY as PUBLISH, INTERACTIVE_PUBLISH_TOOL } from '@peer-agent/protocol';

/** The same role map is used by inventory, projection and the actual Provider. */
export function interactiveExecutionRole(profile = {}) {
  if (!profile || typeof profile !== 'object' || Array.isArray(profile)) return null;
  if (profile.role === 'project_agent') return 'project_agent';
  if (profile.role === 'work_session') {
    const kind = profile.agentKind ?? profile.turnContext?.agentKind;
    return kind === 'worker' ? 'session_worker' : ['verifier', 'visual_verifier'].includes(kind) ? kind : null;
  }
  return null;
}
export function workSessionCapabilityRequirements(origin) {
  const required = origin?.requiredCapabilities ?? origin?.capabilityAdmission?.required;
  return Array.isArray(required) ? required : [];
}
export function interactiveCapabilitiesForProfile(profile, required = profile?.requiredCapabilities ?? profile?.turnContext?.requiredCapabilities) {
  const role = interactiveExecutionRole(profile);
  if (role !== 'session_worker') return role ? [INSPECT] : [];
  const requested = Array.isArray(required) ? required.filter(id => typeof id === 'string').map(id => id.trim().toLowerCase()) : [];
  if (requested.includes(PUBLISH) || requested.includes(INTERACTIVE_PUBLISH_TOOL)) return [PUBLISH, INSPECT];
  return requested.includes(INSPECT) || requested.includes(INTERACTIVE_INSPECT_TOOL) ? [INSPECT] : [];
}
export function interactiveExcludedCapabilityPrefixes(profile) {
  const allowed = interactiveCapabilitiesForProfile(profile);
  return [PUBLISH, INSPECT].filter(capabilityId => !allowed.includes(capabilityId));
}
export function interactiveRoleAllows(capabilityId, profile, required) {
  return ![PUBLISH, INSPECT].includes(capabilityId) || interactiveCapabilitiesForProfile(profile, required).includes(capabilityId);
}

/** Publishing requires its original-call status/read path in the same projection.
 * @template {{capabilityId: string}} T
 * @param {readonly T[]} tools
 * @returns {readonly T[]}
 */
export function admitInteractiveToolSet(tools) {
  return tools.some(tool => tool.capabilityId === INSPECT) ? tools : tools.filter(tool => tool.capabilityId !== PUBLISH);
}
