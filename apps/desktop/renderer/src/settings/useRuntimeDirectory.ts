import { useEffect, useSyncExternalStore } from 'react';
import type { RuntimeInstanceList, RuntimeInstanceProbeResult, RuntimeManifest } from '@peer-agent/protocol';
import { clientApi } from '../clientApi';
import { acceptRuntimeProbes, runtimeDirectoryEntries, type RuntimeDirectoryEntry } from './runtimeDirectoryState';

interface DirectoryState {
  readonly snapshot?: RuntimeInstanceList;
  readonly manifests: readonly RuntimeManifest[];
  readonly entries: readonly RuntimeDirectoryEntry[];
  readonly probes: Readonly<Record<string, RuntimeInstanceProbeResult>>;
  readonly checking: ReadonlySet<string>;
  readonly error?: string;
}

let state: DirectoryState = { manifests: [], entries: [], probes: {}, checking: new Set() };
let reading: Promise<void> | undefined;
const listeners = new Set<() => void>();
let pendingRuntimeFocus: { id: string; token: number } | undefined;
let runtimeFocusToken = 0;
const focusListeners = new Set<() => void>();

/** Ask the execution-engine page to select this instance the next time it is shown. */
export function focusRuntimeInstance(instanceId: string) {
  runtimeFocusToken += 1;
  pendingRuntimeFocus = { id: instanceId, token: runtimeFocusToken };
  for (const listener of focusListeners) listener();
}

function subscribeRuntimeFocus(listener: () => void) {
  focusListeners.add(listener);
  return () => { focusListeners.delete(listener); };
}

/** Applies a pending engine selection once, including after Strict Mode remounts the page. */
export function useRuntimeInstanceFocus(onFocus: (instanceId: string) => void) {
  const token = useSyncExternalStore(subscribeRuntimeFocus, () => runtimeFocusToken);
  useEffect(() => {
    const pending = pendingRuntimeFocus;
    if (!pending) return;
    onFocus(pending.id);
    const timer = window.setTimeout(() => {
      if (pendingRuntimeFocus?.token === pending.token) pendingRuntimeFocus = undefined;
    }, 0);
    return () => window.clearTimeout(timer);
  }, [onFocus, token]);
}

function publish(patch: Partial<DirectoryState>) {
  const next = { ...state, ...patch };
  state = {
    ...next,
    entries: next.snapshot ? runtimeDirectoryEntries(next.manifests, next.snapshot, next.probes) : [],
  };
  for (const listener of listeners) listener();
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

function readState() { return state; }

export function refreshRuntimeDirectory() {
  reading ??= (async () => {
    try {
      const [catalog, snapshot] = await Promise.all([clientApi.runtimeManifestsList(), clientApi.runtimeInstancesList()]);
      const prior = new Map([...state.snapshot?.instances ?? [], ...state.snapshot?.discoveredInstances ?? []]
        .map(instance => [instance.instanceId, JSON.stringify(instance)]));
      const probes = Object.fromEntries([...snapshot.instances, ...snapshot.discoveredInstances].flatMap(instance => {
        const id = instance.instanceId;
        return state.probes[id] && prior.get(id) === JSON.stringify(instance) ? [[id, state.probes[id]]] : [];
      }));
      // A catalog-only native probe carries through discovery refreshes at the
      // same store revision, including its actionable failure diagnosis.
      publish({ manifests: catalog.manifests, snapshot, error: undefined,
        probes: state.snapshot?.revision === snapshot.revision ? { ...state.probes, ...probes } : probes });
    } catch {
      publish({ error: 'peer_core_not_ready' });
    }
  })().finally(() => { reading = undefined; });
  return reading;
}

/** Core runs the all-instance probe with bounded concurrency and returns its revision. */
export async function probeRuntimeDirectory(ids: readonly string[], all = false) {
  if (!ids.length || (all && state.checking.size > 0)) return;
  const requested = [...new Set(ids)].filter(id => !state.checking.has(id));
  const requestedRevision = state.snapshot?.revision;
  if (!requested.length) return;
  publish({ checking: new Set([...state.checking, ...requested]), error: undefined });
  try {
    const results = await Promise.all(all
      ? [clientApi.runtimeInstancesProbe({ all: true })]
      : requested.map(instanceId => clientApi.runtimeInstancesProbe({ instanceId })));
    if (results.some(result => result.revision !== state.snapshot?.revision)) await refreshRuntimeDirectory();
    let probes = state.probes;
    for (const result of results) probes = acceptRuntimeProbes(state.snapshot?.revision, probes, result);
    publish({ probes });
    return results.filter(result => result.revision === state.snapshot?.revision)
      .flatMap(result => result.probes);
  } catch {
    if (requestedRevision !== state.snapshot?.revision) return;
    const probes = { ...state.probes };
    for (const id of requested) {
      const prior = probes[id];
      if (prior) probes[id] = { ...prior, admitted: false, diagnostic: 'runtime_probe_unavailable' };
    }
    publish({ probes, error: 'runtime_probe_unavailable' });
  } finally {
    publish({ checking: new Set([...state.checking].filter(id => !requested.includes(id))) });
  }
}

export async function probeAvailableRuntimes() {
  await refreshRuntimeDirectory();
  const ids = state.entries
    .filter(row => row.source !== 'catalog' && row.instance.enabled && !row.probe)
    .map(row => row.instance.instanceId);
  if (!ids.length) return;
  // One Core request avoids a renderer-side fan-out when many accounts are configured.
  await probeRuntimeDirectory(ids, true);
}

export function useRuntimeDirectory() {
  const directory = useSyncExternalStore(subscribe, readState);
  useEffect(() => { void refreshRuntimeDirectory(); }, []);
  return directory;
}

export async function refreshAfterRuntimeWrite() {
  // A read already in flight may have started before the CAS committed.
  await reading;
  await refreshRuntimeDirectory();
  return readState();
}

export async function configureDiscoveredRuntime(entry: RuntimeDirectoryEntry) {
  if (entry.source !== 'discovered') return undefined;
  const revision = state.snapshot?.revision;
  if (revision == null) return 'peer_core_not_ready';
  const { instanceId, manifestId, displayName, enabled, authMode, binaryPath, configDir, launchArgs, idleReleaseMinutes } = entry.instance;
  const receipt = await clientApi.runtimeInstancesUpsert({ expectedRevision: revision,
    instance: { instanceId, manifestId, displayName, enabled, authMode, binaryPath, configDir, launchArgs, idleReleaseMinutes } });
  await refreshAfterRuntimeWrite();
  if (!receipt.ok) return receipt.code;
  await probeRuntimeDirectory([instanceId]);
  const observed = state.entries.find(row => row.instance.instanceId === instanceId)?.probe;
  return observed?.admitted ? undefined : observed?.admissionCode ?? 'runtime_probe_unavailable';
}
