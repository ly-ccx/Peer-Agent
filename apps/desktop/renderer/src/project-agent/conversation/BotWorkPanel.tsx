import { ActiveMatterContext, MainMatterContext } from '../matter/MainChatReview';
import { summarizeMatters } from '../state/needsYouSummary';
import { QuietContext } from './QuietEventRow';
import { QuietInspectorView, useQuietInspector } from './QuietInspectorView';
import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { createPortal } from 'react-dom';
import type { MatterDetail } from '@peer-agent/protocol';
import { MatterWorkList, WorkHistory } from '../matter/MatterWorkList';
import { matterQuickCancelRequest } from '../matter/collaboration';
import { MatterLedgerControls } from '../matter/MatterLedgerControls';
import { matterGroups, useMatterList } from '../matter/matterState';
import { useResourceRead } from '../../ui/resources/useResourceState';
import { ArchivedWorkActions, ClassicWorkHistory } from './ArchivedWorkActions';
import { displayShortcut, useDesktopShortcuts } from '../../app/state/desktopShortcuts';
import type { I18nRuntime } from '@peer-agent/i18n';
import { clientApi } from '../../clientApi';
import { PeerIcon } from '../../ui/icons';
import { isImeKey } from '../../chat/state/compositionGuard';
import { interactionLayers } from '../../app/components/interactionLayers';
import { useInteractionLayer } from '../../app/hooks/useInteractionLayer';
import { watchVisualMotion } from '../../app/state/visualMotion';
import { useResourceWorkspaceOwner } from '../../workbench/ResourceWorkspaceContext';
import type { BotChatMessage } from '../state/botConversationState';
import type { BotWorkIndex } from '../state/botWorkState';
import { BOT_WORK_PANEL_MIN_WIDTH, workPanelBadgeCount, workPanelBadgeText, workPanelCards, workPanelGroups, type WorkPanelCard, type WorkPanelFocusRequest, type WorkPanelRow } from '../state/botWorkPanelState';
import { useBotSwitchSlot } from '../state/useBotSwitchView';
import type { ObligationGrantView } from './ObligationGrantCard';
import '../styles/bot-work-panel.css';
import { closeInlineCanvasRelay, useInlineCanvasRelay } from '../../chat/components/markdown/inlineCanvasRelay';
import { InlineCanvasPopout } from '../../chat/components/markdown/RichMediaBlocks';

interface BoardActions {
  readonly onOpenTask: (id: string) => void;
  readonly onOpenBlocker: (id: string) => void;
  readonly onOpenCard: (card: WorkPanelCard) => void;
  readonly onOpenGrant: (id: string) => void;
  readonly onOpenBot: () => void;
}

