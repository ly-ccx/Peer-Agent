import { modelReasoningLevels, type ModelReasoningEffort } from '@peer-agent/protocol';
import type { ExecutorKind } from '../ExecutorIcon';

export function externalEffortLevels(efforts: readonly string[] | undefined): readonly ModelReasoningEffort[] {
  const declared = modelReasoningLevels({ reasoningEffortLevels: efforts }).filter(level => level !== 'default');
  return declared.length ? ['default', ...declared] : [];
}

/** Display only. ACP option IDs are opaque, including bracket order. */
export function runtimeLabel(id: string, directory: readonly { id: string; label?: string; name?: string }[] = []) {
  const entry = directory.find(item => item.id === id);
  const label = entry?.label || entry?.name || id;
  const suffix = id.match(/\[([^\[\]]+=.*)\]$/)?.[0];
  if (suffix && !label.endsWith(suffix)) return `${label} ${suffix}`;
  return label.replace(/\[\]$/, '') || id;
}

/** One model row inside an engine, or inside a Peer Core provider group. */
export interface CapsuleModelChoice {
  readonly id: string;
  readonly label: string;
  readonly disabled?: boolean;
  readonly defaultModel?: boolean;
}

export interface CapsuleModelGroup {
  readonly id: string;
  readonly label: string;
  readonly models: readonly CapsuleModelChoice[];
}

/** A configured, discovered, or catalog engine the capsule can list. */
export interface CapsuleEngineChoice {
  readonly id: string;
  readonly manifestId?: string;
  readonly name: string;
  readonly subtitle: string;
  readonly kind: ExecutorKind;
  readonly ready: boolean;
  readonly selectable: boolean;
  readonly modelCount: number;
  readonly models: readonly CapsuleModelChoice[];
  readonly searchText: string;
}

/** Engine row the capsule renders. `manifestId` is the catalog id for the official icon. */
export type UnifiedCapsuleEngine = CapsuleEngineChoice;

export type EnginePick = { readonly type: 'same' } | { readonly type: 'select' };

export type CapsuleCommit =
  | { readonly type: 'model'; readonly modelId: string }
  | { readonly type: 'engine'; readonly engineId: string; readonly modelId?: string };

export interface CapsuleSearchHit {
  readonly engineId: string;
  readonly modelId?: string;
  readonly title: string;
  readonly subtitle: string;
  readonly kind: 'pair' | 'engine';
}

export const RECENT_ENGINES_KEY = 'peer.unified-runtime.recent-engines';

/** Same engine slides back; any other selectable engine switches directly in place. */
export function resolveEnginePick(currentId: string | undefined, targetId: string): EnginePick {
  if (currentId === targetId) return { type: 'same' };
  return { type: 'select' };
}

/** External default models keep the engine name on the pill. A chosen model shows its own name. */
export function triggerLabel(engineName: string, modelLabel: string, externalDefault: boolean): string {
  return externalDefault ? engineName : modelLabel;
}

export function triggerTitle(engineName: string, modelName: string, effort?: string): string {
  return [engineName, modelName, effort].filter(part => part && part.length > 0).join(' · ');
}

/** Most recent first, duplicates removed, capped at the directory's pinned limit. */
export function rememberEngine(recent: readonly string[], id: string, limit = 3): string[] {
  return [id, ...recent.filter(item => item !== id)].slice(0, Math.max(0, limit));
}

export function readRecentEngines(storage: { getItem(key: string): string | null } | null): string[] {
  if (!storage) return [];
  try {
    const parsed = JSON.parse(storage.getItem(RECENT_ENGINES_KEY) ?? '[]') as unknown;
    return Array.isArray(parsed) ? parsed.filter((id): id is string => typeof id === 'string').slice(0, 3) : [];
  } catch {
    return [];
  }
}

export function writeRecentEngines(storage: { setItem(key: string, value: string): void } | null, ids: readonly string[]) {
  storage?.setItem(RECENT_ENGINES_KEY, JSON.stringify(ids.slice(0, 3)));
}

export function segmentThumbStyle(active: { offsetLeft: number; offsetWidth: number } | null): {
  transform: string;
  width: string;
  opacity: string;
} {
  if (!active || active.offsetWidth <= 0) return { transform: 'translateX(0px)', width: '0px', opacity: '0' };
  return {
    transform: `translateX(${active.offsetLeft}px)`,
    width: `${active.offsetWidth}px`,
    opacity: '1',
  };
}

function matches(haystack: string, needle: string) {
  return haystack.toLowerCase().includes(needle);
}

/** Flat matches across every engine and model. Pairs come first so one click can land on both. */
export function searchEngines(engines: readonly CapsuleEngineChoice[], query: string): {
  pairs: CapsuleSearchHit[];
  engines: CapsuleSearchHit[];
} {
  const needle = query.trim().toLowerCase();
  if (!needle) return { pairs: [], engines: [] };
  const pairs: CapsuleSearchHit[] = [];
  const engineHits: CapsuleSearchHit[] = [];
  for (const engine of engines) {
    const engineBlob = `${engine.name} ${engine.subtitle} ${engine.searchText}`;
    if (matches(engineBlob, needle)) {
      engineHits.push({ engineId: engine.id, title: engine.name, subtitle: engine.subtitle, kind: 'engine' });
    }
    for (const model of engine.models) {
      if (model.disabled) continue;
      const pairBlob = `${engine.name} ${engine.subtitle} ${model.label} ${engine.searchText}`;
      if (!matches(pairBlob, needle)) continue;
      pairs.push({
        engineId: engine.id,
        modelId: model.id,
        title: model.label,
        subtitle: engine.name,
        kind: 'pair',
      });
    }
  }
  return { pairs, engines: engineHits };
}

export function filterDirectory(
  engines: readonly CapsuleEngineChoice[],
  query: string,
  readyOnly: boolean,
  recentIds: readonly string[],
): { recent: CapsuleEngineChoice[]; rest: CapsuleEngineChoice[] } {
  const needle = query.trim().toLowerCase();
  const matched = engines.filter(engine => {
    if (readyOnly && !engine.ready) return false;
    if (!needle) return true;
    const blob = `${engine.name} ${engine.subtitle} ${engine.searchText} ${engine.models.map(model => model.label).join(' ')}`;
    return matches(blob, needle);
  });
  if (needle) return { recent: [], rest: matched };
  const recent = recentIds
    .map(id => matched.find(engine => engine.id === id))
    .filter((engine): engine is CapsuleEngineChoice => engine !== undefined)
    .slice(0, 3);
  const pinned = new Set(recent.map(engine => engine.id));
  return { recent, rest: matched.filter(engine => !pinned.has(engine.id)) };
}
