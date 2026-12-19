const FALLBACK_SESSION_KEY = '__none';
const FORBIDDEN_KEYS = new Set(['__proto__', 'constructor', 'prototype']);

export type WorkbenchOpenMap = Record<string, boolean>;

export function workbenchOpenKey(conversationId: string | null): string {
  if (!conversationId || FORBIDDEN_KEYS.has(conversationId)) return FALLBACK_SESSION_KEY;
  return conversationId;
}

export function normalizeWorkbenchOpenMap(raw: unknown): WorkbenchOpenMap {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return {};
  const out: WorkbenchOpenMap = {};
  for (const [key, value] of Object.entries(raw as Record<string, unknown>)) {
    if (FORBIDDEN_KEYS.has(key)) continue;
    if (typeof value === 'boolean') out[key] = value;
  }
  return out;
}

export function resolveWorkbenchOpen(
  map: WorkbenchOpenMap,
  conversationId: string | null,
  legacyDefault = false,
): boolean {
  const key = workbenchOpenKey(conversationId);
  return Object.hasOwn(map, key) && typeof map[key] === 'boolean' ? map[key] : legacyDefault;
}

export function updateWorkbenchOpen(
  map: WorkbenchOpenMap,
  conversationId: string | null,
  open: boolean,
): WorkbenchOpenMap {
  const key = workbenchOpenKey(conversationId);
  if (Object.hasOwn(map, key) && map[key] === open) return map;
  return { ...map, [key]: open };
}
