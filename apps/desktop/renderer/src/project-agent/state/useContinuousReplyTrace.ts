import { useEffect, useRef, useState } from 'react';
import { clientApi } from '../../clientApi';
import { replyDetailsFromPage } from './botActivityState.ts';
import type { ConversationDisplayRow } from './botConversationState';
import { CONTINUOUS_TRACE_LIMIT, loadReplySegmentChain, previousReplyTurnId, type LoadedReplySegment } from './continuousReplyTrace.ts';

type TraceRow = Exclude<ConversationDisplayRow, { type: 'separator' }>;

function asTraceRow(row: ConversationDisplayRow | undefined): TraceRow | undefined {
  return row && row.type !== 'separator' ? row : undefined;
}

/** Related slices share one timeline. The open row stays live; predecessors load once per chain. */
export function useContinuousReplyTrace({ workspaceId, conversationId, currentId, current, seedIds }: {
  readonly workspaceId: string;
  readonly conversationId?: string;
  readonly currentId: string | null;
  readonly current: ConversationDisplayRow | undefined;
  readonly seedIds: readonly string[];
}) {
  const identity = `${workspaceId}\0${conversationId ?? ''}\0${currentId ?? ''}`;
  const [scope, setScope] = useState(identity);
  const [budget, setBudget] = useState(CONTINUOUS_TRACE_LIMIT);
  if (scope !== identity) {
    setScope(identity);
    setBudget(CONTINUOUS_TRACE_LIMIT);
  }
  const seedKey = seedIds.join('\0');
  const live = asTraceRow(current);
  const previousTurnId = previousReplyTurnId(live);
  const currentRef = useRef(live);
  currentRef.current = live;
  const seedRef = useRef(seedIds);
  seedRef.current = seedIds;
  const key = JSON.stringify([workspaceId, conversationId, currentId, seedKey, budget]);
  const [state, setState] = useState<{ key: string; segments: LoadedReplySegment[]; earlierTurnId?: string } | null>(null);
  useEffect(() => {
    if (!currentId || (!previousTurnId && !seedKey)) return;
    let alive = true;
    const read = async (id: string) => {
      const page = await clientApi.projectAgentReadConversation({ workspaceId, conversationId, processFor: id });
      return asTraceRow(replyDetailsFromPage(id, page));
    };
    void loadReplySegmentChain({
      currentId,
      current: currentRef.current,
      seedIds: seedRef.current,
      limit: budget,
      read,
    }).then(result => {
      if (alive) setState({ key, segments: result.segments, ...(result.earlierTurnId ? { earlierTurnId: result.earlierTurnId } : {}) });
    }).catch(() => {
      if (alive) setState(previous => previous?.key === key ? previous : { key, segments: [] });
    });
    return () => { alive = false; };
  }, [key, workspaceId, conversationId, currentId, previousTurnId, seedKey, budget]);
  const loaded = state?.key === key ? state.segments : [];
  const segments = !currentId ? [] : live
    ? loaded.some(segment => segment.id === currentId)
      ? loaded.map(segment => segment.id === currentId ? { id: currentId, row: live } : segment)
      : [{ id: currentId, row: live }, ...loaded]
    : loaded;
  return {
    segments,
    earlierTurnId: state?.key === key ? state.earlierTurnId : undefined,
    loadEarlier: () => setBudget(value => value + CONTINUOUS_TRACE_LIMIT),
  };
}
