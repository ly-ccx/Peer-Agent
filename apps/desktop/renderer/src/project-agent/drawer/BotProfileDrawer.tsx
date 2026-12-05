import { InterBotTimeline } from '../bot-bus/InterBotTimeline';
import type { BotNames } from '../bot-bus/presentation';
import { isGlobalBotProfile } from '@peer-agent/protocol';
import { createPortal } from 'react-dom';
import { useBotDetailWorkspace } from './useBotDetailWorkspace';
import { BotDocumentPreview } from '../conversation/BotDocumentPreview';
import { useMotionSettled } from '../../app/hooks/useMotionSettled';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { BotProfile } from '@peer-agent/protocol';
import { useCallback, useEffect, useState, useRef, type RefObject } from 'react';
import { collectFocusable } from '../../app/hooks/focusScope';
import { useBotDrawerFocus } from './useBotDrawerFocus';
import { Drawer } from '../../app/components/Drawer';
import type { ResourceConversation } from '../../workbench/resourceConversationState';
import { useResourceWorkspace } from '../../workbench/ResourceWorkspaceContext';
import { useMotionAllowed } from '../../app/hooks/useMotionAllowed';
import { watchVisualMotion } from '../../app/state/visualMotion';
import { botSwitchViewCache } from '../state/botSwitchViewCache';
import { readBotDetails } from '../state/botDetails';
import { clientApi } from '../../clientApi';
import { useResourceRead } from '../../ui/resources/useResourceState';
import { EvidenceView } from './EvidenceView';
import { PeerIcon } from '../../ui/icons';
import {
  drawerLayout,
  readMemoryItems,
  resizeDrawer,
  type DrawerMemory,
  type DrawerSession,
  type DrawerSettingsTab,
} from '../state/drawerState';
import { BotDrawerResizer } from './BotDrawerResizer';
import { HistorySheet, type HistoryConversation } from '../HistorySheet';
import { AgentProcessView } from './AgentProcessView';
import type { BotCapabilitiesState } from '../state/useBotCapabilities';
import type { BotModelsControlState } from '../state/useBotModels';
import { BotDrawerSegments } from './BotDrawerSegments';
import type { BotInspect } from './agentProcess';
import { BotCapabilitiesTab } from './BotCapabilitiesTab';
import { BotSettingsTab } from './BotSettingsTab';
import { MemoryTab } from './MemoryTab';
import { BotRulesAndPermissions } from '../workspace/BotRulesAndPermissions';
import { ObjectivesTab } from './ObjectivesTab';
import { BotPolicyFields } from './BotPolicyFields';
import { BotModelFeedback } from '../BotModelFeedback';
import { BotAccessControl } from '../BotAccessControl';
import { mergeTaskDetail } from '../state/taskDetailState';
import { useTaskReport } from '../state/useTaskReport';
import type { TaskConversationContext, TaskConversationRequest } from '../state/taskConversationState';
import { ConversationSceneDrawer, SessionDetail } from './SessionDetail';
import { TasksTab, type ClassicGoalRow } from './TasksTab';
import '../styles/bot-drawer.css';
import '../styles/bot-settings.css';

const TABS = ['general', 'brain', 'memory', 'permissions'] as const satisfies readonly DrawerSettingsTab[];

