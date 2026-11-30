import type { CoordinationExchangeItem, CoordinationLogPage } from '@peer-agent/protocol';

const MAX_SEQUENCE = (1n << 64n) - 1n;

function validSequence(value: unknown): value is string {
  return typeof value === 'string' && /^(0|[1-9][0-9]{0,19})$/.test(value) && BigInt(value) <= MAX_SEQUENCE;
}

export function validCoordinationPage(page: CoordinationLogPage): boolean {
  return validSequence(page.highWatermark) && Array.isArray(page.items) && page.items.every(item =>
    validSequence(item.seq) && BigInt(item.seq) <= BigInt(page.highWatermark));
}

export function mergeCoordinationItems(previous: readonly CoordinationExchangeItem[], incoming: readonly CoordinationExchangeItem[]) {
  const bySequence = new Map(previous.map(item => [item.seq, item]));
  for (const item of incoming) bySequence.set(item.seq, item);
  return [...bySequence.values()].sort((a, b) => {
    const left = BigInt(a.seq);
    const right = BigInt(b.seq);
    return left < right ? -1 : left > right ? 1 : 0;
  });
}
