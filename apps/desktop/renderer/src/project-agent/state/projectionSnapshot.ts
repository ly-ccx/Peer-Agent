import { isFailureV1, isReadProjectionV1Response, type ReadProjectionV1Request, type ReadProjectionV1Response as Snapshot, type ProjectionScope, type ProjectionRpcResult } from '@peer-agent/protocol';

export function older(a: Snapshot, b: Snapshot) {
  return a.generation < b.generation || a.generation === b.generation && a.snapshotSeq < b.snapshotSeq;
}

// A future or malformed diagnostic must neither leak nor hide the failed turn.
function safeDiagnostic<T extends {failure?: unknown}>(value: T): T {
  if (!value || !('failure' in value) || isFailureV1(value.failure)) return value;
  const copy = {...value};
  delete copy.failure;
  return copy;
}

export async function readSnapshot(scope: ProjectionScope, locale: 'zh' | 'en',
  read: (q: ReadProjectionV1Request) => Promise<ProjectionRpcResult<Snapshot>>, active: () => boolean) {
  // Keep all cursor state local to a single read. Never publish partial pages.
  for (let resets = 0; resets < 3; resets++) {
    let snapshot: Snapshot | undefined;
    const seen = new Set<string>();
    while (active()) {
      const cursor: string | undefined = snapshot?.nextCursor;
      if (cursor && seen.has(cursor)) throw Error('cursor');
      if (cursor) seen.add(cursor);
      const response: ProjectionRpcResult<Snapshot> = await read({...scope, locale, limit: 512, ...(cursor && {cursor})});
      if (!active()) return;
      if ('code' in response) throw Error(response.code);
      const page: Snapshot = {...response, attempts: response.attempts.map(safeDiagnostic),
        items: response.items.map(item => ({...item, finalization: safeDiagnostic(item.finalization)}))};
      if (!isReadProjectionV1Response(page) || page.logicalConversationId !== scope.logicalConversationId) throw Error('scope');
      if (page.resetRequired || snapshot && (older(page, snapshot) || older(snapshot, page)
        || JSON.stringify(snapshot.sourceWatermarks) !== JSON.stringify(page.sourceWatermarks))) break;
      if (!snapshot) snapshot = page;
      else snapshot = {...snapshot, items: snapshot.items.concat(page.items), attempts: snapshot.attempts.concat(page.attempts),
        rail: snapshot.rail.concat(page.rail), nextCursor: page.nextCursor};
      if (!snapshot.nextCursor) return snapshot;
    }
    if (!active()) return;
  }
  throw Error('reset');
}

// Absence is not a cancellation. An explicit successor owns the next failure.
export function acceptSnapshot(previous: Snapshot | undefined, next: Snapshot) {
  if (!previous) return next;
  if (older(next, previous)) return previous;
  const known = new Set([...next.tombstones, ...next.attempts.map(a => a.attemptId)]);
  const retained = previous.attempts.filter(a => !known.has(a.attemptId) && !a.supersededByAttemptId
    && (a.state === 'failed' || a.state === 'effect_unknown'));
  return retained.length ? {...next, attempts: [...retained, ...next.attempts]} : next;
}

export function quarantineMessage(reason: string | undefined, locale: 'zh' | 'en') {
  if (reason === 'legacy_unknown') return locale === 'zh'
    ? '部分历史记录尚待核验，工作区已设为只读并暂停派单。' : 'History requires review. This workspace is read-only and dispatch is paused.';
  return locale === 'zh' ? '工作区暂为只读，已暂停派单。请刷新状态。' : 'This workspace is read-only. Dispatch is paused. Refresh the status.';
}
