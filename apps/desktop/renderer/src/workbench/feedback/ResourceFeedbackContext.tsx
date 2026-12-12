import { createContext, useContext, useMemo, type ReactNode } from 'react';
import type { ResourceFeedback, ResourceFeedbackRecipient } from '@peer-agent/protocol';
import { prepareResourceFeedbackDraft } from './feedbackDraft';
export interface ResourceFeedbackPort {
  readonly recipient: ResourceFeedbackRecipient;
  readonly prepare: (feedback: ResourceFeedback) => Promise<{ readonly ok: boolean; readonly code?: string }>;
}
const Context = createContext<ResourceFeedbackPort | null>(null);
export const useResourceFeedback = () => useContext(Context);
export function ResourceFeedbackProvider({ recipient, prepare = prepareResourceFeedbackDraft, children }: {
  readonly recipient: ResourceFeedbackRecipient | null; readonly prepare?: ResourceFeedbackPort['prepare']; readonly children: ReactNode;
}) {
  const workspaceId = recipient?.workspaceId;
  const conversationId = recipient?.conversationId;
  const value = useMemo<ResourceFeedbackPort | null>(
    () => (workspaceId && conversationId ? { recipient: { workspaceId, conversationId }, prepare } : null),
    [workspaceId, conversationId, prepare],
  );
  return <Context.Provider value={value}>{children}</Context.Provider>;
}
