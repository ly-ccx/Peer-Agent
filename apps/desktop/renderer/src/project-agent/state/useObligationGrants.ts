import { useCallback, useEffect, useRef, useState } from 'react';
import { clientApi } from '../../clientApi';
import type { ObligationGrantView, ObligationWriterState } from '../conversation/ObligationGrantCard';
import { conversationValuesEqual } from './conversationValueEquality';

/** Pending grants come from the host. Visibility recovery covers events missed while hidden. */
export function useObligationGrants(workspaceId: string, parentConversationId: string | undefined, onRefreshWork?: () => Promise<void>) {
  const [grants, setGrants] = useState<readonly ObligationGrantView[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [writer, setWriter] = useState<ObligationWriterState | null>(null);
  const [submittingId, setSubmittingId] = useState<string | null>(null);
  const request = useRef(0);
  const load = useCallback(async () => {
    const revision = ++request.current;
    const list = clientApi.projectAgentListObligationGrants;
    if (typeof list !== 'function') return;
    try {
      const result = await list({ workspaceId, ...(parentConversationId ? { parentConversationId } : {}) });
      if (revision !== request.current) return;
      if (!result?.ok) {
        setError(result?.code || 'UNAVAILABLE');
        return;
      }
      setError(null);
      const nextWriter = result.writer?.ok === false ? result.writer : null;
      setWriter(previous => conversationValuesEqual(previous, nextWriter) ? previous : nextWriter);
      const nextGrants = (result.grants || []).filter(grant => grant.status === 'pending').map(grant => ({
        grantId: grant.grantId, status: grant.status, items: (grant.items || []).map(item => ({
          sessionId: item.sessionId, title: item.displayTitle || undefined, shortId: item.shortId || undefined, gaps: item.gaps || [],
          actions: Array.isArray(item.actions) ? item.actions.filter((action): action is string => typeof action === 'string') : [],
          resourceRef: typeof item.resourceRef === 'string' ? item.resourceRef : undefined,
          unknownCallIds: Array.isArray(item.unknownCallIds) ? item.unknownCallIds.filter((id): id is string => typeof id === 'string') : [],
        })),
      }));
      setGrants(previous => conversationValuesEqual(previous, nextGrants) ? previous : nextGrants);
    } catch {
      if (revision === request.current) setError('UNAVAILABLE');
    }
  }, [workspaceId, parentConversationId]);
  useEffect(() => {
    const refreshVisible = () => { if (!document.hidden) void load(); };
    const off = clientApi.onProjectAgentObligationGrants?.(event => {
      if (!event?.workspaceId || event.workspaceId === workspaceId) refreshVisible();
    });
    document.addEventListener('visibilitychange', refreshVisible);
    window.addEventListener('online', refreshVisible);
    refreshVisible();
    return () => {
      ++request.current;
      off?.();
      document.removeEventListener('visibilitychange', refreshVisible);
      window.removeEventListener('online', refreshVisible);
    };
  }, [load, workspaceId]);
  const decide = useCallback(async (grantId: string, decision: 'confirm' | 'revoke') => {
    setSubmittingId(grantId);
    try {
      const result = await clientApi.projectAgentDecideObligation({
        workspaceId, grantId, decision, ...(parentConversationId ? { parentConversationId } : {}),
      });
      if (!result?.ok) {
        const code = result?.code || result?.error || 'UNAVAILABLE';
        if (typeof code === 'string' && code.startsWith('coordination_')) setWriter({ ok: false, code, ...(result.legacy || {}) });
        else setError(code);
        return;
      }
      setError(null);
      await load();
      await onRefreshWork?.();
    } catch {
      setError('UNAVAILABLE');
    } finally {
      setSubmittingId(null);
    }
  }, [workspaceId, parentConversationId, load, onRefreshWork]);
  return {
    grants, error, writer, submittingId, retry: () => { void load(); },
    confirm: (grantId: string) => { void decide(grantId, 'confirm'); },
    reject: (grantId: string) => { void decide(grantId, 'revoke'); },
  };
}
