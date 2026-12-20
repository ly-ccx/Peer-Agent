import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { filterBotList, isGlobalBotProfile, type BotListItem, type BotProfile } from '@peer-agent/protocol';
import { useGlobalBotPreferences } from './globalBotPreferences';
import { clientApi } from '../../clientApi';
import { readBotDetails } from './botDetails';
import { botSwitchViewCache, isBotDisplayInvalidation } from './botSwitchViewCache';
import { beginBotSwitchAccessRead } from './botSwitchAccess';
import { createConversationRefresh } from './conversationRefresh';
import { reconcileFacts } from './reconcileFacts';
import {
  applyBotRefresh,
  BOT_LIST_WIDTH_STORAGE_KEY,
  mergeBotSearch,
  readBotListWidth,
  retainSelectedId,
  activeBotConversationId,
  retainProfileReceipts,
  visibleBotList,
} from './botListState';

const LAST_BOT_KEY = 'peer.projectAgent.lastOpenedBot';
// Reserve half of the 150 ms input-to-visible budget for Core search and rendering.
const BOT_SEARCH_DEBOUNCE_MS = 75;

function storedBotSelection(): string | null {
  try { return localStorage.getItem(LAST_BOT_KEY); } catch { return null; }
}

function readStoredWidth(): number {
  try {
    return readBotListWidth(globalThis.localStorage?.getItem(BOT_LIST_WIDTH_STORAGE_KEY));
  } catch {
    return readBotListWidth(null);
  }
}

function writeStoredWidth(value: number) {
  try {
    globalThis.localStorage?.setItem(BOT_LIST_WIDTH_STORAGE_KEY, String(value));
  } catch {
    // 本机偏好写不进去时，这次会话仍用内存里的宽度。
  }
}

export type BotListStatus = 'loading' | 'ready' | 'disabled' | 'error';

export interface BotCreateResult {
  readonly ok: boolean;
  readonly code?: string;
  readonly workspaceId?: string;
}

