import { createContext } from 'react';
import type { BotChatCard } from '../state/botConversationState';

export const GlobalConciergeContext = createContext<{
  readonly onOpenEvidence?: (evidenceRef: string) => void;
  readonly cards: readonly BotChatCard[];
  readonly onOpenBot?: (workspaceId: string, toolCallId: string) => Promise<boolean>;
} | null>(null);
