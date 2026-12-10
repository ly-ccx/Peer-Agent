import { useContext, useMemo, type ReactNode } from 'react';
import type { BotResourceReferenceHint } from '@peer-agent/protocol';
import { DocumentPreviewContext } from '../../chat/components/markdown/DocumentPreviewContext';
import { botResourceCandidates, resolveBotResourceDisplay } from '../state/botResourceReference';

const EMPTY_REFERENCES: readonly BotResourceReferenceHint[] = [];

/** Only this exact turn's structured sources can expand its shortened display paths. */
export function ReplyResourceContext({ references = EMPTY_REFERENCES, messageId, children }: {
  readonly references?: readonly BotResourceReferenceHint[]; readonly messageId?: string; readonly children: ReactNode;
}) {
  const parent = useContext(DocumentPreviewContext);
  const stableReferences = references.length === 0 ? EMPTY_REFERENCES : references;
  const adapter = useMemo(() => parent ? { ...parent,
    open: (path: string, trigger: HTMLElement) => parent.open(path, trigger, messageId),
    resolve: (path: string) => resolveBotResourceDisplay(path, stableReferences),
    locate: (path: string) => parent.locate?.(path, botResourceCandidates(path, stableReferences)),
  } : null, [parent, stableReferences, messageId]);
  return <DocumentPreviewContext.Provider value={adapter}>{children}</DocumentPreviewContext.Provider>;
}
