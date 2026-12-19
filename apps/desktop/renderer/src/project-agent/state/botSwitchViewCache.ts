import type { BotAccessPolicyResult, BotGitOverview, BotInputDeliveryRead, MatterList, ProjectAgentActivity } from '@peer-agent/protocol';
import type { ClientApi } from '../../clientApi';
import type { ConversationWindow } from './conversationPager.ts';
import { conversationReadingMemory } from './conversationReadingMemory.ts';
import type { DrawerSession } from './drawerState';
import type { BotWorkPanelGitView } from './useBotWorkPanelGitStatus';

type Details = Awaited<ReturnType<ClientApi['projectAgentGet']>>;
export interface BotSwitchSections {
  threadRuntime: import('@peer-agent/protocol').DirectConversationRuntime;
  detail: Pick<Details, 'path' | 'pathExists' | 'item' | 'profile' | 'modelOptions' | 'modelViews'>;
  timeline: ConversationWindow;
  cards: readonly Record<string, unknown>[];
  delivery: BotInputDeliveryRead;
  activity: ProjectAgentActivity | null;
  sessions: readonly DrawerSession[];
  matter: MatterList;
  git: Extract<BotGitOverview, { ok: true }>;
  workGit: BotWorkPanelGitView;
  layout: { readonly windowWidth: number; readonly wide: boolean };
  access: Extract<BotAccessPolicyResult, { ok: true }>;
}

type Section = keyof BotSwitchSections;
type Phase = 'ready' | 'refreshing' | 'errored';
type RecordFor<K extends Section> = { readonly value?: BotSwitchSections[K]; readonly phase: Phase; readonly revision: number; readonly bytes: number; readonly readAt?: number };
type Records = { [K in Section]?: RecordFor<K> };
export type BotSwitchIdentity = { readonly workspaceId: string; readonly conversationId: string | undefined };

interface SectionRead<K extends Section> {
  readonly current: () => boolean;
  commit(value: BotSwitchSections[K]): boolean;
  fail(code?: string): void;
}

export interface BotSwitchSlot extends BotSwitchIdentity {
  generation(): number;
  readingIdentity(): string;
  path(): string | undefined;
  subscribe(listener: () => void): () => void;
  read<K extends Section>(section: K): RecordFor<K> | undefined;
  recent<K extends Section>(section: K, maxAge: number): BotSwitchSections[K] | undefined;
  expire(section: Section): void;
  bindPath(path: string | undefined): void;
  begin<K extends Section>(section: K): SectionRead<K>;
  clear(): void;
  stats(): number;
}

export const BOT_SWITCH_LIMIT = 4;
export const BOT_TIMELINE_BYTES = 512 * 1024;
const SECTION_BYTES = 128 * 1024;
const encoder = new TextEncoder();
const serializedBytes = (value: unknown) => encoder.encode(JSON.stringify(value)).length;
let nextReadingIdentity = 0;

export function isBotDisplayInvalidation(code: string | undefined) {
  return !!code && [
    'NOT_FOUND', 'WORKSPACE_NOT_FOUND', 'INVALID_WORKSPACE', 'ARCHIVED', 'OUT_OF_SCOPE', 'PERMISSION_DENIED', 'PERMISSION_REVOKED',
    'POLICY_UNAVAILABLE', 'UNSUPPORTED_SCHEMA', 'SCHEMA_UNAVAILABLE', 'COORDINATION_SCHEMA_UNAVAILABLE',
    'MEMORY_ERASURE_PENDING', 'COORDINATION_ERASURE_PENDING', 'MATTER_ERASURE_PENDING', 'MEMORY_REFERENCE_UNAVAILABLE', 'PROJECT_AGENT_DISABLED',
  ].includes(code.toUpperCase());
}

