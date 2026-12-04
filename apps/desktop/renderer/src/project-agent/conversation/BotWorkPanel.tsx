import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { createPortal } from 'react-dom';
import type { MatterSummary, ProjectObjectiveView } from '@peer-agent/protocol';
import { MatterBadge } from '../matter/MatterPrimitives';
import { MatterWorkList, WorkHistory } from '../matter/MatterWorkList';
import { useMatterList } from '../matter/matterState';
import { MotionDetails } from '../../app/components/MotionDetails';
import type { I18nRuntime } from '@peer-agent/i18n';
import { clientApi } from '../../clientApi';
import { useResourceRead } from '../../ui/resources/useResourceState';
import { PeerIcon } from '../../ui/icons';
import { isImeKey } from '../../chat/state/compositionGuard';
import { interactionLayers } from '../../app/components/interactionLayers';
import { useInteractionLayer } from '../../app/hooks/useInteractionLayer';
import { watchVisualMotion } from '../../app/state/visualMotion';
import { useResourceWorkspace } from '../../workbench/ResourceWorkspaceContext';
import type { BotChatMessage, ConversationDisplayRow } from '../state/botConversationState';
import type { BotWorkIndex } from '../state/botWorkState';
import { BOT_WORK_PANEL_MIN_WIDTH, workPanelActivity, workPanelCards, workPanelGroups, workPanelInteractiveRefs, workPanelMaterials, workPanelMaterialSections,
  type WorkPanelCard, type WorkPanelRow } from '../state/botWorkPanelState';
import { InlineInteractiveReplies } from './InlineInteractiveReplies';
import { useBotWorkPanelData } from '../state/useBotWorkPanelData';
import { useBotWorkPanelObjectives } from '../state/useBotWorkPanelObjectives';
import { useBotSwitchSlot } from '../state/useBotSwitchView';
import { useBotWorkPanelGitStatus } from '../state/useBotWorkPanelGitStatus';
import { BotWorkGitSection } from './BotWorkGitSection';
import type { ObligationGrantView } from './ObligationGrantCard';
import { BotWorkMaterials } from './BotWorkMaterials';
import '../styles/bot-work-panel.css';

interface BoardActions {
  readonly onOpenTask: (id: string) => void;
  readonly onOpenBlocker: (id: string) => void;
  readonly onOpenCard: (card: WorkPanelCard) => void;
  readonly onOpenGrant: (id: string) => void;
  readonly onOpenObjective: (id: string) => void;
}

