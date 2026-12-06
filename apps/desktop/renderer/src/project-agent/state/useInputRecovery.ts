import { useLayoutEffect, useMemo, useSyncExternalStore } from 'react';
import { createProjectInputRecovery, type InputRecoveryView, type ProjectInputRecovery } from '@peer-agent/runtime-core';
import type { LocalInputSurface } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { createInputRecoveryProjection } from './inputRecoveryProjection';

const sessions = new Map<string, ProjectInputRecovery>();

function drainDrafts(event: Event) {
  const dirty = [...sessions.values()].filter(session => session.hasUnsavedChanges());
  if (!dirty.length) return;
  if (event.type === 'beforeunload') {
    // Electron can destroy the renderer before an asynchronous save finishes.
    event.preventDefault();
    (event as BeforeUnloadEvent).returnValue = '';
  }
  for (const session of dirty) void session.flush();
}

/** Sessions outlive mounted composers; late receipts always retain their original target. */
export function inputRecoveryFor(workspaceId: string, surface: LocalInputSurface = 'desktop', conversationId?: string) {
  const key = JSON.stringify([surface, workspaceId, conversationId]);
  let session = sessions.get(key);
  if (!session) {
    if (!sessions.size && typeof window !== 'undefined') {
      window.addEventListener('beforeunload', drainDrafts);
      window.addEventListener('pagehide', drainDrafts);
    }
    const scope = conversationId ? { conversationId } : {};
    session = createProjectInputRecovery({ workspaceId, surface, createId: () => crypto.randomUUID(), port: {
      read: request => clientApi.projectAgentReadInputDraft({ ...request, ...scope }),
      write: request => clientApi.projectAgentWriteInputDraft({ ...request, ...scope }),
      submit: request => clientApi.projectAgentSubmitInput({ ...request, ...scope }),
    } });
    sessions.set(key, session);
  }
  return session;
}
export function useInputRecoverySession(workspaceId: string, surface: LocalInputSurface = 'desktop', conversationId?: string) {
  const session = inputRecoveryFor(workspaceId, surface, conversationId);
  useLayoutEffect(() => {
    if (workspaceId && !session.getSnapshot().ready) void session.load();
    return () => { void session.dispose(); };
  }, [session, workspaceId]);
  return session;
}
export function useInputRecoveryState<Key extends keyof InputRecoveryView>(session: ProjectInputRecovery, keys: readonly Key[]) {
  const snapshot = useMemo(() => createInputRecoveryProjection(session.getSnapshot, keys), [session, keys]);
  return useSyncExternalStore(session.subscribe, snapshot);
}
export function useInputRecovery(workspaceId: string, surface: LocalInputSurface = 'desktop') {
  const session = useInputRecoverySession(workspaceId, surface);
  const state = useSyncExternalStore(session.subscribe, session.getSnapshot);
  return { session, state };
}