/** A stable conversation container; panel visibility never remounts the thread or Composer. */
export function BotWorkPanel({ mainChat, quietWaits, workspaceId, global = false, suppressed = false, covered = false, viewing = true, workIndex, messages, headerTarget, i18n, selectedMatterId, selectedSessionId, conversationRequestId, onOpenMatter,
  onOpenDocuments, onOpenAutomations, widePreference, onWidePreference, onRefreshWork, obligationGrants, archiveTotal = 0, focusRequest, onDismissWorkFocus, children, onCloseMatterPane, onRevealWorkPanel, matterDetail, matterDetailFull = false, ...actions }: BoardActions & {
  readonly workspaceId: string;
  readonly quietWaits?: readonly import('@peer-agent/protocol').LiveWaitItem[];
  readonly suppressed?: boolean;
  readonly covered?: boolean;
  readonly onRevealWorkPanel?: () => void;
  readonly onCloseMatterPane?: () => void;
  readonly viewing?: boolean;
  readonly global?: boolean;
  readonly workIndex: BotWorkIndex;
  readonly messages: readonly BotChatMessage[];
  readonly headerTarget: HTMLElement | null;
  readonly i18n: I18nRuntime;
  readonly selectedMatterId: string | null;
  readonly selectedSessionId?: string | null;
  readonly conversationRequestId?: number;
  readonly mainChat?: boolean;
  readonly onOpenMatter: (matter: import('../state/botNavigationState').MatterTarget) => void;
  readonly onOpenDocuments?: (trigger: HTMLButtonElement) => void;
  readonly onOpenAutomations: (trigger: HTMLButtonElement, automationId?: string) => void;
  readonly widePreference?: boolean;
  readonly onWidePreference?: (open: boolean) => void;
  readonly onRefreshWork: () => Promise<void>;
  readonly obligationGrants: readonly ObligationGrantView[];
  readonly archiveTotal?: number;
  readonly focusRequest?: WorkPanelFocusRequest | null;
  /** Clears a reveal after the user dismisses the panel, so a later mount does not pop it open. */
  readonly onDismissWorkFocus?: () => void;
  readonly children: ReactNode;
  readonly matterDetail?: ReactNode;
  readonly matterDetailFull?: boolean;
}) {
  const switchSlot = useBotSwitchSlot(workspaceId);
  const id = useId();
  const { bindings } = useDesktopShortcuts();
  const layout = useRef<HTMLDivElement>(null);
  const scroll = useRef<HTMLDivElement>(null);
  const scrollAnchor = useRef<{ id: string; offset: number; focus: boolean } | null>(null);
  const matters = useMatterList(workspaceId, () => {
    const root = scroll.current;
    if (!root) return;
    const top = root.getBoundingClientRect().top;
    const items = [...root.querySelectorAll<HTMLElement>('[data-work-row]')];
    const active = items.find(item => item === document.activeElement);
    const anchor = active ?? (root.scrollTop > 0 ? items.find(item => item.getBoundingClientRect().bottom > top) : undefined);
    scrollAnchor.current = anchor ? { id: anchor.dataset.workRow!, offset: anchor.getBoundingClientRect().top - top, focus: !!active } : null;
  });
  useLayoutEffect(() => {
    const anchor = scrollAnchor.current;
    scrollAnchor.current = null;
    const root = scroll.current;
    if (!anchor || !root) return;
    const target = root.querySelector<HTMLElement>(`[data-work-row="${CSS.escape(anchor.id)}"]`);
    if (!target) return;
    root.scrollTop += target.getBoundingClientRect().top - root.getBoundingClientRect().top - anchor.offset;
    if (anchor.focus && document.activeElement === document.body) target.focus({ preventScroll: true });
  }, [matters.value]);
  const panel = useRef<HTMLElement>(null);
  const warmEntry = useRef(Boolean(switchSlot?.read('matter')?.value));
  useLayoutEffect(() => {
    if (!warmEntry.current) return;
    let settled: number | undefined;
    const frame = requestAnimationFrame(() => {
      settled = requestAnimationFrame(() => {
        warmEntry.current = false;
        panel.current?.removeAttribute('data-warm-entry');
      });
    });
    return () => { cancelAnimationFrame(frame); if (settled !== undefined) cancelAnimationFrame(settled); };
  }, []);
  const scrim = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const closeButton = useRef<HTMLButtonElement>(null);
  const explicitFocus = useRef(false);
  const [wide, setWide] = useState(() => {
    const geometry = switchSlot?.read('layout')?.value;
    return Boolean(geometry && typeof window !== 'undefined' && geometry.windowWidth === window.innerWidth && geometry.wide);
  });
  const [choices, setChoices] = useState<{ wide?: boolean; compact?: boolean }>({});
  const [paintedMode, setPaintedMode] = useState<'wide' | 'compact' | null>(null);
  const prevWideRef = useRef(wide);
  const prevPaintedModeRef = useRef<'wide' | 'compact' | null>(null);
  const staysOpenWhenNarrowRef = useRef(false);
  const cards = useMemo(() => workPanelCards(messages), [messages]);
  const [activeDetail, setActiveDetail] = useState<MatterDetail | null>(null);
  const summary = useMemo(() => mainChat && (matters.value || !matters.error)
    ? summarizeMatters(workspaceId, matterGroups.flatMap(group => matters.value?.[group] ?? []),
      activeDetail?.matter.matterId === selectedMatterId ? activeDetail : null) : null,
    [mainChat, workspaceId, matters.value, matters.error, activeDetail, selectedMatterId]);
  const groups = useMemo(() => workPanelGroups(matters.value, workIndex, cards, obligationGrants),
    [matters.value, workIndex, cards, obligationGrants]);
  const current = [...groups.needsYou, ...groups.doing];
  const activeMatters = current.filter(row => row.matterId);
  const otherCurrent = current.filter(row => !row.matterId);
  const quiet = useQuietInspector(
    id => matterGroups.flatMap(group => matters.value?.[group] ?? []).find(m => m.matterId === id),
    onOpenMatter, id => workIndex.byId.has(id), actions.onOpenTask, onRevealWorkPanel,
  );
  const inspect = quiet.target;
  const waitVersion = inspect?.kind === 'event_wait'
    ? quietWaits?.find(wait => wait.waitId === inspect.waitId)?.version : undefined;
  const matterPhase = inspect ? 'detail' : matterDetail ? (matterDetailFull ? 'full' : 'detail') : 'overview';
  const detailOpen = matterPhase !== 'overview';
  const relay = useInlineCanvasRelay();
  const baseOpen = detailOpen || (!suppressed && !covered && (wide ? widePreference ?? choices.wide ?? false : choices.compact === true));
  const open = baseOpen || (!suppressed && relay !== null);
  staysOpenWhenNarrowRef.current = detailOpen || (!suppressed && relay !== null);
  const layoutSnap = !open && (
    (paintedMode !== null && (paintedMode === 'wide') !== wide)
    || (prevWideRef.current !== wide && prevPaintedModeRef.current !== null)
  );
  const relayKey = relay ? `${relay.id}:${relay.bytes}:${relay.title}` : '';
  useEffect(() => {
    if (!relayKey) return;
    onRevealWorkPanel?.();
  }, [relayKey, onRevealWorkPanel]);
  const chooseOpen = (value: boolean) => {
    // Dismissing clears both layouts. A wide visit used to leave the compact
    // choice set, so the next narrow window popped the overlay scrim back up.
    if (!value) {
      onWidePreference?.(false);
      setChoices({ wide: false, compact: false });
      return;
    }
    if (wide && onWidePreference) onWidePreference(true);
    setChoices(current => ({ ...current, [wide ? 'wide' : 'compact']: true }));
  };
  const zh = i18n.locale.startsWith('zh');
  const waitingMatter = matters.value?.active.find(row => row.status === 'waiting')
    ?? matters.value?.needsYou.find(row => row.status === 'waiting');
  const ledgerId = waitingMatter?.matterId;
  const ledger = useResourceRead(JSON.stringify([workspaceId, ledgerId]), async () => {
    const result = await clientApi.projectMatter({ method: 'get', workspaceId, matterId: ledgerId!, page: { activityLimit: 1, runLimit: 100 } });
    if (!result.ok) throw Error(result.code);
    return result;
  }, open && !!ledgerId);
  useEffect(() => {
    if (open && ledgerId && ledger.snapshot().loaded) void ledger.reload();
  }, [open, ledgerId, waitingMatter?.revision, ledger.reload, ledger.snapshot]);
  const refreshLedger = () => { void ledger.reload(); void matters.reload(); };
  const overlayVisible = !wide && (open || paintedMode === 'compact');
  // A compact row hands the panel back when the task closes. An explicit dismiss does not.
  const handoff = useRef(false);
  const returning = useRef<{ id: string; top: number; navigated: boolean; conversationRequestId?: number } | null>(null);
  const revealedFocus = useRef(0);
  const focusedToken = useRef(0);
  const close = () => {
    if (inspect) { quiet.dismiss(); chooseOpen(false); return; }
    if (relay) closeInlineCanvasRelay();
    const navigating = handoff.current;
    handoff.current = false;
    if (!navigating) {
      returning.current = null;
      if (focusRequest) {
        focusedToken.current = focusRequest.token;
        revealedFocus.current = focusRequest.token;
      }
      onDismissWorkFocus?.();
    }
    trigger.current?.focus({ preventScroll: true });
    chooseOpen(false);
  };
  const leave = (action: () => void) => {
    if (!wide) { handoff.current = true; close(); }
    action();
  };
  useLayoutEffect(() => {
    const stage = layout.current;
    if (!stage) return;
    const measure = () => {
      const canMakeRoom = stage.getBoundingClientRect().width >= BOT_WORK_PANEL_MIN_WIDTH;
      // A wide visit ends the compact visit, even if a resource later shrinks the body again.
      if (canMakeRoom) setChoices(current => current.compact ? { ...current, compact: false } : current);
      if (!canMakeRoom && choices.compact !== true && panel.current?.contains(document.activeElement)) trigger.current?.focus({ preventScroll: true });
      if (!canMakeRoom && choices.compact !== true && !staysOpenWhenNarrowRef.current) {
        // Passive breakpoint collapse (e.g. ResourceWorkspace expanding): drop wide paintedMode
        // synchronously so the closed panel never fades out as a ghost over the expanded thread.
        setPaintedMode(current => current === 'wide' ? null : current);
      }
      const geometry = switchSlot?.read('layout')?.value;
      if (switchSlot && (geometry?.windowWidth !== window.innerWidth || geometry.wide !== canMakeRoom)) {
        switchSlot.begin('layout').commit({ windowWidth: window.innerWidth, wide: canMakeRoom });
      }
      setWide(canMakeRoom);
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(stage);
    return () => observer.disconnect();
  }, [choices.compact, switchSlot]);
  useLayoutEffect(() => {
    if (open && explicitFocus.current) { explicitFocus.current = false; closeButton.current?.focus({ preventScroll: true }); }
  }, [open]);
  useLayoutEffect(() => {
    prevWideRef.current = wide;
    prevPaintedModeRef.current = paintedMode;
    if (open) {
      setPaintedMode(wide ? 'wide' : 'compact');
      return;
    }
    if (!paintedMode) return;
    if ((paintedMode === 'wide') !== wide) {
      setPaintedMode(null);
      return;
    }
    // Keep the exit painted until CSS finishes. Closing removes interaction immediately.
    const motion = watchVisualMotion([...(panel.current?.getAnimations() ?? []), ...(scrim.current?.getAnimations() ?? [])],
      () => setPaintedMode(null), { preserveFinalFrame: true, preserveAnimationOnCancel: true });
    return motion.cancel;
  }, [wide, open, paintedMode]);
  useInteractionLayer(viewing && open && !wide, { roots: [panel, scrim], trigger, restoreFocus: false, onClose: close });
  const owner = useResourceWorkspaceOwner();
  const workspacePath = owner?.workspaceId === workspaceId && owner.ready ? owner.path : null;
  const needsYou = activeMatters.some(row => row.lane === 'needsYou');
  const [lastSelected, setLastSelected] = useState<string | null>(null);
  const selectedId = selectedMatterId ? `matter:${selectedMatterId}` : selectedSessionId ? `session:${selectedSessionId}` : lastSelected;
  const previous = useRef(new Map<string, string>());
  const [unread, setUnread] = useState<ReadonlySet<string>>(new Set());
  useEffect(() => {
    const rows = Object.values(groups).flat();
    const current = new Map(rows.map(row => [row.id, row.timestamp]));
    const changes = rows.filter(row => {
      const old = previous.current.get(row.id);
      return old !== undefined && Date.parse(old) < Date.parse(row.timestamp)
        && row.id !== (selectedMatterId ? `matter:${selectedMatterId}` : selectedSessionId ? `session:${selectedSessionId}` : null)
        && (row.lane === 'doing' || row.status === 'failed');
    });
    previous.current = current;
    if (changes.length) setUnread(existing => new Set([...existing, ...changes.map(row => row.id)]));
  }, [groups, selectedMatterId, selectedSessionId]);
  useLayoutEffect(() => {
    const anchor = returning.current;
    if (!anchor) return;
    // A follow-up or message link explicitly targets the conversation, including its focus.
    if (anchor.conversationRequestId !== conversationRequestId) { returning.current = null; return; }
    if (selectedMatterId || selectedSessionId) { anchor.navigated = true; return; }
    if (!anchor.navigated) return;
    if (!open) {
      chooseOpen(true);
      return;
    }
    returning.current = null;
    const root = scroll.current;
    if (!root) return;
    root.scrollTop = anchor.top;
    const row = root.querySelector<HTMLElement>(`[data-work-row="${CSS.escape(anchor.id)}"]`);
    if (row?.getClientRects().length) row.focus({ preventScroll: true });
    else root.querySelector<HTMLElement>('.bot-work-panel-group-heading')?.focus({ preventScroll: true });
  }, [selectedMatterId, selectedSessionId, conversationRequestId, open, wide]);
  useLayoutEffect(() => {
    const request = focusRequest;
    if (!request || request.token === focusedToken.current) return;
    if (!open) {
      if (revealedFocus.current !== request.token) {
        revealedFocus.current = request.token;
        onRevealWorkPanel?.();
        setChoices(current => ({ ...current, wide: true, ...(wide ? {} : { compact: true }) }));
        if (wide) onWidePreference?.(true);
      }
      return;
    }
    const selector = request.matterId ? `[data-matter-row="${CSS.escape(request.matterId)}"]`
      : request.sessionId ? `[data-session-id="${CSS.escape(request.sessionId)}"]` : '';
    if (!selector) { focusedToken.current = request.token; return; }
    const row = scroll.current?.querySelector<HTMLElement>(selector);
    if (!row) return;
    focusedToken.current = request.token;
    row.scrollIntoView({ block: 'nearest' });
    if (row.getClientRects().length) row.focus({ preventScroll: true });
  }, [focusRequest, open, matters.value, groups, onRevealWorkPanel, onWidePreference]);
  const openRow = (row: WorkPanelRow) => {
    setLastSelected(row.id);
    setUnread(existing => new Set([...existing].filter(id => id !== row.id)));
    const { target } = row;
    if (target.kind === 'matter' || target.kind === 'task') {
      returning.current = { id: row.id, top: scroll.current?.scrollTop ?? 0, navigated: false, conversationRequestId };
    }
    leave(() => {
      switch (target.kind) {
        case 'matter': onOpenMatter({ ...target.matter, focusDecision: row.lane === 'needsYou' }); break;
        case 'task': actions.onOpenTask(target.id); break;
        case 'blocker': actions.onOpenBlocker(target.id); break;
        case 'card': actions.onOpenCard(target.card); break;
        case 'grant': actions.onOpenGrant(target.id); break;
      }
    });
  };
  const more = (sources: readonly ('needsYou' | 'active' | 'delivered' | 'cancelled')[]) => sources.some(group => matters.value?.[`${group}Cursor`])
    ? () => { void matters.loadMore(sources.filter(group => matters.value?.[`${group}Cursor`])); }
    : undefined;
  const waiting = !matters.value && !matters.error;
  const [historyOpen, setHistoryOpen] = useState(false);
  const [cancelNotice, setCancelNotice] = useState('');
  const historyHeading = useRef<HTMLElement>(null);
  const historySearch = useRef<HTMLInputElement>(null);
  const openHistory = () => {
    setHistoryOpen(true);
    requestAnimationFrame(() => historySearch.current?.focus());
  };
  const matterArchiveMore = more(['delivered', 'cancelled']);
  const archiveMore = matterArchiveMore || workIndex.more ? () => {
    matterArchiveMore?.();
    void workIndex.more?.load();
  } : undefined;
  const archiveLoading = matters.loading || Boolean(workIndex.more?.loading);
  const activeMore = more(['needsYou', 'active']);
  const expanded = open || (suppressed && !!onCloseMatterPane);
  const activeCount = matters.value?.activeCount ?? activeMatters.length;
  const pendingCount = groups.needsYou.length;
  const badgeCount = open ? 0 : workPanelBadgeCount(activeCount, pendingCount);
  const panelLabel = open || (suppressed && onCloseMatterPane)
    ? i18n.t('projectAgent.workPanel.close')
    : activeCount > 0 ? i18n.t('projectAgent.workPanel.openActive', { count: activeCount })
      : pendingCount > 0 ? i18n.t('projectAgent.workPanel.openPending', { count: pendingCount })
        : i18n.t('projectAgent.workPanel.open');
  const toggle = <button ref={trigger} type="button" className="bot-profile is-icon bot-work-panel-toggle"
    aria-label={panelLabel}
    title={`${panelLabel} (${displayShortcut(bindings.toggleDrawer.accelerator)})`}
    aria-expanded={expanded} aria-controls={suppressed ? undefined : id} data-needs-user={needsYou} data-active-matter={activeMatters.length > 0} onClick={() => {
      if (suppressed) {
        returning.current = null;
        close();
        onCloseMatterPane?.();
      } else if (open) {
        if (detailOpen && !inspect) onCloseMatterPane?.();
        close();
      }
      else { onRevealWorkPanel?.(); explicitFocus.current = true; chooseOpen(true); }
    }}><PeerIcon name="listPanel" size={16} />{badgeCount > 0 ? <span className="bot-work-panel-badge" data-work-badge aria-hidden="true">{workPanelBadgeText(badgeCount)}</span> : null}</button>;
  const panelContent = <aside ref={panel} id={id} inert={!open} aria-hidden={!open}
      data-motion-open={open} data-matter-phase={matterPhase} data-warm-entry={warmEntry.current || undefined}
      data-work-panel-wide={wide} data-work-panel-relay={relay ? 'true' : undefined}
      data-layout-snap={layoutSnap ? 'true' : undefined} hidden={!open && (!paintedMode || layoutSnap)}
      className="bot-work-panel" aria-label={i18n.t('projectAgent.workPanel.title')} onKeyDown={event => {
        if (wide && event.key === 'Escape' && !event.defaultPrevented && !isImeKey(event.nativeEvent)
          && !interactionLayers.topInteractive() && panel.current?.contains(event.target as Node)) { event.preventDefault(); event.stopPropagation(); close(); }
      }}>
      <div className="bot-work-panel-stack">
      <div className="bot-work-panel-view is-overview" inert={detailOpen || relay ? true : undefined} aria-hidden={detailOpen || relay ? true : undefined} hidden={relay ? true : undefined}>
      <header className="bot-work-panel-head">
        <div className="bot-work-panel-heading">
          <PeerIcon name="listPanel" size={15} />
          <h2>{i18n.t('projectAgent.workPanel.title')}</h2>
        </div>
        <div className="bot-work-panel-head-actions">
          {waitingMatter && <span className="matter-thin-status">
            <span className="bot-work-status-dot" data-status="attention" aria-hidden="true" />
            {zh ? '等待外部确认' : 'Awaiting external confirmation'}
          </span>}
          <button type="button" className="bot-work-panel-history" onClick={openHistory}>
            <PeerIcon name="historyLog" size={13.5} />{i18n.t('projectAgent.workPanel.history')}
          </button>
          <button ref={closeButton} type="button" className="matter-icon-button" aria-label={i18n.t('projectAgent.workPanel.close')}
            title={i18n.t('projectAgent.workPanel.close')} onClick={close}><PeerIcon name="close" size={13} /></button>
        </div>
      </header>
      <div className="bot-work-panel-scroll" ref={scroll}>
        {matters.error ? <ReadFailure message={i18n.t('projectAgent.workPanel.unavailable')} retry={() => void matters.reload()} i18n={i18n} /> : null}
        {!workIndex.available && !waiting ? <ReadFailure message={i18n.t('projectAgent.workPanel.unavailable')}
          retry={() => void onRefreshWork()} i18n={i18n} /> : null}
        {ledger.value?.matter && <MatterLedgerControls key={ledgerId} workspaceId={workspaceId} zh={zh}
          matter={ledger.value.matter} runs={ledger.value.runs} moreRuns={ledger.value.nextRunOffset !== null}
          onRefresh={refreshLedger} showTitle />}
        {ledger.error && <ReadFailure message={i18n.t('projectAgent.workPanel.unavailable')} retry={refreshLedger} i18n={i18n} />}
        <MatterWorkList matters={activeMatters} count={matters.value?.activeCount ?? activeMatters.length} current={otherCurrent} loading={archiveLoading} available={!!matters.value}
          active={open} selectedId={selectedId} unread={unread} i18n={i18n} more={activeMore} onOpen={openRow}
          onQuickCancel={async row => {
            if (row.target.kind !== 'matter') return false;
            const matter = row.target.matter;
            try {
              const result = await clientApi.projectMatter(matterQuickCancelRequest({
                workspaceId, matterId: matter.matterId, revision: matter.revision, briefRevision: matter.briefRevision,
                reason: '', isZh: zh, operationId: crypto.randomUUID(),
              }));
              if (result.ok) {
                setCancelNotice(zh ? `已取消 #${matter.number} 并移入历史` : `Cancelled #${matter.number} and moved it to history`);
                await matters.reload();
              }
              return result.ok;
            } catch { return false; }
          }} />
        {cancelNotice ? <p className="bot-work-panel-note" role="status">{cancelNotice}</p> : null}
        {waiting && <p className="bot-work-panel-note" role="status">{i18n.t('resources.loading')}</p>}
        <section className="bot-work-panel-foundation">
          <header className="bot-work-panel-section-head"><h3>{i18n.t('projectAgent.workPanel.workbench')}</h3></header>
          {onOpenDocuments && <button type="button" className="bot-work-panel-link" onClick={event => onOpenDocuments(event.currentTarget)}>
            <PeerIcon name="fileText" size={15} />{i18n.t('projectAgent.workPanel.documents')}<PeerIcon name="chevronRight" size={12} />
          </button>}
          <button type="button" className="bot-work-panel-link" onClick={event => onOpenAutomations(event.currentTarget)}>
            <PeerIcon name="clock" size={15} />{i18n.t('projectAgent.workPanel.automationsAndWatches')}<PeerIcon name="chevronRight" size={12} />
          </button>
        </section>
        <WorkHistory i18n={i18n} rows={groups.closed} knownTotal={archiveTotal} loading={archiveLoading || waiting} open={historyOpen}
          headingRef={historyHeading} searchRef={historySearch} onToggle={setHistoryOpen}
          unavailable={Boolean(matters.error || (!waiting && !workIndex.available))} onMore={archiveMore} onChoose={openRow}
          renderActions={row => row.session && <ArchivedWorkActions workspaceId={workspaceId} workspacePath={workspacePath ?? ''}
            session={row.session} i18n={i18n} onRefresh={onRefreshWork}
            onOpenRecord={() => openRow(row)} onOpenBot={actions.onOpenBot} />}
          renderClassic={query => !global && workspacePath && <ClassicWorkHistory workspaceId={workspaceId}
            workspacePath={workspacePath} query={query} i18n={i18n} />} />
      </div>
      </div>
      {relay ? <InlineCanvasPopout title={relay.title} file={relay.file} html={relay.html} bytes={relay.bytes} zh={zh} onClose={closeInlineCanvasRelay} /> : null}
      <div className="bot-work-panel-view is-detail" hidden={relay ? true : undefined} inert={!detailOpen || relay ? true : undefined} aria-hidden={!detailOpen || relay ? true : undefined}>
        {inspect ? <QuietInspectorView key={JSON.stringify([inspect, waitVersion])} workspaceId={workspaceId} target={inspect} i18n={i18n}
          back={() => { quiet.dismiss(); chooseOpen(true); }} close={close}
          onMatter={matter => { quiet.dismiss(); onOpenMatter(matter); }}
          onTask={id => { quiet.dismiss(); actions.onOpenTask(id); }} /> : matterDetail}
      </div>
      </div>
    </aside>;
  return <div ref={layout} className="bot-main-body bot-work-layout" data-work-panel-open={open} data-work-panel-wide={wide} data-matter-phase={matterPhase}>
    {(!suppressed || onCloseMatterPane) && (headerTarget ? createPortal(toggle, headerTarget) : <div className="bot-work-panel-local-trigger">{toggle}</div>)}
    <div className="bot-work-primary"><QuietContext.Provider value={quiet}>
      <MainMatterContext.Provider value={summary && { ...summary, open: target => {
        if (inspect) quiet.dispatch({ type: 'inspect', value: null });
        if (covered) onRevealWorkPanel?.();
        onOpenMatter(target);
      } }}>{children}</MainMatterContext.Provider>
    </QuietContext.Provider></div>
    {overlayVisible ? <div ref={scrim} className="bot-work-panel-scrim" data-motion-open={open} aria-hidden="true" onClick={open ? close : undefined} /> : null}
    <ActiveMatterContext.Provider value={setActiveDetail}>{panelContent}</ActiveMatterContext.Provider>

  </div>;
}

function ReadFailure({ message, retry, i18n }: { message: string; retry?: () => void; i18n: I18nRuntime }) {
  return <div className="bot-work-panel-feedback" role="status"><p>{message}</p>
    {retry ? <button type="button" className="ui-button is-compact" onClick={retry}>{i18n.t('resources.retryRead')}</button> : null}
  </div>;
}