/** A stable conversation container; panel visibility never remounts the thread or Composer. */
export function BotWorkPanel({ workspaceId, global = false, suppressed = false, viewing = true, workIndex, rows, messages, recovering, headerTarget, i18n, selectedMatterId, selectedSessionId, conversationRequestId, onOpenMatter,
  onOpenDocuments, onOpenAutomations, widePreference, onWidePreference, onRefreshWork, obligationGrants, children, ...actions }: BoardActions & {
  readonly workspaceId: string;
  readonly suppressed?: boolean;
  readonly viewing?: boolean;
  readonly global?: boolean;
  readonly workIndex: BotWorkIndex;
  readonly rows: readonly ConversationDisplayRow[];
  readonly messages: readonly BotChatMessage[];
  readonly recovering: boolean;
  readonly headerTarget: HTMLElement | null;
  readonly i18n: I18nRuntime;
  readonly selectedMatterId: string | null;
  readonly selectedSessionId?: string | null;
  readonly conversationRequestId?: number;
  readonly onOpenMatter: (matter: Pick<MatterSummary, 'matterId' | 'number' | 'title'> & { focusDecision?: boolean }) => void;
  readonly onOpenDocuments?: (trigger: HTMLButtonElement) => void;
  readonly onOpenAutomations: (trigger: HTMLButtonElement, automationId?: string) => void;
  readonly widePreference?: boolean;
  readonly onWidePreference?: (open: boolean) => void;
  readonly onRefreshWork: () => Promise<void>;
  readonly obligationGrants: readonly ObligationGrantView[];
  readonly children: ReactNode;
}) {
  const switchSlot = useBotSwitchSlot(workspaceId);
  const id = useId();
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
  const cards = useMemo(() => workPanelCards(messages), [messages]);
  const groups = useMemo(() => workPanelGroups(matters.value, workIndex, cards, obligationGrants),
    [matters.value, workIndex, cards, obligationGrants]);
  const active = groups.needsYou.length > 0 || groups.doing.length > 0;
  const open = !suppressed && (wide ? widePreference ?? choices.wide ?? active : choices.compact === true);
  const chooseOpen = (value: boolean) => {
    if (wide && onWidePreference) onWidePreference(value);
    else setChoices(current => ({ ...current, [wide ? 'wide' : 'compact']: value }));
  };
  const overlayVisible = !wide && (open || paintedMode === 'compact');
  const close = () => {
    trigger.current?.focus({ preventScroll: true });
    chooseOpen(false);
  };
  const leave = (action: () => void) => {
    if (!wide) close();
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
    if (open) {
      setPaintedMode(wide ? 'wide' : 'compact');
      return;
    }
    if (!paintedMode) return;
    // Keep the exit painted until CSS finishes. Closing removes interaction immediately.
    const motion = watchVisualMotion([...(panel.current?.getAnimations() ?? []), ...(scrim.current?.getAnimations() ?? [])],
      () => setPaintedMode(null), { preserveFinalFrame: true, preserveAnimationOnCancel: true });
    return motion.cancel;
  }, [wide, open, paintedMode]);
  useInteractionLayer(viewing && open && !wide, { roots: [panel, scrim], trigger, restoreFocus: false, onClose: close });
  const resources = useResourceWorkspace();
  const workspacePath = resources?.owner?.workspaceId === workspaceId && resources.ready ? resources.owner.path : null;
  const data = useBotWorkPanelData(workspaceId, workspacePath, open);
  const objectives = useBotWorkPanelObjectives(workspaceId, open);
  const activity = recovering ? undefined : workPanelActivity(rows);
  const references = activity?.resourceReferences;
  const workRevision = JSON.stringify([recovering, Boolean(activity), [...workIndex.byId.values()]
    .map(session => [session.sessionId, session.status]).sort(([a], [b]) => a!.localeCompare(b!))]);
  const git = useBotWorkPanelGitStatus(workspaceId, workspacePath, open && !global, workRevision, switchSlot);
  const materials = useMemo(() => workPanelMaterialSections(workPanelMaterials(workspaceId, workIndex, data.items, messages,
    { resourceReferences: references })), [workspaceId, workIndex, data.items, messages, references]);
  const interactiveRefs = useMemo(() => workPanelInteractiveRefs(messages), [messages]);
  const needsYou = groups.needsYou.length > 0;
  const counts = [
    needsYou ? i18n.t('projectAgent.workPanel.pendingCount', { count: groups.needsYou.length }) : null,
    groups.doing.length ? i18n.t('projectAgent.workPanel.inProgress', { count: groups.doing.length }) : null,
  ].filter(Boolean);
  const [outputsOpen, setOutputsOpen] = useState(false);
  const [lastSelected, setLastSelected] = useState<string | null>(null);
  const selectedId = selectedMatterId ? `matter:${selectedMatterId}` : selectedSessionId ? `session:${selectedSessionId}` : lastSelected;
  const returning = useRef<{ id: string; top: number; navigated: boolean; conversationRequestId?: number } | null>(null);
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
  const historyTarget = useRef<WorkPanelRow | null>(null);
  const historyButton = useRef<HTMLButtonElement>(null);
  const matterArchiveMore = more(['delivered', 'cancelled']);
  const archiveMore = matterArchiveMore || workIndex.more ? () => {
    matterArchiveMore?.();
    void workIndex.more?.load();
  } : undefined;
  const archiveLoading = matters.loading || Boolean(workIndex.more?.loading);
  const toggle = <button ref={trigger} type="button" className="bot-profile is-icon bot-work-panel-toggle"
    aria-label={[i18n.t(open ? 'projectAgent.workPanel.close' : 'projectAgent.workPanel.open'), needsYou ? i18n.t('projectAgent.workPanel.needsYou') : null].filter(Boolean).join(', ')}
    title={i18n.t(open ? 'projectAgent.workPanel.close' : 'projectAgent.workPanel.open')}
    aria-expanded={open} aria-controls={id} data-needs-user={needsYou} onClick={() => {
      if (open) close();
      else { explicitFocus.current = true; chooseOpen(true); }
    }}><PeerIcon name="listPanel" size={14} />{needsYou ? <span className="bot-work-panel-notice" aria-hidden="true" /> : null}</button>;
  const panelContent = <aside ref={panel} id={id} inert={!open} aria-hidden={!open}
      data-motion-open={open} data-warm-entry={warmEntry.current || undefined} data-work-panel-wide={wide} hidden={!open && !paintedMode}
      className="bot-work-panel" aria-label={i18n.t('projectAgent.workPanel.title')} onKeyDown={event => {
        if (wide && event.key === 'Escape' && !event.defaultPrevented && !isImeKey(event.nativeEvent)
          && !interactionLayers.topInteractive() && panel.current?.contains(event.target as Node)) { event.preventDefault(); event.stopPropagation(); close(); }
      }}>
      <header className="bot-work-panel-head">
        <div className="bot-work-panel-heading">
          <PeerIcon name="listPanel" size={15} />
          <h2>{i18n.t('projectAgent.workPanel.title')}</h2>
          {counts.length ? <span className="bot-work-panel-count">{counts.join(' · ')}</span> : null}
        </div>
        <div className="bot-work-panel-head-actions">
          <button ref={historyButton} type="button" className="bot-work-panel-history" onClick={() => setHistoryOpen(true)}>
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
        <MatterWorkList groups={groups} loading={archiveLoading} active={open} selectedId={selectedId} unread={unread} i18n={i18n}
          more={{ needsYou: more(['needsYou']), doing: more(['active']), closed: archiveMore }} onOpen={openRow} />
        {waiting ? <p className="bot-work-panel-note" role="status">{i18n.t('resources.loading')}</p> : null}
        {!waiting && !matters.error && workIndex.available && !Object.values(groups).some(group => group.length)
          ? <p className="bot-work-panel-note bot-work-panel-empty">{i18n.t('projectAgent.workPanel.empty')}</p> : null}
        <div className="bot-work-panel-foundation">
          {onOpenDocuments && <button type="button" className="bot-work-panel-link"
            onClick={event => onOpenDocuments(event.currentTarget)}>
            <PeerIcon name="fileText" size={14} />{i18n.t('workspace.pages')}
          </button>}
          <MotionDetails onToggle={event => setOutputsOpen(event.currentTarget.open)}><summary><PeerIcon name="chevronDown" size={12} />
            {i18n.t('projectAgent.workPanel.outputs')}{materials.outputs.length + interactiveRefs.length > 0
              ? <span className="bot-work-panel-group-count">{materials.outputs.length + interactiveRefs.length}</span> : null}</summary>
            {data.error ? <ReadFailure message={i18n.t(workspacePath ? 'resources.readFailed' : 'projectAgent.workPanel.scopeUnavailable')}
              retry={workspacePath ? data.reload : undefined} i18n={i18n} /> : null}
            {!data.loaded && data.loading ? <p className="bot-work-panel-note bot-reading-shimmer" role="status">{i18n.t('resources.loading')}</p> : null}
            {workspacePath ? <button type="button" className="ui-button is-compact" onClick={() => leave(() =>
              resources?.openComparison({ workspaceId, path: '.', kind: 'directory' }, { fromRef: 'HEAD', comparison: 'working' }))}>
              {i18n.t('projectAgent.workPanel.projectChanges')}</button> : null}
            <BotWorkMaterials materials={materials.outputs} i18n={i18n} onOpenTask={value => leave(() => actions.onOpenTask(value))} />
            {open && outputsOpen && interactiveRefs.length ? <InlineInteractiveReplies key={workspaceId} workspaceId={workspaceId}
              evidenceRefs={interactiveRefs} isZh={Boolean(i18n.locale?.startsWith('zh'))} /> : null}
            {!materials.outputs.length && !interactiveRefs.length && !data.loading && !data.error
              ? <p className="bot-work-panel-note">{i18n.t('projectAgent.workPanel.emptyOutputs')}</p> : null}
            {data.loaded ? <button type="button" className="ui-button is-compact" disabled={data.loading} onClick={data.loadMore}>
              {i18n.t('projectAgent.workPanel.loadMore')}</button> : null}
            {git.status || git.repos?.length ? <BotWorkGitSection key={workspaceId} {...git} i18n={i18n}
              onOpen={workspacePath ? (path, kind) => leave(() => resources?.openReference({ workspaceId, path, kind }, { literalPath: true })) : undefined} /> : null}
          </MotionDetails>
          <MotionDetails><summary><PeerIcon name="chevronDown" size={12} />
            {i18n.t('projectAgent.workPanel.references')}{materials.references.length > 0
              ? <span className="bot-work-panel-group-count">{materials.references.length}</span> : null}</summary>
            <BotWorkMaterials materials={materials.references} i18n={i18n} onOpenTask={value => leave(() => actions.onOpenTask(value))} />
            {!materials.references.length ? <p className="bot-work-panel-note">{i18n.t('projectAgent.workPanel.emptyReferences')}</p> : null}
          </MotionDetails>
          <button type="button" className="bot-work-panel-link" onClick={event => onOpenAutomations(event.currentTarget)}>
            <PeerIcon name="clock" size={14} />{i18n.t('projectAgent.workPanel.automationsAndWatches')}
          </button>
          <WorkPanelAutomations key={workspaceId} workspacePath={workspacePath} global={global}
            active={open} i18n={i18n} watches={objectives.items}
            onWatch={id => leave(() => actions.onOpenObjective(id))} onOpen={onOpenAutomations} />
        </div>
      </div>
    </aside>;
  return <div ref={layout} className="bot-main-body bot-work-layout" data-work-panel-open={open} data-work-panel-wide={wide}>
    {!suppressed && (headerTarget ? createPortal(toggle, headerTarget) : <div className="bot-work-panel-local-trigger">{toggle}</div>)}
    <div className="bot-work-primary">
      {!selectedMatterId && !selectedSessionId && !suppressed && (matters.value?.needsYou.length || matters.value?.active.length) ? <div className="ws-matter-capsules">
        {[...matters.value!.needsYou,...matters.value!.active].map(matter => <button key={matter.matterId} className="matter-chip" onClick={() => onOpenMatter(matter)}>
          <PeerIcon name="fileText" className="inline-icon" size={14} />#{matter.number} {matter.title} · <MatterBadge status={matter.needsYou?'needsYou':matter.status} isZh={i18n.locale.startsWith('zh')}/> <PeerIcon name="chevronRight" size={12} /></button>)}
      </div> : null}{children}</div>
    {overlayVisible ? <div ref={scrim} className="bot-work-panel-scrim" data-motion-open={open} aria-hidden="true" onClick={open ? close : undefined} /> : null}
    {panelContent}
    {historyOpen ? <WorkHistory i18n={i18n} rows={groups.closed} loading={archiveLoading || waiting} restoreFocusRef={historyButton}
      unavailable={Boolean(matters.error || (!waiting && !workIndex.available))} onMore={archiveMore}
      onChoose={row => { historyTarget.current = row; }} onClose={() => {
        setHistoryOpen(false);
        const target = historyTarget.current;
        historyTarget.current = null;
        if (target) openRow(target);
      }} /> : null}
  </div>;
}

function WorkPanelAutomations({ workspacePath, global, active, i18n, watches, onWatch, onOpen }: {
  workspacePath: string | null; global: boolean; active: boolean; i18n: I18nRuntime; onOpen: (trigger: HTMLButtonElement, automationId: string) => void;
  watches: readonly ProjectObjectiveView[]; onWatch: (id: string) => void;
}) {
  const [expanded, setExpanded] = useState<boolean>();
  const enabled = active && (global || !!workspacePath);
  const resource = useResourceRead(global ? 'all-projects' : workspacePath, async () => {
    const items = await clientApi.automationsList(global ? undefined : { workspacePath: workspacePath ?? undefined });
    return items.filter(item => (global || item.definition.workspacePath === workspacePath) && item.definition.status !== 'archived');
  }, enabled);
  const { reload, snapshot } = resource;
  useEffect(() => {
    if (!enabled) return;
    const unsubscribe = clientApi.onAutomationsChanged(() => void reload());
    // The reader starts a fresh identity's first read. Revalidate receipts from an earlier activation.
    const { loaded, error } = snapshot();
    if (loaded || error) void reload();
    return unsubscribe;
  }, [enabled, reload, snapshot]);
  const activeWatches = watches.filter(watch => watch.status === 'active');
  return <MotionDetails className="bot-work-panel-automations"
    open={expanded ?? Boolean(resource.value?.length || activeWatches.length)}
    onToggle={event => { if (event.target === event.currentTarget) setExpanded(event.currentTarget.open); }}>
    <summary><PeerIcon name="chevronDown" size={12} />{i18n.t('workspace.scheduleDetails')}</summary>
    {resource.error ? <ReadFailure message={i18n.t('resources.readFailed')} retry={() => void reload()} i18n={i18n} />
      : (global || workspacePath) && !resource.loaded ? <p className="bot-work-panel-note" role="status">{i18n.t('resources.loading')}</p>
      : resource.value?.length ? <ul className="bot-work-panel-tree">{resource.value.map(({ definition }) =>
        <li key={definition.automationId}><button type="button" className="bot-work-panel-link" onClick={event => onOpen(event.currentTarget, definition.automationId)} title={definition.name}>
          <PeerIcon name="clock" size={14} /><span className="bot-work-panel-row-title">{definition.name}</span></button></li>)}</ul>
      : <p className="bot-work-panel-note">{i18n.t(global || workspacePath ? 'projectAgent.workPanel.automationEmpty' : 'projectAgent.workPanel.automationScope')}</p>}
    {activeWatches.map(watch => <button key={watch.objectiveId} type="button" className="bot-work-panel-link"
      onClick={() => onWatch(watch.objectiveId)}><PeerIcon name="clock" size={14} />{watch.title}</button>)}
    <p className="bot-work-panel-note">{i18n.t('projectAgent.workPanel.watchHint')}</p>
  </MotionDetails>;
}

function ReadFailure({ message, retry, i18n }: { message: string; retry?: () => void; i18n: I18nRuntime }) {
  return <div className="bot-work-panel-feedback" role="status"><p>{message}</p>
    {retry ? <button type="button" className="ui-button is-compact" onClick={retry}>{i18n.t('resources.retryRead')}</button> : null}
  </div>;
}
