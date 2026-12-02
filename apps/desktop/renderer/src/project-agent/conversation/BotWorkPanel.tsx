import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { createPortal } from 'react-dom';
import type { MatterSummary } from '@peer-agent/protocol';
import { MatterWorkList } from '../matter/MatterWorkList';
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
import { BOT_WORK_PANEL_MIN_WIDTH, workPanelActivity, workPanelCards, workPanelDeliveryPreview, workPanelGroups, workPanelInteractiveRefs, workPanelMaterials, workPanelMaterialSections,
  type WorkPanelCard, type WorkPanelGroup, type WorkPanelLane, type WorkPanelNode } from '../state/botWorkPanelState';
import { InlineInteractiveReplies } from './InlineInteractiveReplies';
import { useBotWorkPanelData } from '../state/useBotWorkPanelData';
import { useBotWorkPanelObjectives } from '../state/useBotWorkPanelObjectives';
import { useBotSwitchSlot } from '../state/useBotSwitchView';
import { useBotWorkPanelGitStatus } from '../state/useBotWorkPanelGitStatus';
import { BotWorkGitSection } from './BotWorkGitSection';
import { BotWorkSessionRow } from './BotWorkSessionRow';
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
export function BotWorkPanel({ workspaceId, workIndex, rows, messages, recovering, headerTarget, i18n, selectedMatterId, onOpenMatter, onOpenLegacy,
  onOpenAutomations, onOpenHistory, onRefreshWork, obligationGrants, children, ...actions }: BoardActions & {
  readonly workspaceId: string;
  readonly workIndex: BotWorkIndex;
  readonly rows: readonly ConversationDisplayRow[];
  readonly messages: readonly BotChatMessage[];
  readonly recovering: boolean;
  readonly headerTarget: HTMLElement | null;
  readonly i18n: I18nRuntime;
  readonly selectedMatterId: string | null;
  readonly onOpenMatter: (matter: Pick<MatterSummary, 'matterId' | 'number' | 'title'>) => void;
  readonly onOpenLegacy: (sessionId: string) => void;
  readonly onOpenAutomations: () => void;
  readonly onOpenHistory: () => void;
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
    const items = [...root.querySelectorAll<HTMLElement>('[data-matter-row]')];
    const active = items.find(item => item === document.activeElement);
    const anchor = active ?? (root.scrollTop > 0 ? items.find(item => item.getBoundingClientRect().bottom > top) : undefined);
    scrollAnchor.current = anchor ? { id: anchor.dataset.matterRow!, offset: anchor.getBoundingClientRect().top - top, focus: !!active } : null;
  });
  useLayoutEffect(() => {
    const anchor = scrollAnchor.current;
    scrollAnchor.current = null;
    const root = scroll.current;
    if (!anchor || !root) return;
    const target = root.querySelector<HTMLElement>(`[data-matter-row="${CSS.escape(anchor.id)}"]`);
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
  const [paintedMode, setPaintedMode] = useState<'wide' | 'compact' | null>(() => wide ? 'wide' : null);
  const open = choices[wide ? 'wide' : 'compact'] ?? wide;
  const overlayVisible = !wide && (open || paintedMode === 'compact');
  const close = () => {
    trigger.current?.focus({ preventScroll: true });
    setChoices(current => ({ ...current, [wide ? 'wide' : 'compact']: false }));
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
  useInteractionLayer(open && !wide, { roots: [panel, scrim], trigger, restoreFocus: false, onClose: close });
  const resources = useResourceWorkspace();
  const workspacePath = resources?.owner?.workspaceId === workspaceId && resources.ready ? resources.owner.path : null;
  const data = useBotWorkPanelData(workspaceId, workspacePath, open);
  const objectives = useBotWorkPanelObjectives(workspaceId, open);
  const activity = recovering ? undefined : workPanelActivity(rows);
  const references = activity?.resourceReferences;
  const workRevision = JSON.stringify([recovering, Boolean(activity), [...workIndex.byId.values()]
    .map(session => [session.sessionId, session.status]).sort(([a], [b]) => a!.localeCompare(b!))]);
  const git = useBotWorkPanelGitStatus(workspaceId, workspacePath, open, workRevision, switchSlot);
  const materials = useMemo(() => workPanelMaterialSections(workPanelMaterials(workspaceId, workIndex, data.items, messages,
    { resourceReferences: references })), [workspaceId, workIndex, data.items, messages, references]);
  const cards = useMemo(() => workPanelCards(messages), [messages]);
  const groups = useMemo(() => workPanelGroups(workIndex, objectives.items, obligationGrants, cards),
    [workIndex, objectives.items, obligationGrants, cards]);
  const interactiveRefs = useMemo(() => workPanelInteractiveRefs(messages), [messages]);
  const needsYou = matters.value ? matters.value.needsYou.length > 0 : groups[0]?.lane === 'needsYou';
  const isZh = Boolean(i18n.locale?.startsWith('zh'));
  const legacy = [...workIndex.byId.values()].filter(session => session.matterId === null)
    .sort((a, b) => (b.endedAt || b.spawnedAt).localeCompare(a.endedAt || a.spawnedAt));
  const [outputsOpen, setOutputsOpen] = useState(false);
  const toggle = <button ref={trigger} type="button" className="matter-ghost bot-work-panel-toggle"
    aria-label={[i18n.t(open ? 'projectAgent.workPanel.close' : 'projectAgent.workPanel.open'), needsYou ? i18n.t('projectAgent.workPanel.needsYou') : null].filter(Boolean).join(', ')}
    title={i18n.t(open ? 'projectAgent.workPanel.close' : 'projectAgent.workPanel.open')}
    aria-expanded={open} aria-controls={id} data-needs-user={needsYou} onClick={() => {
      if (open) close();
      else { explicitFocus.current = true; setChoices(current => ({ ...current, [wide ? 'wide' : 'compact']: true })); }
    }}><PeerIcon name="listPanel" size={14} />{needsYou ? <span className="bot-work-panel-notice" aria-hidden="true" /> : null}</button>;
  const panelContent = <aside ref={panel} id={id} inert={!open} aria-hidden={!open}
      data-motion-open={open} data-warm-entry={warmEntry.current || undefined} data-work-panel-wide={wide} hidden={!open && !paintedMode}
      className="bot-work-panel" aria-label={i18n.t('projectAgent.workPanel.title')} onKeyDown={event => {
        if (wide && event.key === 'Escape' && !event.defaultPrevented && !isImeKey(event.nativeEvent)
          && !interactionLayers.topInteractive() && panel.current?.contains(event.target as Node)) { event.preventDefault(); event.stopPropagation(); close(); }
      }}>
      <header className="bot-work-panel-head">
        <div className="matter-row-head">
          <PeerIcon name="listPanel" size={14} />
          <h2>{isZh ? '工作现场' : 'Work panel'}</h2>
          {matters.value ? <span className="matter-badge">{matters.value.activeCount} {isZh ? '活跃' : 'active'}</span> : null}
        </div>
        <div className="matter-actions">
          <button type="button" className="matter-ghost bot-work-panel-history" onClick={() => leave(onOpenHistory)}>
            <PeerIcon name="historyLog" size={13} />{isZh ? '历史' : 'History'}
          </button>
          <button ref={closeButton} type="button" className="matter-ghost matter-icon-button" aria-label={i18n.t('projectAgent.workPanel.close')}
            title={i18n.t('projectAgent.workPanel.close')} onClick={close}><PeerIcon name="close" size={14} /></button>
        </div>
      </header>
      <div className="bot-work-panel-scroll" ref={scroll}>
        {matters.error ? <ReadFailure message={i18n.t('projectAgent.workPanel.unavailable')} retry={() => void matters.reload()} i18n={i18n} /> : null}
        {matters.value && !workIndex.available && legacy.length ? <ReadFailure message={i18n.t('projectAgent.workPanel.unavailable')}
          retry={() => void onRefreshWork()} i18n={i18n} /> : null}
        {matters.value ? <MatterWorkList workspaceId={workspaceId} value={matters.value} legacy={legacy}
          selectedId={selectedMatterId} i18n={i18n} isZh={isZh} loading={matters.loading} onMore={group => void matters.loadMore(group)}
          onOpen={matter => leave(() => onOpenMatter(matter))} onOpenLegacy={sessionId => leave(() => onOpenLegacy(sessionId))}
          onClaimed={() => { void onRefreshWork(); void matters.reload(); }} />
          : matters.error ? <BotWorkMatterList key={workspaceId} groups={groups.filter(group => group.lane !== 'delivered')}
            active={open} i18n={i18n} showEmpty={false}
            actions={{ onOpenTask: value => leave(() => actions.onOpenTask(value)), onOpenBlocker: value => leave(() => actions.onOpenBlocker(value)),
              onOpenCard: card => leave(() => actions.onOpenCard(card)), onOpenGrant: value => leave(() => actions.onOpenGrant(value)),
              onOpenObjective: value => leave(() => actions.onOpenObjective(value)) }} /> : null}
      </div>
        <div className="bot-work-panel-foundation">
          <MotionDetails onToggle={event => setOutputsOpen(event.currentTarget.open)}><summary><PeerIcon name="chevronDown" size={12} />
            {i18n.t('projectAgent.workPanel.outputs')}</summary>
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
            {i18n.t('projectAgent.workPanel.references')} <span>{materials.references.length}</span></summary>
            <BotWorkMaterials materials={materials.references} i18n={i18n} onOpenTask={value => leave(() => actions.onOpenTask(value))} />
            {!materials.references.length ? <p className="bot-work-panel-note">{i18n.t('projectAgent.workPanel.emptyReferences')}</p> : null}
          </MotionDetails>
          <WorkPanelAutomations key={workspaceId} workspacePath={workspacePath} active={open} i18n={i18n}
            onOpen={() => leave(onOpenAutomations)} />
        </div>
    </aside>;
  return <div ref={layout} className="bot-main-body bot-work-layout" data-work-panel-open={open} data-work-panel-wide={wide}>
    {headerTarget ? createPortal(toggle, headerTarget) : <div className="bot-work-panel-local-trigger">{toggle}</div>}
    <div className="bot-work-primary">{children}</div>
    {overlayVisible ? <div ref={scrim} className="bot-work-panel-scrim" data-motion-open={open} aria-hidden="true" onClick={open ? close : undefined} /> : null}
    {panelContent}
  </div>;
}

function WorkPanelAutomations({ workspacePath, active, i18n, onOpen }: {
  workspacePath: string | null; active: boolean; i18n: I18nRuntime; onOpen: () => void;
}) {
  const [expanded, setExpanded] = useState(false);
  const enabled = active && expanded && !!workspacePath;
  const resource = useResourceRead(workspacePath, async () => {
    if (!workspacePath) return [];
    const items = await clientApi.automationsList({ workspacePath });
    return items.filter(item => item.definition.workspacePath === workspacePath && item.definition.status !== 'archived');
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
  return <MotionDetails className="bot-work-panel-automations" onToggle={event => setExpanded(event.currentTarget.open)}>
    <summary><PeerIcon name="chevronDown" size={12} />{i18n.locale?.startsWith('zh') ? '自动化与守望' : 'Automations and watches'}</summary>
    {resource.error ? <ReadFailure message={i18n.t('resources.readFailed')} retry={() => void reload()} i18n={i18n} />
      : workspacePath && !resource.loaded ? <p className="bot-work-panel-note" role="status">{i18n.t('resources.loading')}</p>
      : resource.value?.length ? <ul className="bot-work-panel-tree">{resource.value.map(({ definition }) =>
        <li key={definition.automationId} className="bot-work-panel-automation-name" title={definition.name}>{definition.name}</li>)}</ul>
      : <p className="bot-work-panel-note">{i18n.t(workspacePath ? 'projectAgent.workPanel.automationEmpty' : 'projectAgent.workPanel.automationScope')}</p>}
    <p className="bot-work-panel-note"><strong>{i18n.t('projectAgent.workPanel.organizeMemory')}</strong><br />
      {i18n.t('projectAgent.workPanel.organizeMemoryHint')}</p>
    <button type="button" className="bot-work-panel-text-button" onClick={onOpen}>{i18n.t('projectAgent.workPanel.openAutomations')}</button>
  </MotionDetails>;
}

export function BotWorkMatterList({ groups, active, showEmpty, i18n, actions }: {
  readonly groups: readonly WorkPanelGroup[];
  readonly active: boolean;
  readonly showEmpty: boolean;
  readonly i18n: I18nRuntime;
  readonly actions: BoardActions;
}) {
  const [expanded, setExpanded] = useState(false);
  const overflowId = useId();
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    if (!active) return;
    setNow(Date.now());
    const timer = window.setInterval(() => setNow(Date.now()), 30_000);
    return () => window.clearInterval(timer);
  }, [active]);
  if (!groups.length) return showEmpty ? <div className="bot-work-panel-empty-state">
    <h3>{i18n.t('projectAgent.workPanel.empty')}</h3><p>{i18n.t('projectAgent.workPanel.emptyHint')}</p>
  </div> : null;
  return <div className="bot-work-panel-matters">{groups.map(group => {
    const delivery = group.lane === 'delivered' ? workPanelDeliveryPreview(group.roots, expanded) : null;
    return <details open key={group.lane} className="bot-work-panel-section" data-lane={group.lane}>
      <summary><PeerIcon name="chevronDown" size={12} />{i18n.t(`projectAgent.workPanel.${group.lane}`)} <span>{group.count}</span></summary>
      <div id={delivery ? overflowId : undefined}><MatterTree nodes={delivery?.rows ?? group.roots} lane={group.lane} {...{ i18n, now, actions }} /></div>
      {delivery && delivery.remaining > 0 ? <button type="button" className="bot-work-panel-text-button bot-work-panel-more"
        aria-expanded={expanded} aria-controls={overflowId} onClick={() => setExpanded(value => !value)}>
        {i18n.t(expanded ? 'projectAgent.workPanel.showLess' : 'projectAgent.workPanel.deliveryMore', { count: delivery.remaining })}
      </button> : null}
    </details>;
  })}</div>;
}

function MatterTree({ nodes, lane, i18n, now, actions }: {
  readonly nodes: readonly WorkPanelNode[];
  readonly lane: WorkPanelLane;
  readonly i18n: I18nRuntime;
  readonly now: number;
  readonly actions: BoardActions;
}) {
  return <ul className="bot-work-panel-tree">{nodes.map(node => <li key={node.id}>
    {node.kind === 'session' ? <>
      <BotWorkSessionRow session={node.session} lane={lane} now={now} question={node.cards[0]?.content} i18n={i18n}
        onOpen={node.session.coordinationDecision ? actions.onOpenTask
          : node.cards[0] ? () => actions.onOpenCard(node.cards[0])
            : lane === 'needsYou' ? actions.onOpenBlocker : actions.onOpenTask} />
      {node.cards.slice(1).map(card => <CardLink key={card.id} card={card} i18n={i18n} onOpen={actions.onOpenCard} />)}
    </> : node.kind === 'card' ? <CardLink card={node.card} i18n={i18n} onOpen={actions.onOpenCard} />
      : node.kind === 'grant' ? <button type="button" className="bot-work-panel-link" onClick={() => actions.onOpenGrant(node.grant.grantId)}>
        <PeerIcon name="info" size={14} />{i18n.t('projectAgent.workPanel.obligationEntry', { count: node.grant.items.length })}
      </button> : <button type="button" className="bot-work-panel-link" onClick={() => actions.onOpenObjective(node.objective.objectiveId)}>
        <PeerIcon name="circle" size={14} /><span className="bot-work-panel-row-title" title={node.objective.title}>{node.objective.title}</span>
      </button>}
    {node.children.length ? <MatterTree nodes={node.children} {...{ lane, i18n, now, actions }} /> : null}
  </li>)}</ul>;
}

function CardLink({ card, onOpen, i18n }: { readonly card: WorkPanelCard; readonly onOpen: BoardActions['onOpenCard']; readonly i18n: I18nRuntime }) {
  return <button type="button" className="bot-work-panel-link" onClick={() => onOpen(card)}>
    <PeerIcon name="info" size={14} /><span><strong>{i18n.t(card.kind === 'approval' ? 'projectAgent.attention.approval' : 'projectAgent.attention.question')}</strong>
      {card.content ? <small>{card.content}</small> : null}</span>
  </button>;
}

function ReadFailure({ message, retry, i18n }: { message: string; retry?: () => void; i18n: I18nRuntime }) {
  return <div className="bot-work-panel-feedback" role="status"><p>{message}</p>
    {retry ? <button type="button" className="ui-button is-compact" onClick={retry}>{i18n.t('resources.retryRead')}</button> : null}
  </div>;
}
