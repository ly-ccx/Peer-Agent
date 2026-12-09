/** Human Matter timeline projection. Keep aligned with `is_human_timeline_evidence_ref` in execution.rs. */
export function isHumanTimelineEvidenceRef(reference: string): boolean {
  const value = reference.trim();
  return value.length > 0 && !processTimelineScheme(value) && !machineToolArchive(value) && !machineCacheBasename(value);
}

export function filterHumanTimelineEvidenceRefs(refs: readonly string[]): string[] {
  const kept: string[] = [];
  for (const reference of refs) {
    const value = reference.trim();
    if (!value || !isHumanTimelineEvidenceRef(value) || kept.includes(value)) continue;
    kept.push(value);
  }
  return kept;
}

function processTimelineScheme(reference: string): boolean {
  const scheme = reference.slice(0, reference.indexOf('://')).toLowerCase();
  if (!scheme || reference.indexOf('://') < 0) return false;
  return scheme === 'tool-result' || scheme === 'tool-attempt' || scheme === 'working-plan'
    || (scheme.startsWith('local-') && scheme.endsWith('-artifact'));
}

function machineToolArchive(reference: string): boolean {
  const lowered = reference.toLowerCase();
  return lowered.includes('.tool-results/') || lowered.includes('.tool-results\\');
}

function machineCacheBasename(reference: string): boolean {
  const name = reference.split(/[/\\]/).at(-1)?.toLowerCase() ?? '';
  const stem = name.endsWith('.json') || name.endsWith('.txt') ? name.slice(0, name.lastIndexOf('.')) : name;
  return callUuidBasename(stem) || hexCacheBasename(stem);
}

function callUuidBasename(stem: string): boolean {
  const rest = stem.startsWith('call-') ? stem.slice(5) : '';
  const parts = rest.split('-');
  const widths = [8, 4, 4, 4, 12];
  return rest.length > 0 && parts.length === widths.length
    && parts.every((part, index) => part.length === widths[index] && /^[0-9a-f]+$/.test(part));
}

function hexCacheBasename(stem: string): boolean {
  return stem.length >= 32 && stem.length <= 64 && /^[0-9a-f]+$/.test(stem);
}
