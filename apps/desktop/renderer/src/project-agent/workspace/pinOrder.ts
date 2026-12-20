export const PIN_ORDER_KEY = 'peer.desktop.sidebar.pins.v1';
export function parsePins(raw: string | null): string[] {
  try {
    const pins: unknown = JSON.parse(raw ?? '[]');
    return Array.isArray(pins)
      ? [...new Set(pins.filter((id): id is string => typeof id === 'string' && /^(bot|group):.+/.test(id)))]
      : [];
  } catch {
    return [];
  }
}

export function visiblePins(
  order: readonly string[],
  available: ReadonlySet<string>,
  globalId?: string,
  globalPinned?: boolean,
) {
  const pins = order.filter((id) => available.has(id) && (id !== globalId || globalPinned));
  return globalId && available.has(globalId) && globalPinned && !pins.includes(globalId)
    ? [globalId, ...pins]
    : pins;
}

export function movePin(order: readonly string[], id: string, before: string | null) {
  if (before === id) return [...order];
  const remaining = order.filter((key) => key !== id);
  const index = before ? remaining.indexOf(before) : -1;
  remaining.splice(index < 0 ? remaining.length : index, 0, id);
  return remaining;
}
