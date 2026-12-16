import type { ReadProjectionV1Response } from '@peer-agent/protocol';

export function groupQuietTimeline({items,rail}: Pick<ReadProjectionV1Response,'items'|'rail'>) {
  const acknowledged = new Map(items.flatMap(m => m.resultId && m.timeline.status === 'acked' && m.timeline.messageId
    ? [[m.resultId, m.timeline.messageId] as const] : []));
  const ordered = [...rail].sort((a,b) => b.sortKey - a.sortKey);
  const folded = new Set(ordered.filter(e => e.resultId && e.foldedIntoMessageId &&
    acknowledged.get(e.resultId) === e.foldedIntoMessageId));
  return {ordered, folded};
}

export function quietDuration(ms: number, i18n: import('@peer-agent/i18n').I18nRuntime) {
  if (!ms) return i18n.t('projectAgent.quiet.handled');
  const s = Math.floor(ms / 1000);
  const time = !s ? '<1s' : s < 60 ? s + 's' : Math.floor(s / 60) + 'm ' + (s % 60) + 's';
  return i18n.t('projectAgent.quiet.worked', { time });
}
