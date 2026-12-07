import { createContext, useSyncExternalStore } from 'react';

export const CanvasWorkspaceContext = createContext<string | null>(null);

export interface InlineCanvasRelayDocument {
  readonly id: string;
  readonly title: string;
  readonly file?: string;
  readonly html?: string;
  readonly bytes: number;
}

let current: InlineCanvasRelayDocument | null = null;
const listeners = new Set<() => void>();

function emit() {
  for (const listener of listeners) listener();
}

export function openInlineCanvasRelay(document: InlineCanvasRelayDocument) {
  current = document;
  emit();
}

export function closeInlineCanvasRelay() {
  if (!current) return;
  current = null;
  emit();
}

export function readInlineCanvasRelay(): InlineCanvasRelayDocument | null {
  return current;
}

export function subscribeInlineCanvasRelay(listener: () => void) {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

export function useInlineCanvasRelay(): InlineCanvasRelayDocument | null {
  return useSyncExternalStore(subscribeInlineCanvasRelay, readInlineCanvasRelay, () => null);
}
