/** Known factory ranks, low to high. Matches Rust `sort_reasoning_efforts`. */
export const KNOWN_MODEL_REASONING_EFFORTS = ['off', 'none', 'minimal', 'low', 'medium', 'default', 'high', 'xhigh', 'max'] as const;

export type KnownModelReasoningEffort = typeof KNOWN_MODEL_REASONING_EFFORTS[number];

/** A declared effort: one of the known ranks, or any other safe factory id. */
export type ModelReasoningEffort = KnownModelReasoningEffort | (string & {});

const KNOWN_RANK = new Map<string, number>(KNOWN_MODEL_REASONING_EFFORTS.map((effort, index) => [effort, index]));

/** Safe effort id: non-empty, 1..=64, no whitespace or control characters. */
export function isModelReasoningEffort(value: unknown): value is ModelReasoningEffort {
  if (typeof value !== 'string' || value.length < 1 || value.length > 64 || value !== value.trim()) return false;
  for (let index = 0; index < value.length; index += 1) {
    const code = value.charCodeAt(index);
    if (code <= 0x1f || (code >= 0x7f && code <= 0x9f)) return false;
  }
  return !/\s/u.test(value);
}

/**
 * Dedupe, then place the nine known ranks low-to-high and keep every other id
 * in first-seen order. Matches Rust `sort_reasoning_efforts`.
 */
export function sortReasoningEfforts(efforts: Iterable<string>): ModelReasoningEffort[] {
  const seen = new Set<string>();
  const unique: string[] = [];
  for (const effort of efforts) {
    if (seen.has(effort)) continue;
    seen.add(effort);
    unique.push(effort);
  }
  return unique
    .map((effort, index) => ({
      effort,
      index,
      rank: KNOWN_RANK.get(effort) ?? KNOWN_MODEL_REASONING_EFFORTS.length,
    }))
    .sort((left, right) => left.rank - right.rank || left.index - right.index)
    .map(row => row.effort);
}

export function modelReasoningLevels(provider: {
  readonly supportsReasoning?: unknown;
  readonly reasoningEffortLevels?: unknown;
  readonly reasoningEffortMap?: unknown;
}): readonly ModelReasoningEffort[] {
  if (provider.supportsReasoning === false) return [];
  if (Array.isArray(provider.reasoningEffortLevels)) {
    return sortReasoningEfforts(provider.reasoningEffortLevels.filter(isModelReasoningEffort));
  }
  if (provider.reasoningEffortMap && typeof provider.reasoningEffortMap === 'object' && !Array.isArray(provider.reasoningEffortMap)) {
    return sortReasoningEfforts(Object.keys(provider.reasoningEffortMap as Record<string, unknown>).filter(isModelReasoningEffort));
  }
  return [];
}

export function modelDefaultReasoningEffort(provider: {
  readonly supportsReasoning?: unknown;
  readonly reasoningEffortLevels?: unknown;
  readonly reasoningEffortMap?: unknown;
  readonly reasoningEffort?: unknown;
  readonly reasoningDefaultEffort?: unknown;
  readonly defaultEffort?: unknown;
}): ModelReasoningEffort | undefined {
  const levels = modelReasoningLevels(provider);
  for (const value of [provider.reasoningEffort, provider.reasoningDefaultEffort, provider.defaultEffort, 'default', 'medium', 'high', 'low', ...levels]) {
    if (isModelReasoningEffort(value) && levels.includes(value)) return value;
  }
  return undefined;
}