/** One renderer's data-root lifetime. Requests belong to a slot generation, even when its view unmounts. */
export function createBotSwitchViewCache(byConversation = false) {
  const keyOf = ({ workspaceId, conversationId }: BotSwitchIdentity) => byConversation
    ? JSON.stringify([workspaceId, conversationId]) : workspaceId;
  const slots = new Map<string, BotSwitchSlot>();
  const create = (identity: BotSwitchIdentity): BotSwitchSlot => {
    const { workspaceId } = identity;
    let sections: Records = {};
    let revision = 0, generation = 0;
    let path: string | undefined;
    const listeners = new Set<() => void>();
    const notify = () => listeners.forEach(listener => listener());
    const update = <K extends Section>(section: K, record: RecordFor<K>) => {
      sections = { ...sections, [section]: record };
      notify();
    };
    const alive = () => slots.get(keyOf(identity)) === slot;
    const removeGeometry = () => conversationReadingMemory.delete(slot.readingIdentity());
    const clear = () => {
      removeGeometry();
      generation++;
      sections = {};
      notify();
    };
    const slot: BotSwitchSlot = {
      ...identity,
      generation: () => generation,
      readingIdentity: () => JSON.stringify([workspaceId, identity.conversationId, readingOwner, generation]),
      path: () => path,
      subscribe(listener: () => void) { listeners.add(listener); return () => { listeners.delete(listener); }; },
      read<K extends Section>(section: K): RecordFor<K> | undefined { return sections[section]; },
      recent<K extends Section>(section: K, maxAge: number): BotSwitchSections[K] | undefined {
        const record = sections[section];
        return record?.phase === 'ready' && record.readAt !== undefined
          && performance.now() - record.readAt <= maxAge ? record.value : undefined;
      },
      expire(section: Section) {
        const record = sections[section];
        if (record) sections = { ...sections, [section]: { ...record, readAt: undefined } };
      },
      bindPath(next: string | undefined) {
        if (!alive() || !next) return;
        const rebound = path !== undefined && path !== next;
        path = next;
        if (rebound) clear();
      },
      begin<K extends Section>(section: K) {
        const ticket = ++revision;
        const previous = sections[section];
        const current = () => alive() && sections[section]?.revision === ticket;
        if (alive()) {
          update(section, { value: previous?.value, bytes: previous?.bytes ?? 0, revision: ticket, phase: 'refreshing' });
        }
        return {
          current,
          commit(value: BotSwitchSections[K]) {
            if (!current()) return false;
            const bytes = previous?.value === value ? previous.bytes : serializedBytes(value);
            update(section, bytes <= (section === 'timeline' ? BOT_TIMELINE_BYTES : SECTION_BYTES)
              ? { value, bytes, revision: ticket, phase: 'ready', readAt: performance.now() }
              : { bytes: 0, revision: ticket, phase: 'ready' });
            return true;
          },
          fail(code?: string) {
            if (!current()) return;
            if (isBotDisplayInvalidation(code)) { evict(keyOf(identity)); return; }
            update(section, { value: previous?.value, bytes: previous?.bytes ?? 0, revision: ticket, phase: 'errored' });
          },
        };
      },
      clear,
      stats() { return Object.values(sections).reduce((bytes, record) => bytes + record.bytes, 0); },
    };
    const readingOwner = ++nextReadingIdentity;
    return slot;
  };
  function evict(key: string) {
    const slot = slots.get(key);
    if (!slot) return;
    slots.delete(key);
    slot.clear();
  }
  function evictWorkspace(workspaceId: string) {
    if (!byConversation) {
      evict(workspaceId);
      return;
    }
    for (const [key, slot] of [...slots.entries()]) {
      if (slot.workspaceId === workspaceId) evict(key);
    }
  }
  function evictSlot(target: BotSwitchSlot) {
    const key = keyOf(target);
    if (slots.get(key) === target) evict(key);
  }
  return {
    create,
    get: (workspaceId: string) => slots.get(workspaceId),
    lookup(identity: BotSwitchIdentity) {
      const slot = slots.get(keyOf(identity));
      return slot && slot.conversationId === identity.conversationId ? slot : undefined;
    },
    retained: () => [...slots.values()],
    visit(slot: BotSwitchSlot) {
      const key = keyOf(slot);
      const previous = slots.get(key);
      if (previous && previous !== slot) evict(key);
      slots.delete(key);
      slots.set(key, slot);
      while (slots.size > BOT_SWITCH_LIMIT) evict(slots.keys().next().value!);
    },
    evict,
    evictWorkspace,
    evictSlot,
    reset() { for (const key of [...slots.keys()]) evict(key); },
    stats() {
      return [...slots.values()].map(slot => {
        const timeline = slot.read('timeline');
        return { workspaceId: slot.workspaceId, bytes: slot.stats(), timelineBytes: timeline?.bytes ?? 0,
          pages: timeline?.value ? 1 + Number(Boolean(timeline.value.anchor)) : 0 };
      });
    },
  };
}

export const directConversationViewCache = createBotSwitchViewCache(true);

const primaryBotSwitchViewCache = createBotSwitchViewCache();
export const botSwitchViewCache = {
  ...primaryBotSwitchViewCache,
  // Evicting or resetting a workspace MUST also evict all direct-conversation slots
  // for that workspace (ADR 121 §10.1 delete/archive/rebind/downgrade isolation).
  evict(workspaceId: string) {
    primaryBotSwitchViewCache.evict(workspaceId);
    directConversationViewCache.evictWorkspace(workspaceId);
  },
  reset() {
    primaryBotSwitchViewCache.reset();
    directConversationViewCache.reset();
  },
};

/** Drop the anchor before declining an oversized latest page. Never truncate a displayed message. */
export function boundedConversationWindow(window: ConversationWindow): ConversationWindow | undefined {
  const { latest, anchor } = window;
  const newest = { latest };
  if (serializedBytes(newest) > BOT_TIMELINE_BYTES) return undefined;
  if (!anchor || anchor === latest) return newest;
  return serializedBytes(window) <= BOT_TIMELINE_BYTES ? window : newest;
}
