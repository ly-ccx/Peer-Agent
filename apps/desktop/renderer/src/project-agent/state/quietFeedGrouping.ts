import type { QuietRailProjection, ReadProjectionV1Response } from '@peer-agent/protocol';
import { formatDuration } from './taskExecutionDuration.ts';

export function groupQuietTimeline({items,rail}: Pick<ReadProjectionV1Response,'items'|'rail'>) {
  const acknowledged = new Map(items.flatMap(m => m.resultId && m.timeline.status === 'acked' && m.timeline.messageId
    ? [[m.resultId, m.timeline.messageId] as const] : []));
  const ordered = [...rail].sort((a,b) => b.sortKey - a.sortKey);
  const folded = new Set(ordered.filter(e => e.resultId && e.foldedIntoMessageId &&
    acknowledged.get(e.resultId) === e.foldedIntoMessageId));
  return {ordered, folded};
}

/**
 * Only active, unfolded, non-Matter quiet events may surface in the transient bottom rail
 * (ADR 164 §5.4 #4). Acked / folded Matter events never linger at the bottom of main chat.
 */
export function selectActiveRailEvents(
  snapshot: Pick<ReadProjectionV1Response, 'items' | 'rail'> | undefined,
): readonly QuietRailProjection[] {
  if (!snapshot) return [];
  const { ordered, folded } = groupQuietTimeline(snapshot);
  return ordered.filter(e => {
    if (folded.has(e)) return false;
    if (e.foldedIntoMessageId) return false;
    if (e.resultId || e.source === 'matter') return false;
    return true;
  });
}

export function quietDuration(ms: number | null | undefined, i18n: import('@peer-agent/i18n').I18nRuntime) {
  const time = formatDuration(ms, i18n.locale);
  if (!time) return i18n.t('projectAgent.quiet.handled');
  return i18n.t('projectAgent.quiet.worked', { time });
}
