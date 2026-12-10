export function normalizeModelReasoningEffort(entry, requested) {
    const effort = requested ?? entry.defaultReasoningEffort;
    return entry.supportedReasoningEfforts.includes(effort)
        ? effort
        : entry.defaultReasoningEffort;
}
export function isRuntimeModelSelectionAvailable(catalog, selection) {
    const entry = catalog.find((candidate) => (candidate.providerId === selection.providerId && candidate.modelId === selection.modelId));
    return Boolean(entry?.available && entry.supportedReasoningEfforts.includes(selection.reasoningEffort));
}
export const RUNTIME_PERMISSION_POLICIES = Object.freeze([
    'read-only',
    'ask',
    'workspace-write',
    'custom',
]);
export function normalizeRuntimePermissionPolicy(value) {
    return RUNTIME_PERMISSION_POLICIES.includes(value)
        ? value
        : 'ask';
}