export function BotProfileDrawer({
  workspaceId,
  profile,
  modelControls,
  capabilities,
  memory,
  locateSessionId,
  inspect = null,
  onRestoreInspect,
  onReplyDetailsTarget,
  sessions,
  sessionsAvailable,
  onRefreshSessions,
  onCloseInspect,
  triggerRef,
  i18n,
  isZh,
  onMemory,
  onProfile,
  onDeleted,
  onOpenConversation,
  onOpenAutomations,
  onOpenRules,
  onOpenSettings,
  onOpenCapabilities,
  onOpenTask,
  taskContext,
  onTaskConversation,
  replayEntrance = true,
  botBusNames,
  botBusReveal = 0,
  onBotBusRevealed,
}: {
  readonly workspaceId: string;
  readonly profile: BotProfile;
  readonly modelControls: BotModelsControlState;
  readonly capabilities: BotCapabilitiesState;
  readonly memory: DrawerMemory;
  readonly locateSessionId: string | null;
  readonly inspect?: BotInspect | null;
  readonly onRestoreInspect: (inspect: BotInspect) => void;
  readonly onReplyDetailsTarget?: (node: HTMLDivElement | null) => void;
  readonly sessions: readonly DrawerSession[];
  readonly sessionsAvailable: boolean;
  readonly onRefreshSessions: () => Promise<void>;
  readonly onCloseInspect: () => void;
  readonly triggerRef: RefObject<HTMLElement | null>;
  readonly i18n: I18nRuntime;
  readonly isZh: boolean;
  readonly onMemory: (memory: DrawerMemory) => void;
  readonly onProfile: (profile: BotProfile) => void;
  readonly onDeleted: () => void;
  readonly onOpenConversation?: (conversationId: string) => void;
  readonly onOpenAutomations?: () => void;
  readonly onOpenRules?: () => void;
  readonly onOpenSettings?: () => void;
  readonly onOpenCapabilities?: () => void;
  readonly onOpenTask?: (sessionId: string) => void;
  readonly taskContext: TaskConversationContext | null;
  readonly onTaskConversation: (request: Omit<TaskConversationRequest, 'id'>) => void;
  readonly replayEntrance?: boolean;
  readonly botBusNames?: BotNames;
  readonly botBusReveal?: number;
  readonly onBotBusRevealed?: () => void;
}) {
  const detailTitle = inspect ? i18n.t(inspect.evidence ? 'projectAgent.evidence.title' : inspect.replyId ? 'projectAgent.chat.context.title' : 'projectAgent.chat.openProcess') : profile.displayName;
  const workspace = useBotDetailWorkspace(workspaceId, memory, inspect, detailTitle, onRestoreInspect);
  const resources = useResourceWorkspace();
  const independent = !!resources && !inspect;
  const embedded = !!workspace;
  const visible = memory.open && (!embedded || workspace.detailsVisible);
  const motionEnabled = useMotionAllowed();
  const [width, setWidth] = useState(() => (typeof window === 'undefined' ? 1200 : window.innerWidth));
  const [path, setPath] = useState(modelControls.path ?? '');
  const [pathExists, setPathExists] = useState(modelControls.pathExists);
  const [rebinding, setRebinding] = useState(false);
  const [rebindFeedback, setRebindFeedback] = useState<{ readonly kind: 'error' | 'success'; readonly message: string } | null>(null);
  const [history, setHistory] = useState<readonly HistoryConversation[]>([]);
  const [goals, setGoals] = useState<readonly ClassicGoalRow[]>([]);
  const [historyId, setHistoryId] = useState<string | null>(null);
  const [classicScene, setClassicScene] = useState<Pick<ResourceConversation, 'conversationId' | 'title' | 'task'> | null>(null);
  useEffect(() => { setClassicScene(null); }, [memory.tab, memory.sessionId, inspect?.replyId, inspect?.evidence?.evidenceRef]);
  const layout = drawerLayout(width);
  const reserveProfileWidth = resources?.reserveProfileWidth;
  useEffect(() => {
    reserveProfileWidth?.(independent && memory.open && layout === 'push' ? (memory.width ?? 414) : 0);
    return () => reserveProfileWidth?.(0);
  }, [reserveProfileWidth, independent, memory.open, memory.width, layout]);
  const [dockPhase, setDockPhase] = useState<'off' | 'in' | 'on' | 'out'>(!memory.open ? 'off' : replayEntrance ? 'in' : 'on');
  const bodyRef = useRef<HTMLDivElement>(null);
  const dockRef = useRef<HTMLElement>(null), paneRef = useRef<HTMLDivElement>(null);
  const paneSettled = useMotionSettled(paneRef, memory.open && !inspect, memory.tab);
  const previousInspect = useRef(inspect);
  useEffect(() => {
    let frame: number | undefined;
    if (visible && previousInspect.current !== inspect) {
      if (previousInspect.current?.evidence && inspect?.replyId && !inspect.evidence) {
        const restore = () => {
          const reply = bodyRef.current?.querySelector<HTMLElement>('.bot-reply-details');
          if (!reply) return false;
          for (const target of [...reply.querySelectorAll<HTMLElement>('summary'), ...collectFocusable(reply)]) {
            // Closed native disclosures can retain geometry. Native focus is
            // the final check that this control can receive the return.
            target.focus({ preventScroll: true });
            if (document.activeElement === target) return true;
          }
          return false;
        };
        if (!restore()) frame = requestAnimationFrame(() => {
          // A nested portal may commit after its parent effect. A later human
          // focus choice wins; retry only while the removed Back left body active.
          if (document.activeElement === document.body) restore();
        });
      } else if (inspect) {
        bodyRef.current?.querySelector<HTMLElement>('.bot-drawer-close')?.focus({ preventScroll: true });
      } else if (previousInspect.current) {
        bodyRef.current?.querySelector<HTMLElement>('[role=tab][aria-selected=true]')?.focus({ preventScroll: true });
      }
    }
    previousInspect.current = inspect;
    return () => { if (frame !== undefined) cancelAnimationFrame(frame); };
  }, [inspect, visible]);
  const close = () => {
    // A live reply can become a durable message while the drawer is open.
    // Restore its current footer, rather than a detached streaming button.
    if (inspect?.replyId && !triggerRef.current?.isConnected) {
      const replyId = bodyRef.current?.querySelector<HTMLElement>('[data-reply-id]')?.dataset.replyId;
      if (replyId) triggerRef.current = document.querySelector<HTMLButtonElement>(`#${CSS.escape(`bot-msg-${replyId}`)} .bot-reply-context > button`);
      if (!triggerRef.current) {
        triggerRef.current = document.querySelector<HTMLElement>('.bot-thread');
        if (triggerRef.current) triggerRef.current.tabIndex = -1;
      }
    }
    const opener = triggerRef.current;
    const focusInDrawer = bodyRef.current?.contains(document.activeElement) || document.activeElement === document.body;
    onMemory({ ...memory, open: false });
    if (opener && focusInDrawer) requestAnimationFrame(() => {
      // The closing dock becomes inert before the next frame. Restore from the document only
      // if focus has not already moved to a live control.
      if (document.activeElement === document.body && opener.isConnected && !opener.closest('[inert]')) {
        opener.focus({ preventScroll: true });
      }
    });
  };
  useBotDrawerFocus(!embedded && (independent || layout === 'push') && memory.open, bodyRef, triggerRef, close);
  const selected = sessions.find((session) => session.sessionId === memory.sessionId) ?? null;
  const reportRead = useTaskReport(workspaceId, memory.sessionId, visible, selected?.status, sessionsAvailable,
    `${selected?.sourceRevision || ''}:${selected?.observationRevision || ''}`);
  const taskDetail = mergeTaskDetail(selected, reportRead.detail);

  useEffect(() => {
    const onResize = () => setWidth(window.innerWidth);
    window.addEventListener('resize', onResize);
    return () => window.removeEventListener('resize', onResize);
  }, []);

  useEffect(() => {
    if (embedded || !independent && layout !== 'push') return undefined;
    if (memory.open) {
      if (!motionEnabled) {
        setDockPhase('on');
        return undefined;
      }
      // 入场必须先把「收起态」真正渲染出去，再加 is-open 触发 width 过渡。
      // dock 是从 null 首次挂载的：setDockPhase('in') 与随后的终态更新若落在
      // 同一批样式失效窗口内，过渡起点 width:0 从未被提交，浏览器直接画终态，
      // 表现为面板瞬间蹦出。双 rAF 保证起始帧完成布局与绘制后再切终态。
      setDockPhase(current => current === 'on' ? 'on' : 'in');
      let inner = 0;
      const outer = requestAnimationFrame(() => {
        inner = requestAnimationFrame(() => setDockPhase('on'));
      });
      return () => {
        cancelAnimationFrame(outer);
        cancelAnimationFrame(inner);
      };
    }
    setDockPhase((current) => (current === 'off' ? 'off' : 'out'));
    return undefined;
  }, [embedded, independent, layout, memory.open, motionEnabled]);

  useEffect(() => {
    if (dockPhase !== 'out') return undefined;
    if (!motionEnabled) {
      setDockPhase('off');
      return undefined;
    }
    let animations: Animation[] = [];
    try { animations = dockRef.current?.getAnimations?.() ?? []; } catch { /* Static close. */ }
    const motion = watchVisualMotion(animations, () => setDockPhase('off'));
    return motion.cancel;
  }, [dockPhase, motionEnabled]);


  useEffect(() => {
    setRebindFeedback(null);
    setRebinding(false);
  }, [workspaceId]);

  useEffect(() => {
    setPath(modelControls.path ?? '');
    setPathExists(modelControls.pathExists);
  }, [modelControls.path, modelControls.pathExists]);

  const conflictsVisible = visible && !inspect;
  const conflicts = useResourceRead(conflictsVisible ? workspaceId : null, async () => {
    const result = await clientApi.projectMemoryList({ workspaceId, status: 'conflicted' });
    return Boolean(result.ok && result.policy?.useMemory && result.items?.some(item => item.status === 'conflicted'));
  }, conflictsVisible);
  const generalVisible = conflictsVisible && memory.tab === 'general' && !isGlobalBotProfile(profile);
  const responsibility = useResourceRead(generalVisible ? workspaceId : null, async () => {
    const result = await clientApi.projectMemoryList({ workspaceId, kind: 'responsibility' });
    if (!result.ok || !result.policy?.useMemory || result.policy.rootStatus.readOnly) return '';
    return readMemoryItems(result.items).find(item => item.kind === 'responsibility')?.text ?? '';
  }, generalVisible);
  useEffect(() => {
    if (!conflictsVisible) return;
    return clientApi.onProjectAgentChanged(event => {
      if (event.workspaceIds?.length && !event.workspaceIds.includes(workspaceId)) return;
      void conflicts.reload();
      if (generalVisible) void responsibility.reload();
    });
  }, [conflictsVisible, generalVisible, workspaceId, conflicts.reload, responsibility.reload]);

  const handleRebindFolder = async () => {
    if (rebinding) return;
    setRebinding(true);
    setRebindFeedback(null);
    try {
      const result = await clientApi.projectAgentRebindFolder({ workspaceId });
      if (!result?.ok) {
        if (result?.code === 'CANCELLED') return;
        const key = result?.code === 'PATH_TAKEN'
          ? 'projectAgent.drawer.rebindError.pathTaken'
          : result?.code === 'FOLDER_NOT_FOUND' || result?.code === 'INVALID_PATH'
            ? 'projectAgent.drawer.rebindError.notFound'
            : 'projectAgent.drawer.rebindError.failed';
        setRebindFeedback({ kind: 'error', message: i18n.t(key) });
        return;
      }
      if (!result.unchanged) {
        readBotDetails.invalidate(workspaceId);
        botSwitchViewCache.get(workspaceId)?.bindPath(result.path);
      }
      if (typeof result.path === 'string') setPath(result.path);
      setPathExists(result.pathExists ?? true);
      if (result.profile) onProfile(result.profile);
      if (!result.unchanged) {
        setRebindFeedback({ kind: 'success', message: i18n.t('projectAgent.drawer.rebindSuccess') });
      }
    } catch {
      setRebindFeedback({ kind: 'error', message: i18n.t('projectAgent.drawer.rebindError.failed') });
    } finally {
      setRebinding(false);
    }
  };

  useEffect(() => {
    if (!memory.open || !path) {
      setHistory([]);
      setGoals([]);
      return undefined;
    }
    let cancelled = false;
    void clientApi.projectAgentListHistory({ workspaceId, workspacePath: path }).then((result) => {
      if (cancelled || !result?.ok) return;
      setHistory(Array.isArray(result.history) ? result.history : []);
      setGoals(Array.isArray(result.goals) ? result.goals : []);
    }).catch(() => {
      if (!cancelled) {
        setHistory([]);
        setGoals([]);
      }
    });
    return () => {
      cancelled = true;
    };
  }, [memory.open, path, workspaceId]);

  if (!embedded && !independent && (layout === 'cover' ? !memory.open : dockPhase === 'off')) return null;

  const settingsTab = TABS.find(tab => tab === memory.tab);
  const selectTab = (tab: DrawerSettingsTab) => {
    if (tab !== memory.tab && bodyRef.current) bodyRef.current.scrollTop = 0;
    onMemory({ ...memory, open: true, tab, sessionId: null, objectiveId: undefined });
  };
  const body = (requestClose = close) => (
    <div className="bot-drawer-body" ref={bodyRef}>
      <div className="bot-detail-content" hidden={embedded && !!classicScene} inert={embedded && !!classicScene}>
      <div className={`bot-drawer-chrome${!inspect ? ' bot-drawer-chrome--bar' : ''}`} hidden={embedded && !!inspect?.replyId && !inspect.evidence}>
        {!embedded && inspect ? <header className="bot-drawer-head">
          <p>{i18n.t(inspect.evidence ? 'projectAgent.evidence.title' : inspect.replyId ? 'projectAgent.chat.context.title' : 'projectAgent.chat.openProcess')}</p>
          <button
            type="button"
            className="ui-button bot-drawer-close"
            aria-label={i18n.t('projectAgent.drawer.close')}
            onClick={requestClose}
          >
            <PeerIcon name="close" size={16} />
          </button>
        </header> : null}
        {inspect && (inspect.evidence || !inspect.replyId) && !workspace?.detailParent ? (
          <button className="bot-inspect-back" type="button" onClick={onCloseInspect}>
            {i18n.t(inspect.replyId ? 'projectAgent.chat.context.back' : 'projectAgent.drawer.inspectBack')}
          </button>
        ) : !inspect ? (
          <div className="bot-drawer-bar">
            {memory.tab === 'watch' ? <h2 className="bot-drawer-watch-title">{i18n.t('projectAgent.drawer.watchDetail')}</h2> : <BotDrawerSegments
              workspaceId={workspaceId}
              selected={settingsTab}
              items={TABS.map(id => ({ id, label: i18n.t(`projectAgent.drawer.tab.${id}`),
                notice: id === 'memory' && conflicts.value ? i18n.t('projectAgent.drawer.memory.status.conflicted') : undefined }))}
              onChange={selectTab}
            />}
            {!embedded ? (
              <button
                type="button"
                className="ui-button bot-drawer-close"
                aria-label={i18n.t('projectAgent.drawer.close')}
                onClick={requestClose}
              >
                <PeerIcon name="close" size={16} />
              </button>
            ) : null}
          </div>
        ) : null}
      </div>
      {inspect?.evidence ? <EvidenceView evidence={inspect.evidence} i18n={i18n} workspaceId={workspaceId} fromDetail={workspace?.detail?.target} /> : null}
      {inspect?.rounds ? <AgentProcessView rounds={inspect.rounds} i18n={i18n} /> : null}
      {inspect?.replyId ? <div className="bot-reply-details-slot" hidden={Boolean(inspect.evidence)} ref={onReplyDetailsTarget} /> : null}
      {!inspect ? <div ref={paneRef} key={memory.tab} id={`bot-pane-${workspaceId}`} role={settingsTab ? 'tabpanel' : undefined} aria-labelledby={settingsTab ? `bot-tab-${workspaceId}-${settingsTab}` : undefined} tabIndex={0} className={`bot-drawer-pane${paneSettled ? '' : ' motion-enter-fade'}`}>
      {memory.tab === 'tasks' && !sessionsAvailable ? <p role="status">{i18n.t('projectAgent.chat.work.unavailableHint')}</p> : null}
      {memory.tab === 'tasks' && sessionsAvailable && !taskDetail ? (
        <TasksTab
          workspaceId={workspaceId}
          workspacePath={path}
          onOpenBot={() => onTaskConversation({})}
          onOpenSession={session => {
            if (!session.conversationId) return;
            setClassicScene({ conversationId: session.conversationId, title: session.title,
              task: session.planId ? { sessionId: session.sessionId, planId: session.planId } : undefined });
          }}
          sessions={sessions}
          onOpenObjective={(objectiveId) => onMemory({...memory,tab:'watch',sessionId:null,objectiveId})}
          history={history}
          goals={goals}
          onResume={async (sessionId) => {
            const result = await clientApi.projectAgentResumeSession({ workspaceId, sessionId, requestId: crypto.randomUUID() });
            if (!result.ok) throw new Error(result.code || 'resume failed');
            await onRefreshSessions();
          }}
          selectedId={memory.sessionId}
          i18n={i18n}
          onSelect={(sessionId) => onMemory({ ...memory, open: true, tab: 'tasks', sessionId })}
          onOpenHistory={setHistoryId}
          onOpenClassic={(goal) => {
            if (!goal.conversationId) return;
            if (resources) {
              resources.openConversation({ workspaceId, workspacePath: path, conversationId: goal.conversationId, title: goal.title,
                onOpenBot: () => onTaskConversation({}) });
              return;
            }
            onOpenConversation?.(goal.conversationId);
            setClassicScene({ conversationId: goal.conversationId, title: goal.title });
          }}
        />
      ) : null}
      {visible && botBusNames && memory.tab === 'tasks' && !memory.sessionId && (
        <InterBotTimeline i18n={i18n} names={botBusNames} reveal={botBusReveal} visible={!classicScene} onRevealed={onBotBusRevealed} />
      )}
      {memory.tab === 'tasks' && memory.sessionId && taskDetail ? (
        <SessionDetail key={memory.sessionId}
          embedded={embedded}
          onSelect={sessionId=>onMemory({...memory,open:true,tab:'tasks',sessionId})}
          workspaceId={workspaceId}
          workspacePath={path}
          session={sessionsAvailable ? taskDetail! : { ...taskDetail!, status: 'unavailable', statusLabel: i18n.t('projectAgent.chat.work.unavailable') }}
          reportState={reportRead.state}
          hasReadReport={Boolean(reportRead.detail)}
          onRetryReport={reportRead.refresh}
          onRefreshSessions={onRefreshSessions}
          i18n={i18n}
          isZh={isZh}
          botName={profile.displayName}
          context={taskContext?.sessionId === memory.sessionId ? taskContext : null}
          onBack={() => onMemory({ ...memory, sessionId: null })}
          onConversation={onTaskConversation}
        />
      ) : null}
      {memory.tab === 'watch' ? (
        <ObjectivesTab key={workspaceId} workspaceId={workspaceId} workspacePath={path} i18n={i18n} selectedId={memory.objectiveId}
          onOpenSession={(sessionId) => {
            if (onOpenTask) {
              onMemory({ ...memory, open: false, sessionId: null });
              onOpenTask(sessionId);
              return;
            }
            onMemory({ ...memory, tab: 'tasks', sessionId });
          }} onOpenAutomations={onOpenAutomations} />
      ) : null}
      {memory.tab === 'brain' ? (
        <div className="bot-drawer-tab bot-brain-tab">
          <BotPolicyFields profile={profile} onProfile={onProfile} models={modelControls.models} views={modelControls.views} busy={modelControls.busy} i18n={i18n}
            modelFeedback={modelControls}
            feedback={<BotModelFeedback state={modelControls} i18n={i18n} showSaving={false} />}
            onChange={patch => patch.modelPolicy ? modelControls.save(patch.modelPolicy) : undefined} />
          <BotCapabilitiesTab capabilities={capabilities} i18n={i18n}
            onOpenGlobalPlugins={onOpenCapabilities} onOpenPermissions={() => selectTab('permissions')} />
        </div>
      ) : null}
      {memory.tab === 'memory' && visible ? (
        <div className="bot-memory-pane"><MemoryTab workspaceId={workspaceId} global={isGlobalBotProfile(profile)} i18n={i18n} /></div>
      ) : null}
      {memory.tab === 'permissions' && visible ? (
        <div className="bot-drawer-tab bot-permissions-tab">
          <BotAccessControl workspaceId={workspaceId} i18n={i18n} variant="segments" />
          {onOpenRules && <BotRulesAndPermissions workspaceId={workspaceId}
            conversationId={profile.agentConversationId} i18n={i18n} onOpenChat={close} onOpenGlobal={() => onOpenRules()} />}
        </div>
      ) : null}
      {memory.tab === 'general' ? (
        <BotSettingsTab workspaceId={workspaceId} profile={profile} i18n={i18n}
          onProfile={onProfile} onDeleted={onDeleted} onOpenSettings={onOpenSettings}
          responsibility={responsibility.value || undefined}
          folder={{ path, pathExists, rebinding, feedback: rebindFeedback, onRebind: handleRebindFolder,
            onReveal: () => { if (path) void clientApi.openPath(path, path, { mode: 'reveal', target: 'self' }); } }} />
      ) : null}
      </div> : null}
      {locateSessionId ? <span className="bot-drawer-sr" data-locate-session={locateSessionId} /> : null}
      </div>
      <HistorySheet
        open={historyId !== null}
        workspaceId={workspaceId}
        items={history}
        i18n={i18n}
        onClose={() => setHistoryId(null)}
        onContinued={() => setHistoryId(null)}
      />
      {classicScene ? (
        <ConversationSceneDrawer
          embedded={embedded}
          workspaceId={workspaceId}
          workspacePath={path}
          conversationId={classicScene.conversationId}
          title={classicScene.title}
          task={classicScene.task}
          i18n={i18n}
          isZh={isZh}
          onClose={() => setClassicScene(null)}
          onOpenBot={() => { setClassicScene(null); onTaskConversation({}); }}
        />
      ) : null}
    </div>
  );

  if (embedded) return workspace.detailTarget ? createPortal(
    <BotDocumentPreview workspaceId={workspaceId} i18n={i18n} fromDetail={workspace.detail?.target}>{body()}</BotDocumentPreview>, workspace.detailTarget,
  ) : null;

  if (!independent && layout === 'cover') {
    return (
      <Drawer
        onClose={close}
        restoreFocusRef={triggerRef}
        ariaLabel={i18n.t(inspect?.replyId ? 'projectAgent.chat.context.title' : 'projectAgent.drawer.title')}
        panelClassName="bot-drawer-panel"
      >
        {({ requestClose }) => body(requestClose)}
      </Drawer>
    );
  }

  return (
    <div className={`bot-drawer-dock-frame${dockPhase === 'on' ? ' is-open' : ''}`} inert={!memory.open}
      aria-hidden={!memory.open} data-drawer-cover={independent && layout === 'cover'}>
      <BotDrawerResizer
        enabled={memory.open && dockPhase === 'on' && layout === 'push'}
        width={memory.width}
        isZh={isZh}
        onResize={(next) => onMemory(resizeDrawer(memory, next))}
      />
      <aside ref={dockRef}
        className={`bot-drawer-dock${dockPhase === 'on' ? ' is-open' : ''}`}
        style={memory.width === undefined ? undefined : { ['--pa-drawer-width' as string]: `${memory.width}px` }}
        aria-label={i18n.t(inspect?.replyId ? 'projectAgent.chat.context.title' : 'projectAgent.drawer.title')}
        inert={!memory.open}
        aria-hidden={!memory.open}
      >
        <BotDocumentPreview workspaceId={workspaceId} i18n={i18n}>{body()}</BotDocumentPreview>
      </aside>
    </div>
  );
}
