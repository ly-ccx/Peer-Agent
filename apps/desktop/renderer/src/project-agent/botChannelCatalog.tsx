import type { RuntimeBinding } from '@peer-agent/protocol';
import { createContext, useContext, type ReactNode } from 'react';
import type { RuntimeDirectoryEntry } from '../settings/runtimeDirectoryState';
import { botAvatarRuntimeProps, type BotChannelProfile } from './botChannelBadge';

const EMPTY_ENTRIES: readonly RuntimeDirectoryEntry[] = [];
const BotRuntimeContext = createContext<readonly RuntimeDirectoryEntry[]>(EMPTY_ENTRIES);

/** One runtime directory for every cat in the shell. Rows read it; they do not fetch it. */
export function BotChannelProvider({
  entries,
  children,
}: {
  readonly entries?: readonly RuntimeDirectoryEntry[];
  readonly children: ReactNode;
}) {
  return <BotRuntimeContext.Provider value={entries ?? EMPTY_ENTRIES}>{children}</BotRuntimeContext.Provider>;
}

export function useBotRuntimeEntries() {
  return useContext(BotRuntimeContext);
}

export function useBotAvatarRuntime(
  profile: BotChannelProfile | null | undefined,
  activeRuntimeBinding?: RuntimeBinding | null,
) {
  return botAvatarRuntimeProps(profile, { activeRuntimeBinding, entries: useBotRuntimeEntries() });
}