export function useBotList(active = true, startupFocus = true) {
  const { preferences } = useGlobalBotPreferences();
  const [globalStatus, setGlobalStatus] = useState<'pending' | 'ready' | 'unavailable'>('pending');
  const globalReady = globalStatus === 'ready';
  const restoreStarted = useRef(false);
  const navigated = useRef(false);
  const startupSelectionSettled = useRef(false);
  const activeRef = useRef(active);
  activeRef.current = active;
  const refreshRef = useRef<ReturnType<typeof createConversationRefresh> | null>(null);
  const [catalog, setCatalog] = useState<readonly BotListItem[]>([]);
  const [searchHits, setSearchHits] = useState<{ query: string; items: readonly BotListItem[] } | null>(null);
  const [query, setQuery] = useState('');
  const [needsYouOnly, setNeedsYouOnly] = useState(false);
  const [openedId, setOpenedId] = useState<string | null>(null);
  const [highlightedId, setHighlightedId] = useState<string | null>(null);
  const [sheetOpen, setSheetOpen] = useState(false);
  const [bindingInvalid, setBindingInvalid] = useState(false);
  const [cutover, setCutover] = useState<number>();
  const [status, setStatus] = useState<BotListStatus>('loading');
  const [width, setWidthState] = useState(readStoredWidth);
  const [creating, setCreating] = useState(false);
  const creatingRef = useRef(false);
  const catalogRef = useRef<readonly BotListItem[]>([]);
  const searchHitsRef = useRef<{ query: string; items: readonly BotListItem[] } | null>(null);
  searchHitsRef.current = searchHits;
  const openedRef = useRef(openedId);
  openedRef.current = openedId;

  const replaceCatalog = useCallback((next: readonly BotListItem[], beforeRead?: readonly BotListItem[]) => {
    const projected = beforeRead ? retainProfileReceipts(beforeRead, catalogRef.current, next) : next;
    const sorted = reconcileFacts(catalogRef.current, sortReadyCatalog(projected), row => row.workspaceId);
    for (const slot of botSwitchViewCache.retained()) {
      const current = sorted.find(row => row.workspaceId === slot.workspaceId);
      const previous = catalogRef.current.find(row => row.workspaceId === slot.workspaceId);
      const liveConversationId = current?.logicalConversationId || activeBotConversationId(current?.profile);
      if (!current || (slot.conversationId !== current.profile.agentConversationId && slot.conversationId !== liveConversationId) || (previous?.preview && !current.preview)) {
        botSwitchViewCache.evict(slot.workspaceId);
        readBotDetails.invalidate(slot.workspaceId);
      }
    }
    setOpenedId((current) => retainSelectedId(current, sorted));
    setHighlightedId((current) => retainSelectedId(current, sorted));
    // 思考强度保存后目录会再读一遍。事实没变就不要换列表引用，否则右侧档案会整棵重绘。
    if (catalogRef.current === sorted) return;
    catalogRef.current = sorted;
    setCatalog(sorted);
  }, []);

  const loadedOnce = useRef(false);
  const reloadGeneration = useRef(0);
  const reload = useCallback(async () => {
    const generation = ++reloadGeneration.current;
    loadedOnce.current = false;
    const beforeRead = catalogRef.current;
    let result;
    try {
      result = await clientApi.projectAgentList();
    } catch {
      if (generation === reloadGeneration.current) setStatus('error');
      return;
    }
    if (generation !== reloadGeneration.current) return;
    setBindingInvalid(result.code === 'BINDING_INVALID');
    setCutover(result.code === 'offline_cutover_required' ? result.userVersion : undefined);
    if (!result?.ok) {
      if (isBotDisplayInvalidation(result?.code)) botSwitchViewCache.reset();
      setStatus(result?.code === 'PROJECT_AGENT_DISABLED' ? 'disabled' : 'error');
      return;
    }
    replaceCatalog(result.items ?? [], beforeRead);
    loadedOnce.current = true;
    if (!restoreStarted.current && catalogRef.current.some(row => !isGlobalBotProfile(row.profile))) {
      restoreStarted.current = true;
      const selected = storedBotSelection();
      const restore = (id: string | null | undefined) => {
        if (navigated.current) return;
        const previous = catalogRef.current.find(row => row.workspaceId === id && !isGlobalBotProfile(row.profile));
        if (!previous) return;
        setOpenedId(current => current ?? previous.workspaceId);
        setHighlightedId(current => current ?? previous.workspaceId);
      };
      if (selected && catalogRef.current.some(row => row.workspaceId === selected && !isGlobalBotProfile(row.profile))) restore(selected);
      else void clientApi.workspaceList().then(result =>
        restore(result.workspaces.find(workspace => workspace.path === result.activeWorkspace)?.id)).catch(() => {});
    }
    setStatus('ready');
  }, [replaceCatalog]);

  const updateProfile = useCallback((profile: BotProfile) => {
    readBotDetails.invalidate(profile.workspaceId);
    replaceCatalog(catalogRef.current.map(item => {
      if (item.workspaceId !== profile.workspaceId) return item;
      const activeConversationId = profile.activeConversationId || item.profile.activeConversationId;
      return { ...item, profile: activeConversationId ? { ...profile, activeConversationId } : profile };
    }));
  }, [replaceCatalog]);

  const refreshIds = useCallback(async (workspaceIds: readonly string[]) => {
    if (workspaceIds.length === 0) {
      await reload();
      if (openedRef.current) await readBotDetails(openedRef.current);
      return;
    }
    const beforeRead = catalogRef.current;
    const generation = reloadGeneration.current;
    // Fetch updated bot details concurrently in bounded batches instead of serial N+1 awaits.
    const results = await Promise.all(
      workspaceIds.map(async (workspaceId) => ({ workspaceId, result: await readBotDetails(workspaceId) })),
    );
    const updates = [];
    for (const { workspaceId, result } of results) {
      if (result?.ok && result.item) updates.push({ workspaceId, item: result.item });
      else if (result?.code === 'ARCHIVED' || result?.code === 'NOT_FOUND') updates.push({ workspaceId, item: null });
    }
    if (generation !== reloadGeneration.current || updates.length === 0) return;
    const removed = new Set(updates.filter(update => !update.item).map(update => update.workspaceId));
    if (removed.size > 0) {
      setSearchHits(current => current
        ? { ...current, items: current.items.filter(item => !removed.has(item.workspaceId)) }
        : null);
    }
    replaceCatalog(applyBotRefresh(catalogRef.current, updates), beforeRead);
  }, [reload, replaceCatalog]);

  useEffect(() => {
    const pending = new Set<string>();
    let all = true;
    const refresh = createConversationRefresh(async () => {
      const ids = all || !loadedOnce.current ? [] : [...pending];
      pending.clear();
      // Events during the read belong to the next batch.
      all = false;
      try {
        await refreshIds(ids);
        all ||= !loadedOnce.current;
      } catch {
        all = true;
        setStatus('error');
      }
    }, { delayMs: 80, active: activeRef.current });
    refreshRef.current = refresh;
    const onChange = (event: { workspaceIds?: readonly string[] }) => {
      const ids = event?.workspaceIds ?? [];
      if (ids.length) {
        for (const workspaceId of ids) {
          readBotDetails.invalidate(workspaceId);
          pending.add(workspaceId);
        }
      } else {
        for (const slot of botSwitchViewCache.retained()) readBotDetails.invalidate(slot.workspaceId);
        all = true;
      }
      void refresh.request();
    };
    const offChanged = clientApi.onProjectAgentChanged(event => {
      const ids = event?.workspaceIds ?? [];
      for (const slot of botSwitchViewCache.retained()) {
        if (ids.length && !ids.includes(slot.workspaceId)) continue;
        // The Main watcher also raises memoryPolicyChanged on routine settings
        // writes. Revalidate the scope and evict on a confirmed denial or erasure.
        if (slot.workspaceId !== openedRef.current && slot.read('access')?.value && slot.read('access')?.phase !== 'refreshing') {
          // Inactive views have no access control mounted. A scope notification
          // still needs a fresh policy before a revoked slot can be reused.
          const access = beginBotSwitchAccessRead(slot);
          void clientApi.projectAgentReadAccessPolicy({ workspaceId: slot.workspaceId }).then(access.commit, access.fail);
        }
      }
      onChange(event);
    });
    const offDeletion = clientApi.onConversationsChanged?.(event => {
      if (event.changeType !== 'deleted') return;
      const item = catalogRef.current.find(row => row.profile.agentConversationId === event.conversationId || row.profile.activeConversationId === event.conversationId);
      if (!item) return;
      botSwitchViewCache.evict(item.workspaceId);
      readBotDetails.invalidate(item.workspaceId);
    });
    // 新消息只发 conversation-changed。预览和未读靠同一条局部刷新跟上。
    const offConversation = clientApi.onProjectAgentConversationChanged(onChange);
    void refresh.request();
    return () => {
      refreshRef.current = null;
      refresh.stop();
      offChanged?.();
      offConversation?.();
      offDeletion?.();
    };
  }, [refreshIds]);

  useEffect(() => { refreshRef.current?.setActive(active); }, [active]);

  const preferencesReady = Boolean(preferences);
  useEffect(() => {
    if (!active || !preferencesReady || globalReady) return;
    let closed = false;
    void clientApi.projectAgentEnsureGlobal().then(async result => {
      if (closed) return;
      if (!result.ok) {
        setGlobalStatus('unavailable');
        return;
      }
      await reload();
      if (!closed) setGlobalStatus('ready');
    }).catch(() => { if (!closed) setGlobalStatus('unavailable'); });
    return () => { closed = true; };
  }, [active, preferencesReady, globalReady, reload]);

  useEffect(() => {
    if (!startupFocus) startupSelectionSettled.current = true;
    if (!active || !globalReady || status !== 'ready' || !preferences || startupSelectionSettled.current) return;
    startupSelectionSettled.current = true;
    if (navigated.current || openedRef.current || !preferences.visible) return;
    if (catalog.some(row => !isGlobalBotProfile(row.profile))) return;
    const global = catalog.find(row => isGlobalBotProfile(row.profile));
    if (global) {
      setOpenedId(global.workspaceId);
      setHighlightedId(global.workspaceId);
    }
  }, [active, globalReady, status, preferences, catalog, startupFocus]);

  useEffect(() => {
    if (!active) return;
    const text = query.trim();
    if (!text) {
      setSearchHits(null);
      return undefined;
    }
    let cancelled = false;
    // Debounce remote Rust search so rapid typing filters the local catalog immediately without saturating the RPC lane.
    const timer = setTimeout(() => {
      void clientApi.projectAgentSearch({ query: text }).then((result) => {
        if (cancelled) return;
        if (!result?.ok) return;
        const serverItems = result.items ?? [];
        const missing = serverItems.filter(
          item => !catalogRef.current.some(existing => existing.workspaceId === item.workspaceId),
        );
        if (missing.length > 0) {
          replaceCatalog(applyBotRefresh(
            catalogRef.current,
            missing.map(item => ({ workspaceId: item.workspaceId, item })),
          ));
        }
        setSearchHits({ query: text, items: mergeBotSearch(catalogRef.current, serverItems, result.hits ?? []) });
      }).catch(() => {});
    }, BOT_SEARCH_DEBOUNCE_MS);
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [query, catalog, active, replaceCatalog]);

  const trimmedQuery = query.trim();
  const searched = trimmedQuery
    ? (searchHits?.query === trimmedQuery ? searchHits.items : filterBotList(catalog, { query: trimmedQuery }))
    : catalog;
  const visible = useMemo(() => {
    const items = visibleBotList(searched, { needsYouOnly })
      .filter(row => preferences?.visible || !isGlobalBotProfile(row.profile));
    const pinned = preferences?.pinned ? items.find(row => isGlobalBotProfile(row.profile)) : undefined;
    return pinned ? [pinned, ...items.filter(row => row !== pinned)] : items;
  }, [searched, needsYouOnly, preferences]);
  const pinnedId = preferences?.pinned && isGlobalBotProfile(visible[0]?.profile) ? visible[0]?.workspaceId : undefined;
  const projectCount = catalog.filter(row => !isGlobalBotProfile(row.profile)).length;

  const setWidth = useCallback((next: number) => {
    setWidthState(next);
    writeStoredWidth(next);
  }, []);

  const openBot = useCallback((workspaceId: string) => {
    navigated.current = true;
    try { localStorage.setItem(LAST_BOT_KEY, workspaceId); } catch { /* Selection still works in memory. */ }
    if (!catalogRef.current.some(item => item.workspaceId === workspaceId)) {
      const matched = searchHitsRef.current?.items.find(item => item.workspaceId === workspaceId);
      if (matched) {
        replaceCatalog(applyBotRefresh(catalogRef.current, [{ workspaceId, item: matched }]));
      }
      void refreshIds([workspaceId]);
    }
    setOpenedId(workspaceId);
    setHighlightedId(workspaceId);
  }, [refreshIds, replaceCatalog]);

  const finishCreate = useCallback(async (result: { ok?: boolean; code?: string; workspaceId?: string }): Promise<BotCreateResult> => {
    if (result?.code === 'CANCELLED') return { ok: false, code: 'CANCELLED' };
    if (!result?.ok || !result.workspaceId) return { ok: false, code: result?.code || 'FAILED' };
    setQuery('');
    setNeedsYouOnly(false);
    setSheetOpen(false);
    openBot(result.workspaceId);
    try {
      await reload();
    } catch {
      setStatus('error');
    }
    return { ok: true, workspaceId: result.workspaceId };
  }, [openBot, reload]);

  const createBind = useCallback(async (): Promise<BotCreateResult> => {
    if (creatingRef.current) return { ok: false, code: 'BUSY' };
    creatingRef.current = true; setCreating(true);
    try {
      return await finishCreate(await clientApi.projectAgentCreate({ kind: 'bind' }));
    } catch {
      return { ok: false, code: 'UNCONFIRMED' };
    } finally {
      creatingRef.current = false; setCreating(false);
    }
  }, [finishCreate]);

  const createManaged = useCallback(async (name: string): Promise<BotCreateResult> => {
    if (creatingRef.current) return { ok: false, code: 'BUSY' };
    creatingRef.current = true; setCreating(true);
    try {
      return await finishCreate(await clientApi.projectAgentCreate({ kind: 'managed', name }));
    } catch {
      return { ok: false, code: 'UNCONFIRMED' };
    } finally {
      creatingRef.current = false; setCreating(false);
    }
  }, [finishCreate]);

  return {
    reload,
    status, cutover, bindingInvalid,
    catalog,
    visible,
    pinnedId,
    projectCount,
    available: catalog.filter(row => preferences?.visible || !isGlobalBotProfile(row.profile)),
    globalReady,
    globalUnavailable: globalStatus === 'unavailable',
    query,
    setQuery,
    needsYouOnly,
    setNeedsYouOnly,
    openedId,
    highlightedId,
    setHighlightedId,
    openBot,
    sheetOpen,
    setSheetOpen,
    width,
    setWidth,
    creating,
    createBind,
    createManaged,
    updateProfile,
    searching: query.trim().length > 0,
  };
}

function sortReadyCatalog(items: readonly BotListItem[]): BotListItem[] {
  return visibleBotList(items);
}
