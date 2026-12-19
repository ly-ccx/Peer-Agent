import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { replyRowContains, type BotConversationViewRow } from '../state/botReplyContinuity';
import { conversationRowKey, conversationOffsets, conversationRowAt, conversationViewport, conversationRenderWindow, restoreConversationOffset, includeFocusedConversationRow, hasConversationScrollBelow } from '../state/conversationWindow';
import { conversationReadingMemory, type ReadingAnchor } from '../state/conversationReadingMemory';
import { resolveThreadFollowAfterScroll } from '../../chat/state/threadScrollPolicy';
import { createStreamingScrollScheduler } from '../../chat/state/streamingScrollScheduler';
import { isImeKey } from '../../chat/state/compositionGuard';
export { conversationRowKey } from '../state/conversationWindow';

type Direction = 'up' | 'down' | 'unknown';
const sourceId = (row: BotConversationViewRow | undefined) => row?.type === 'reply'
  ? row.messages[0]?.id ?? row.activity?.replyTo[0] : row?.type === 'message' ? row.message.id : undefined;
const isVisibleScroller = (node: HTMLDivElement | null): node is HTMLDivElement =>
  node !== null && node.isConnected !== false && node.clientWidth > 0 && node.clientHeight > 0;

/** Geometry/reading only. Navigation memory is bounded and never persists conversation facts. */
export function useConversationWindow(rows: readonly BotConversationViewRow[], highlightedId: string | null, highlightRequestId: number, followRequestId = 0,
  options: { identity: string; ready: boolean; hasOlder: boolean; detached?: boolean; historyRevision?: number; preserveMessageId?: string | null;
    onLoadNewer?: () => Promise<void>;
    rememberReading?: (anchorId?: string) => void; canRememberReading?: () => boolean; onFollowLatest?: () => void; locateMessage: (id: string, pages: number, active: () => boolean) => Promise<boolean> }) {
  const initial = useRef(conversationReadingMemory.read(options.identity));
  const firstFrame = useRef(Boolean(initial.current?.viewportHeight));
  useEffect(() => {
    if (!firstFrame.current) return;
    const frame = window.requestAnimationFrame(() => { firstFrame.current = false; });
    return () => window.cancelAnimationFrame(frame);
  }, []);
  const scrollerRef = useRef<HTMLDivElement>(null), originRef = useRef<HTMLDivElement>(null), tailRef = useRef<HTMLDivElement>(null);
  const heights = useRef(new Map(initial.current?.heights)), tailHeight = useRef(0);
  const pinned = useRef(!highlightedId && (initial.current?.following ?? true));
  const reading = useRef<ReadingAnchor | null>(highlightedId ? null : initial.current?.anchor ?? null);
  const heldPreserve = useRef<string | null>(null);
  // Close must not apply the offset model. A drawer dismiss changes the thread
  // height, and that later commit would scroll a still-mounted details button away.
  const preserveScroll = useRef(false);
  const resizePoint = useRef<{ row: HTMLElement; element: HTMLElement; delta: number } | null>(null);
  const measuredWidth = useRef(initial.current?.viewportWidth ?? 0);
  const hidden = useRef(false);
  const lastTop = useRef(initial.current?.top ?? 0);
  const pendingRestore = useRef<ReadingAnchor | null>(!pinned.current ? reading.current : null);
  const located = useRef<string | null>(null), locatedEstimated = useRef<string | null>(null), restoration = useRef(0), navigationEpoch = useRef(0);
  const gesture = useRef<{ active: boolean; direction: Direction }>({ active: false, direction: 'unknown' });
  const gestureTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined), touchY = useRef<number | null>(null);
  const [revision, setRevision] = useState(0);
  const referenceRequest = useRef(0);
  const latest = useRef(options); latest.current = options;
  const previousKeys = useRef<readonly string[]>([]);
  const nextKeys = useMemo(() => rows.map(conversationRowKey), [rows]);
  if (nextKeys.length !== previousKeys.current.length || nextKeys.some((key, index) => key !== previousKeys.current[index])) previousKeys.current = nextKeys;
  const keys = previousKeys.current;
  const offsets = useMemo(() => conversationOffsets(keys, heights.current), [keys, revision]);
  const [top, setTop] = useState(() => reading.current
    ? restoreConversationOffset(keys, offsets, reading.current, initial.current?.origin) ?? initial.current?.top ?? 0
    : initial.current?.top ?? 0);
  const [height, setHeight] = useState(initial.current?.viewportHeight ?? 0);
  const [canScrollDown, setCanScrollDown] = useState(false);
  const [following, setFollowing] = useState(pinned.current), [restoreStatus, setRestoreStatus] = useState<'none' | 'loading' | 'more' | 'missing'>('none');
  const [referenceStatus, setReferenceStatus] = useState<'none' | 'loading' | 'missing'>('none');
  const origin = () => {
    const node = scrollerRef.current, marker = originRef.current;
    return node && marker ? marker.getBoundingClientRect().top - node.getBoundingClientRect().top + node.scrollTop : initial.current?.origin ?? 0;
  };
  const [originOffset, setOriginOffset] = useState(initial.current?.origin ?? 0);
  const viewportTop = top - originOffset;
  // Open details anchors that reply once. Later geometry, including the close
  // itself, leaves a wheeled position alone: closing must not scroll the reply
  // out from under the button that still has to take focus.
  const preserveId = options.preserveMessageId ?? null;
  if (preserveId) {
    preserveScroll.current = false;
    if (preserveId !== heldPreserve.current) {
      const index = rows.findIndex(row => replyRowContains(row, preserveId));
      const key = index >= 0 ? keys[index] : undefined;
      if (key) {
        heldPreserve.current = preserveId;
        if (reading.current?.key !== key) {
          pinned.current = false;
          reading.current = { key, messageId: preserveId, delta: 24 };
          const nextTop = restoreConversationOffset(keys, offsets, reading.current, originOffset);
          if (nextTop !== null && Math.abs(top - nextTop) >= 0.5) setTop(nextTop);
          if (following) setFollowing(false);
        }
      }
    }
  } else if (heldPreserve.current) {
    const id = heldPreserve.current;
    heldPreserve.current = null;
    const index = rows.findIndex(row => replyRowContains(row, id));
    const key = index >= 0 ? keys[index] : undefined;
    const button = key && typeof document !== 'undefined'
      ? document.getElementById(`bot-msg-${id}`)?.closest('.bot-reply, .bot-system')
        ?.querySelector<HTMLElement>('.bot-message-action-details, .bot-trace-inline, .bot-reply-thread-bar, .bot-reply-context > button, .bot-recovery-history-body > button')
      : null;
    // The close layout restores the current anchor. A mounted details button
    // has to stay mounted until focus returns, so this commit must not scroll.
    if (key && button?.isConnected) {
      const scroller = scrollerRef.current;
      const row = button.closest<HTMLElement>('[data-conversation-row]');
      const viewportTop = scroller?.getBoundingClientRect().top ?? 0;
      const delta = row ? row.getBoundingClientRect().top - viewportTop
        : (reading.current?.key === key ? reading.current.delta : 0);
      pinned.current = false;
      pendingRestore.current = null;
      reading.current = { key, messageId: id, delta };
      if (row && scroller) resizePoint.current = { row, element: button, delta: button.getBoundingClientRect().top - viewportTop };
      preserveScroll.current = true;
      if (following) setFollowing(false);
    }
  }
  const renderWindow = useMemo(() => conversationRenderWindow(rows), [rows]);
  // A saved viewport already has measured visible rows. A small overscan
  // preserves those pixels while limiting the mounted work on a return visit.
  const geometric = conversationViewport(offsets, Math.max(0, viewportTop), height,
    firstFrame.current ? { overscan: 1, minRows: 6, virtualizeAfter: 12 } : renderWindow);
  const focusedRow = typeof document === 'undefined' || typeof Element === 'undefined' || !(document.activeElement instanceof Element)
    ? null : document.activeElement.closest<HTMLElement>('[data-conversation-row]');
  const view = includeFocusedConversationRow(geometric, keys, offsets, focusedRow?.dataset.conversationRow);
  const updateTop = (value: number) => {
    lastTop.current = value;
    setTop(current => Math.abs(current - value) < 0.5 ? current : value);
  };
  const measureScrollRange = (node: HTMLDivElement | null) => {
    setCanScrollDown(isVisibleScroller(node) && hasConversationScrollBelow(node));
  };
  const persist = () => {
    if (!latest.current.ready || !keys.length || pendingRestore.current || latest.current.canRememberReading?.() === false) return;
    const node = scrollerRef.current;
    const center = reading.current ? keys.indexOf(reading.current.key) : keys.length - 1;
    const measured = [...new Set([...keys.slice(Math.max(0, center - 60), center + 80), ...keys.slice(-20)])]
      .flatMap(key => heights.current.has(key) ? [[key, heights.current.get(key)!] as const] : []);
    conversationReadingMemory.save(options.identity, { following: pinned.current, anchor: reading.current,
      top: isVisibleScroller(node) ? node.scrollTop : lastTop.current, viewportHeight: height,
      viewportWidth: measuredWidth.current, origin: origin(), heights: measured });
    latest.current.rememberReading?.(pinned.current ? undefined : reading.current?.messageId);
  };
  const saveOnLeave = useRef(persist); saveOnLeave.current = persist;
  useLayoutEffect(() => () => saveOnLeave.current(), [options.identity]);
  const remember = () => {
    const node = scrollerRef.current;
    if (!isVisibleScroller(node) || !keys.length) return;
    const viewportTop = node.getBoundingClientRect().top;
    const candidate = [...node.querySelectorAll<HTMLElement>('[data-conversation-row]')].find(row => row.getBoundingClientRect().bottom > viewportTop);
    const visible = candidate && candidate.getBoundingClientRect().top < viewportTop + node.clientHeight ? candidate : undefined;
    const index = visible ? keys.indexOf(visible.dataset.conversationRow!) : conversationRowAt(offsets, Math.max(0, node.scrollTop - origin()));
    if (index < 0 || !keys[index]) return;
    reading.current = { key: keys[index]!, delta: visible ? visible.getBoundingClientRect().top - viewportTop : origin() + offsets[index]! - node.scrollTop,
      messageId: sourceId(rows[index]) ?? sourceId(rows[index + 1]) };
    const blocks = visible?.querySelectorAll?.<HTMLElement>('p, li, pre, h1, h2, h3, h4, table') ?? [];
    const point = [...blocks].find(block => {
      const rect = block.getBoundingClientRect();
      return rect.bottom > viewportTop && rect.top < viewportTop + node.clientHeight;
    }) ?? visible;
    resizePoint.current = visible && point ? { row: visible, element: point, delta: point.getBoundingClientRect().top - viewportTop } : null;
  };
  const cancelRestore = () => { preserveScroll.current = false; resizePoint.current = null; pendingRestore.current = null; restoration.current++; setRestoreStatus('none'); };
  const followLatest = () => {
    navigationEpoch.current++;
    referenceRequest.current++; setReferenceStatus('none');
    located.current = highlightedId ? `${highlightRequestId}:${highlightedId}` : null;
    locatedEstimated.current = null;
    cancelRestore(); gesture.current.active = false; clearTimeout(gestureTimer.current);
    pinned.current = true; reading.current = null; setFollowing(true);
    latest.current.onFollowLatest?.();
    const node = scrollerRef.current;
    if (isVisibleScroller(node)) { node.scrollTop = node.scrollHeight; updateTop(node.scrollTop); }
    else if (node) hidden.current = true;
    measureScrollRange(node);
    persist();
  };
  const schedulerCallbacks = useRef({ follow: () => {}, refresh: () => {}, readGesture: () => {} });
  schedulerCallbacks.current = {
    follow: () => {
      const node = scrollerRef.current;
      if (!pinned.current || !node) return;
      if (!isVisibleScroller(node)) { hidden.current = true; return; }
      node.scrollTop = node.scrollHeight; updateTop(node.scrollTop);
      measureScrollRange(node);
    },
    refresh: () => {
      const node = scrollerRef.current;
      if (!node) return;
      if (!isVisibleScroller(node)) { hidden.current = true; return; }
      updateTop(node.scrollTop);
    },
    readGesture: () => {
      const node = scrollerRef.current;
      if (!isVisibleScroller(node)) return;
      if (!pinned.current && !pendingRestore.current && gesture.current.active) {
        remember(); updateTop(node.scrollTop); persist();
      }
    },
  };
  const scheduler = useRef<ReturnType<typeof createStreamingScrollScheduler> | null>(null);
  const followFrame = useRef<number | null>(null);
  const requestFollow = () => {
    scheduler.current?.scheduleFollow();
    // The leading commit can see the loading shell before another commit changes
    // its geometry in the same frame. Reconcile once after the scheduler resets,
    // using current ownership; reading gestures must never resume following.
    if (followFrame.current === null) followFrame.current = window.requestAnimationFrame(() => {
      followFrame.current = null;
      if (pinned.current) scheduler.current?.scheduleFollow();
    });
  };
  const locateHighlighted = (node: HTMLDivElement, currentOffsets = offsets) => {
    if (!highlightedId) { located.current = null; locatedEstimated.current = null; return false; }
    const request = `${highlightRequestId}:${highlightedId}`;
    if (located.current === request) return false;
    const index = rows.findIndex(row => replyRowContains(row, highlightedId));
    cancelRestore(); pinned.current = false; setFollowing(false);
    if (index < 0) return false;
    located.current = request;
    const key = keys[index]!;
    const measured = heights.current.get(key);
    locatedEstimated.current = measured === undefined ? request : null;
    reading.current = { key, messageId: sourceId(rows[index]), delta: Math.max(0, (node.clientHeight - (measured ?? 72)) / 2) };
    node.scrollTop = restoreConversationOffset(keys, currentOffsets, reading.current, origin())!;
    updateTop(node.scrollTop); persist();
    return true;
  };
  const reconcilePosition = (node: HTMLDivElement, currentOffsets = offsets, forceFollow = false) => {
    if (pinned.current) {
      if (forceFollow) node.scrollTop = node.scrollHeight;
      requestFollow();
    } else if (reading.current && preserveScroll.current && !pendingRestore.current) {
      return;
    } else if (reading.current) {
      const anchor = pendingRestore.current ?? reading.current;
      if (!keys.includes(anchor.key) && anchor.messageId) {
        const match = rows.findIndex(row => replyRowContains(row, anchor.messageId));
        if (match >= 0) reading.current = { ...anchor, key: keys[match]! };
      }
      const target = restoreConversationOffset(keys, currentOffsets, reading.current, origin());
      if (target !== null) { node.scrollTop = target; pendingRestore.current = null; setRestoreStatus('none'); }
    }
    if (!pinned.current && !pendingRestore.current && (!resizePoint.current || resizePoint.current.element.isConnected === false
      || resizePoint.current.row.dataset.conversationRow !== reading.current?.key)) remember();
    updateTop(node.scrollTop); persist();
  };
  const revealCallbacks = useRef((_node: HTMLDivElement, _heightsChanged: boolean, _restoredByReflow: boolean) => {});
  revealCallbacks.current = (node, heightsChanged, restoredByReflow) => {
    const currentOffsets = heightsChanged ? conversationOffsets(keys, heights.current) : offsets;
    if (locateHighlighted(node, currentOffsets)) return;
    if (restoredByReflow) { persist(); return; }
    reconcilePosition(node, currentOffsets, true);
  };
  useLayoutEffect(() => {
    const node = scrollerRef.current;
    // Read the applied native position before delayed delegated scroll handlers.
    // Only a previously acknowledged gesture can admit this reading anchor.
    const capture = () => schedulerCallbacks.current.readGesture();
    node?.addEventListener('scroll', capture, { capture: true, passive: true });
    scheduler.current = createStreamingScrollScheduler({ scheduler: { request: callback => window.requestAnimationFrame(callback), cancel: frameId => window.cancelAnimationFrame(frameId) },
      follow: () => schedulerCallbacks.current.follow(), refresh: () => schedulerCallbacks.current.refresh() });
    return () => {
      node?.removeEventListener('scroll', capture, true);
      if (followFrame.current !== null) window.cancelAnimationFrame(followFrame.current);
      followFrame.current = null; scheduler.current?.cancel(); scheduler.current = null;
    };
  }, []);
  useEffect(() => () => {
    clearTimeout(gestureTimer.current);
    restoration.current++; referenceRequest.current++;
  }, []);
  const previousFollow = useRef(followRequestId);
  useLayoutEffect(() => {
    if (previousFollow.current === followRequestId) return;
    previousFollow.current = followRequestId; followLatest();
  }, [followRequestId]);

  const previousHistory = useRef(options.historyRevision);
  useLayoutEffect(() => {
    if (previousHistory.current === options.historyRevision) return;
    previousHistory.current = options.historyRevision;
    if (!pinned.current && reading.current) {
      resizePoint.current = null;
      restoration.current++;
      pendingRestore.current = reading.current;
      setRestoreStatus('none');
    }
  }, [options.historyRevision]);

  useLayoutEffect(() => {
    const node = scrollerRef.current;
    if (!node) return;
    if (!isVisibleScroller(node)) { hidden.current = true; return; }
    const wasHidden = hidden.current;
    hidden.current = false;
    if (wasHidden && locateHighlighted(node)) return;
    if (highlightedId && !gesture.current.active && locatedEstimated.current === `${highlightRequestId}:${highlightedId}`) {
      const index = rows.findIndex(row => replyRowContains(row, highlightedId));
      const key = index >= 0 ? keys[index] : undefined;
      const measured = key ? heights.current.get(key) : undefined;
      if (key && measured !== undefined) {
        locatedEstimated.current = null;
        reading.current = { key, messageId: sourceId(rows[index]), delta: Math.max(0, (node.clientHeight - measured) / 2) };
      }
    }
    reconcilePosition(node, offsets, wasHidden);
  }, [keys, offsets, height, options.historyRevision, options.preserveMessageId, rows]);

  useLayoutEffect(() => {
    measureScrollRange(scrollerRef.current);
  }, [rows, height, view.start, view.end, view.before, view.after, options.hasOlder, options.detached, options.preserveMessageId]);

  const rowObserverRef = useRef<ResizeObserver | null>(null);
  const observedTargetsRef = useRef<Set<Element>>(new Set());

  useLayoutEffect(() => {
    const node = scrollerRef.current;
    if (!node) return;
    const measure = (entries?: readonly ResizeObserverEntry[]) => {
      if (!isVisibleScroller(node)) { hidden.current = true; measureScrollRange(node); return; }
      const wasHidden = hidden.current;
      hidden.current = false;
      const width = node.clientWidth;
      const widthChanged = typeof width === 'number' && width > 0 && measuredWidth.current > 0 && width !== measuredWidth.current;
      if (typeof width === 'number' && width > 0) measuredWidth.current = width;
      const point = resizePoint.current;
      const anchor = reading.current;
      let restoredByReflow = false;
      // Keep the visible paragraph stable through line wrapping. This only
      // reconciles reading geometry; it never resumes following or wins a gesture.
      if (widthChanged && !pinned.current && !pendingRestore.current && !gesture.current.active && point && anchor
        && point.row.isConnected !== false && point.element.isConnected !== false && point.row.dataset.conversationRow === anchor.key) {
        const viewportTop = node.getBoundingClientRect().top;
        node.scrollTop += point.element.getBoundingClientRect().top - viewportTop - point.delta;
        reading.current = { ...anchor, delta: point.row.getBoundingClientRect().top - viewportTop };
        updateTop(node.scrollTop);
        restoredByReflow = true;
      }
      const height = node.clientHeight;
      const offset = origin();
      setHeight(current => current === height ? current : height);
      setOriginOffset(current => Math.abs(current - offset) < 0.5 ? current : offset);
      const tailNode = tailRef.current;
      let changed = false;
      const applyTail = (measured: number) => {
        if (Math.abs(tailHeight.current - measured) > 0.5) {
          tailHeight.current = measured;
          changed = true;
        }
      };
      const applyRow = (key: string, measured: number) => {
        if (measured > 0 && Math.abs((heights.current.get(key) ?? -1) - measured) > 0.5) {
          heights.current.set(key, measured);
          changed = true;
        }
      };
      if (entries && entries.length > 0) {
        for (const entry of entries) {
          const block = entry.borderBoxSize?.[0]?.blockSize;
          const measured = typeof block === 'number' ? block : entry.contentRect?.height ?? 0;
          if (tailNode && entry.target === tailNode) {
            applyTail(measured);
            continue;
          }
          const key = (entry.target as HTMLElement | null)?.dataset?.conversationRow;
          if (key) applyRow(key, measured);
        }
      } else {
        if (tailNode) applyTail(tailNode.getBoundingClientRect().height);
        for (const row of node.querySelectorAll<HTMLElement>('[data-conversation-row]')) {
          applyRow(row.dataset.conversationRow!, row.getBoundingClientRect().height);
        }
      }
      if (changed) setRevision(value => value + 1);
      if (wasHidden) revealCallbacks.current(node, changed, restoredByReflow);
      measureScrollRange(node);
    };
    measure();
    let measureFrame: number | null = null;
    let queued: ResizeObserverEntry[] = [];
    let measureAll = false;
    const scheduleMeasure = (entries?: readonly ResizeObserverEntry[]) => {
      if (entries && entries.length > 0) queued.push(...entries);
      else measureAll = true;
      if (measureFrame !== null) return;
      measureFrame = window.requestAnimationFrame(() => {
        measureFrame = null;
        const batch = queued;
        const full = measureAll;
        queued = [];
        measureAll = false;
        measure(full || batch.length === 0 ? undefined : batch);
      });
    };
    const observer = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver((entries) => scheduleMeasure(entries));
    rowObserverRef.current = observer;
    observedTargetsRef.current = new Set();
    observer?.observe(node);
    const scheduleFullMeasure = () => scheduleMeasure();
    node.addEventListener('load', scheduleFullMeasure, true); window.addEventListener('resize', scheduleFullMeasure);
    return () => {
      observer?.disconnect();
      rowObserverRef.current = null;
      observedTargetsRef.current.clear();
      if (measureFrame !== null) window.cancelAnimationFrame(measureFrame);
      node.removeEventListener('load', scheduleFullMeasure, true);
      window.removeEventListener('resize', scheduleFullMeasure);
    };
  }, []);

  // Incrementally sync observed rows when the visible window shifts instead of tearing down
  // the ResizeObserver and calling getBoundingClientRect() on every row.
  useLayoutEffect(() => {
    const node = scrollerRef.current;
    const observer = rowObserverRef.current;
    if (!node || !observer) return;
    const nextTargets = new Set<Element>();
    const tailNode = tailRef.current;
    if (tailNode) nextTargets.add(tailNode);
    const olderControl = originRef.current?.previousElementSibling;
    if (olderControl) nextTargets.add(olderControl);
    const rowNodes = node.querySelectorAll<HTMLElement>('[data-conversation-row]');
    for (let i = 0; i < rowNodes.length; i += 1) nextTargets.add(rowNodes[i]!);
    const currentTargets = observedTargetsRef.current;
    currentTargets.forEach((target) => {
      if (!nextTargets.has(target)) {
        observer.unobserve?.(target);
        currentTargets.delete(target);
      }
    });
    nextTargets.forEach((target) => {
      if (!currentTargets.has(target)) {
        const isBorderBox = target === tailNode || Boolean((target as HTMLElement).dataset?.conversationRow);
        observer.observe(target, isBorderBox ? { box: 'border-box' } : undefined);
        currentTargets.add(target);
      }
    });
  }, [keys, view.start, view.end, options.hasOlder]);

  const restoreReading = async () => {
    const anchor = pendingRestore.current;
    if (!anchor?.messageId || restoreStatus === 'loading') { if (anchor && !anchor.messageId) setRestoreStatus('missing'); return; }
    const ticket = ++restoration.current; setRestoreStatus('loading');
    const found = await latest.current.locateMessage(anchor.messageId, 4, () => restoration.current === ticket && pendingRestore.current === anchor);
    if (restoration.current !== ticket || !pendingRestore.current) return;
    if (found) setRestoreStatus('none');
    else setRestoreStatus(latest.current.hasOlder ? 'more' : 'missing');
  };
  useEffect(() => {
    if (options.ready && pendingRestore.current && restoreStatus === 'none' && !highlightedId) void restoreReading();
  }, [options.ready, keys, highlightedId, options.historyRevision]);
  const locateReference = async () => {
    if (!highlightedId || !latest.current.ready) return;
    const ticket = ++referenceRequest.current, intent = navigationEpoch.current;
    located.current = null;
    locatedEstimated.current = null;
    setReferenceStatus('loading');
    const active = () => ticket === referenceRequest.current && intent === navigationEpoch.current;
    try {
      const found = await latest.current.locateMessage(highlightedId, 4, active);
      if (active()) setReferenceStatus(found ? 'none' : 'missing');
    } catch { if (active()) setReferenceStatus('missing'); }
  };
  useEffect(() => {
    if (highlightedId && options.ready) void locateReference();
    else setReferenceStatus('none');
    return () => { referenceRequest.current++; };
  }, [highlightedId, highlightRequestId, options.ready]);
  useLayoutEffect(() => {
    if (!highlightedId) { located.current = null; locatedEstimated.current = null; return; }
    const request = `${highlightRequestId}:${highlightedId}`;
    if (located.current === request) return;
    const node = scrollerRef.current;
    if (!node) return;
    if (!isVisibleScroller(node)) { hidden.current = true; cancelRestore(); pinned.current = false; setFollowing(false); return; }
    locateHighlighted(node);
  }, [highlightedId, highlightRequestId, keys, offsets, referenceStatus]);

  const loadingNewer = useRef(false);
  const continueReading = () => {
    const node = scrollerRef.current;
    const { ready, detached, onLoadNewer } = latest.current;
    if (!ready || !detached || !onLoadNewer || loadingNewer.current || pendingRestore.current
      || !gesture.current.active || gesture.current.direction !== 'down' || !isVisibleScroller(node)
      || node.scrollHeight - node.scrollTop - node.clientHeight > 80) return;
    loadingNewer.current = true;
    void onLoadNewer().finally(() => { loadingNewer.current = false; });
  };
  const userGesture = (direction: Direction) => {
    navigationEpoch.current++;
    referenceRequest.current++; setReferenceStatus('none');
    located.current = highlightedId ? `${highlightRequestId}:${highlightedId}` : null;
    locatedEstimated.current = null;
    cancelRestore(); gesture.current = { active: true, direction };
    clearTimeout(gestureTimer.current);
    gestureTimer.current = setTimeout(() => { gesture.current.active = false; }, 120);
    // Already at the end of a restored slice, a wheel produces no scroll event.
    if (direction === 'down') continueReading();
    else { pinned.current = false; setFollowing(false); remember(); persist(); }
  };
  return { scrollerRef, originRef, tailRef, view, visibleRows: rows.slice(view.start, view.end), rowBlockSize: (key: string) => heights.current.get(key) ?? 72, following, canScrollDown, followLatest, restoreStatus, restoreReading, referenceStatus, locateReference, navigationEpoch: navigationEpoch.current,
    onWheel: (event: React.WheelEvent<HTMLElement>) => { if (event.deltaY) userGesture(event.deltaY < 0 ? 'up' : 'down'); },
    onTouchStart: (event: React.TouchEvent<HTMLElement>) => { touchY.current = event.touches[0]?.clientY ?? null; userGesture('unknown'); },
    onTouchMove: (event: React.TouchEvent<HTMLElement>) => { const y = event.touches[0]?.clientY; if (y !== undefined && touchY.current !== null) userGesture(y > touchY.current ? 'up' : 'down'); touchY.current = y ?? null; },
    onPointerDown: (event: React.PointerEvent<HTMLElement>) => { if (event.target === event.currentTarget) userGesture('unknown'); },
    onKeyDown: (event: React.KeyboardEvent<HTMLElement>) => {
      if (event.defaultPrevented || isImeKey(event.nativeEvent) || (event.target as HTMLElement).closest('input,textarea,select,[contenteditable=true]')) return;
      if (event.key === ' ' && (event.target as HTMLElement).closest('button')) return;
      if (['ArrowUp', 'PageUp', 'Home'].includes(event.key) || event.key === ' ' && event.shiftKey) userGesture('up');
      else if (['ArrowDown', 'PageDown', 'End', ' '].includes(event.key)) userGesture('down');
    },
    wantsOlder: () => gesture.current.active && gesture.current.direction !== 'down' && !pendingRestore.current,
    holdPosition: () => { cancelRestore(); remember(); pinned.current = false; setFollowing(false); persist(); },
    onScroll: () => {
      const node = scrollerRef.current;
      measureScrollRange(node);
      if (!node) return;
      if (!isVisibleScroller(node)) { hidden.current = true; return; }
      if (hidden.current) {
        hidden.current = false;
        revealCallbacks.current(node, false, false);
        return;
      }
      if (pendingRestore.current) { updateTop(node.scrollTop); return; }
      continueReading();
      const decision = resolveThreadFollowAfterScroll({ currentlyFollowing: pinned.current, atBottom: !latest.current.detached && node.scrollHeight - node.scrollTop - node.clientHeight < 80,
        userInitiated: gesture.current.active, direction: gesture.current.direction });
      pinned.current = decision.nextFollowing; setFollowing(decision.nextFollowing);
      if (decision.shouldReaffirmBottom) requestFollow();
      else { if (!pinned.current && !locatedEstimated.current) remember(); scheduler.current?.scheduleRefresh(); }
      persist();
    } };
}
