import { createContext } from 'react';
import type { InlineEntityKind } from '@peer-agent/protocol';
export interface EntityLinks {
  onOpenEntity: (ref: { kind: InlineEntityKind; id: string }, trigger: HTMLElement) => void;
}
export const EntityLinkContext = createContext<EntityLinks | null>(null);
