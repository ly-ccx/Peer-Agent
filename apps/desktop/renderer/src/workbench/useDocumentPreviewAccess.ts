import { useCallback, useMemo, useRef, useState } from 'react';
import type { BotDocumentReference, DocumentPreviewAccessResult, DocumentPreviewRequest } from '@peer-agent/protocol';
import { clientApi } from '../clientApi';

const key = (reference: BotDocumentReference, conversationId: string | null | undefined) =>
  JSON.stringify([conversationId, reference.workspaceId, reference.path, reference.task, reference.relativeTo, reference.revision]);

export const absolutePreviewPath = (path: string) => /^(?:\/|[a-z]:[\\/])/i.test(path);

export function useDocumentPreviewAccess(conversationId: string | null | undefined) {
  const [requests, setRequests] = useState<ReadonlyMap<string, { result?: DocumentPreviewAccessResult }>>(new Map());
  const pending = useRef(new Map<string, object>());
  const conversationRef = useRef(conversationId);
  conversationRef.current = conversationId;
  const requestsRef = useRef(requests);
  requestsRef.current = requests;

  const save = useCallback((identity: string, value: { result?: DocumentPreviewAccessResult }) => {
    setRequests(previous => {
      const next = new Map(previous);
      next.delete(identity);
      next.set(identity, value);
      if (next.size > 128) next.delete(next.keys().next().value!);
      return next;
    });
  }, []);

  const request = useCallback((reference: BotDocumentReference, details: Pick<DocumentPreviewRequest, 'messageId' | 'evidenceRef' | 'challenge'>) => {
    const conversation = conversationRef.current;
    if (!conversation || !absolutePreviewPath(reference.path)) return;
    const identity = key(reference, conversation);
    const attempt = {};
    pending.current.set(identity, attempt);
    save(identity, {});
    // Keep the invocation synchronous with the trusted DOM event for the preload check.
    void clientApi.requestDocumentPreview({ reference, conversationId: conversation, ...details }).catch(() =>
      ({ ok: false, status: 'error' } as const)).then(result => {
      if (pending.current.get(identity) !== attempt) return;
      pending.current.delete(identity);
      save(identity, { result });
    });
  }, [save]);

  const get = useCallback((reference: BotDocumentReference) => requestsRef.current.get(key(reference, conversationRef.current)), []);
  // `requests` is a dependency so readers re-render when a verdict arrives, while request/get stay stable.
  return useMemo(() => ({ request, get }), [request, get, requests]);
}
