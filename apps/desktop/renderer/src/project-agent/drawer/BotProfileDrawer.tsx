import { InterBotTimeline } from '../bot-bus/InterBotTimeline';
import type { BotNames } from '../bot-bus/presentation';
import { isGlobalBotProfile } from '@peer-agent/protocol';
import { createPortal } from 'react-dom';
import { useBotDetailWorkspace } from './useBotDetailWorkspace';
import { BotDocumentPreview } from '../conversation/BotDocumentPreview';
import { useMotionSettled } from '../../app/hooks/useMotionSettled';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { BotProfile, RuntimeBinding } from '@peer-agent/protocol';
import { useCallback, useEffect, useMemo, useState, useRef, type RefObject } from 'react';
import { collectFocusable, focusWithoutScroll } from '../../app/hooks/focusScope';
import { useBotDrawerFocus } from './useBotDrawerFocus';
import { Drawer } from '../../app/components/Drawer';
import { useResourceWorkspaceActions } from '../../workbench/ResourceWorkspaceContext';
import { useMotionAllowed } from '../../app/hooks/useMotionAllowed';
import { watchVisualMotion } from '../../app/state/visualMotion';
import { botSwitchViewCache } from '../state/botSwitchViewCache';
import { readBotDetails } from '../state/botDetails';
import { clientApi } from '../../clientApi';
import { useResourceRead } from '../../ui/resources/useResourceState';
import { EvidenceView } from './EvidenceView';
import { PeerIcon } from '../../ui/icons';
import {
  DRAWER_WIDTH,
  drawerLayout,
  readMemoryItems,
  resizeDrawer,
  type DrawerMemory,
  type DrawerSettingsTab,
} from '../state/drawerState';
import { BotDrawerResizer } from './BotDrawerResizer';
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
import { formatReplyThreadCount } from '../conversation/ReplyThreadBar';
import '../styles/bot-drawer.css';
import '../styles/bot-settings.css';

const TABS = ['general', 'brain', 'memory', 'permissions'] as const satisfies readonly DrawerSettingsTab[];

export function BotProfileDrawer({
  workspaceId,
  profile,
  activeRuntimeBinding = null,
  sidebarWidth,
  modelControls,
  capabilities,
  memory,
  inspect = null,
  replyThreadCount,
  onRestoreInspect,
  onReplyDetailsTarget,
  onReplyThreadTarget,
  onCloseInspect,
  triggerRef,
  i18n,
  isZh,
  onMemory,
  onProfile,
  onDeleted,
  onOpenAutomations,
  onOpenRules,
  onOpenSettings,
  onOpenCapabilities,
  onOpenTask,
  replayEntrance = true,
  botBusNames,
  botBusReveal = 0,
  onBotBusRevealed,
}: {
  readonly workspaceId: string;
  readonly profile: BotProfile;
  readonly activeRuntimeBinding?: RuntimeBinding | null;
  readonly modelControls: BotModelsControlState;
  readonly capabilities: BotCapabilitiesState;
  readonly sidebarWidth: number;
  readonly memory: DrawerMemory;
  readonly inspect?: BotInspect | null;
  readonly replyThreadCount?: number;
  readonly onRestoreInspect: (inspect: BotInspect) => void;
  readonly onReplyDetailsTarget?: (node: HTMLDivElement | null) => void;
  readonly onReplyThreadTarget?: (node: HTMLDivElement | null) => void;
  readonly onCloseInspect: () => void;
  readonly triggerRef: RefObject<HTMLElement | null>;
  readonly i18n: I18nRuntime;
  readonly isZh: boolean;
  readonly onMemory: (memory: DrawerMemory) => void;
  readonly onProfile: (profile: BotProfile) => void;
  readonly onDeleted: () => void;
  readonly onOpenAutomations?: () => void;
  readonly onOpenRules?: () => void;
  readonly onOpenSettings?: () => void;
  readonly onOpenCapabilities?: () => void;
  readonly onOpenTask?: (sessionId: string) => void;
  readonly replayEntrance?: boolean;
  readonly botBusNames?: BotNames;
  readonly botBusReveal?: number;
  readonly onBotBusRevealed?: () => void;
}) {
  const detailTitle = inspect
    ? i18n.t(
      inspect.evidence
        ? 'projectAgent.evidence.title'
        : inspect.replyThreadId
          ? 'projectAgent.chat.replyThread.drawerTitle'
          : inspect.replyId
            ? 'projectAgent.chat.context.title'
            : 'projectAgent.chat.openProcess',
    )
    : profile.displayName;
  const detailBadge = inspect?.replyThreadId && !inspect.evidence && replyThreadCount !== undefined
    ? formatReplyThreadCount(replyThreadCount, i18n)
    : undefined;
  const workspace = useBotDetailWorkspace(workspaceId, memory, inspect, detailTitle, onRestoreInspect, detailBadge);
  // Subscribe only to stable actions so opening/closing the right resource pane never re-renders the drawer.
  const resources = useResourceWorkspaceActions();
  const independent = !!resources && !inspect;
  const embedded = !!workspace;
  const visible = memory.open && (!embedded || workspace.detailsVisible);
  const motionEnabled = useMotionAllowed();
  const [width, setWidth] = useState(() => (typeof window === 'undefined' ? 1200 : window.innerWidth));
  const [path, setPath] = useState(modelControls.path ?? '');
  const [pathExists, setPathExists] = useState(modelControls.pathExists);
  const [rebinding, setRebinding] = useState(false);
  const [rebindFeedback, setRebindFeedback] = useState<{ readonly kind: 'error' | 'success'; readonly message: string } | null>(null);
  const layout = drawerLayout(width, sidebarWidth, memory.width);
  const resourceCover = independent && layout === 'cover';
  const docked = !embedded && (independent || layout === 'push');
  const reserveProfileWidth = resources?.reserveProfileWidth;
  useEffect(() => {
    reserveProfileWidth?.(independent && memory.open && layout === 'push' ? (memory.width ?? DRAWER_WIDTH) : 0);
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
    const replyId = inspect?.replyId ?? null;
    const replyThreadId = inspect?.replyThreadId ?? null;
    const opener = triggerRef.current;
    const focusInDrawer = bodyRef.current?.contains(document.activeElement) || document.activeElement === document.body;
    onMemory({ ...memory, open: false });
    if (!focusInDrawer) return;
    // The close click leaves focus on the drawer button. That button becomes
    // inert in the same commit, and the browser may still report it on the next
    // frame. Look up the reply's current details control after that commit.
    const restore = () => {
      if (replyId || replyThreadId) {
        const messageId = replyThreadId ?? replyId!;
        const root = document.getElementById(`bot-msg-${messageId}`)?.closest<HTMLElement>('.bot-reply, .bot-system');
        // A finished reply replaces the streaming footer with the action bar.
        const selector = replyThreadId
          ? '.bot-reply-thread-bar'
          : '.bot-message-action-details, .bot-trace-inline, .bot-reply-context > button, .bot-recovery-history-body > button';
        const footer = root?.querySelector<HTMLElement>(selector) ?? null;
        let target: HTMLElement | null = footer?.isConnected ? footer : null;
        if (!target) {
          target = document.querySelector<HTMLElement>('.bot-thread');
          if (target) target.tabIndex = -1;
        }
        if (!target || !target.isConnected || target.closest('[inert]') || document.activeElement === target) return;
        triggerRef.current = target;
        focusWithoutScroll(target);
        return;
      }
      const active = document.activeElement;
      const stillOurs = active === document.body
        || (bodyRef.current?.contains(active) ?? false)
        || (active instanceof Element && active.closest('[inert]') !== null);
      if (!stillOurs || !opener?.isConnected || opener.closest('[inert]')) return;
      focusWithoutScroll(opener);
    };
    requestAnimationFrame(restore);
  };
  // A closed dock has no focus root until the entry transition mounts its body.
  useBotDrawerFocus(docked && memory.open && dockPhase === 'on', bodyRef, triggerRef, close, resourceCover);
  useEffect(() => {
    const onResize = () => setWidth(window.innerWidth);
    window.addEventListener('resize', onResize);
    return () => window.removeEventListener('resize', onResize);
  }, []);

  useEffect(() => {
    if (!docked) return undefined;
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
  }, [docked, memory.open, motionEnabled]);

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

  const conflictsVisible = visible && !inspect && memory.tab !== 'watch' && memory.tab !== 'timeline';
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

  const onRevealFolder = useCallback(() => {
    if (path) void clientApi.openPath(path, path, { mode: 'reveal', target: 'self' });
  }, [path]);
  const folderProp = useMemo(
    () => ({ path, pathExists, rebinding, feedback: rebindFeedback, onRebind: handleRebindFolder, onReveal: onRevealFolder }),
    // handleRebindFolder captures current state; re-create only when folder state changes
    [path, pathExists, rebinding, rebindFeedback, onRevealFolder],
  );

  // When the profile drawer is fully closed (off), never render heavy settings/objectives/policy tabs.
  if (!embedded && (docked ? dockPhase === 'off' : !memory.open)) return null;

  const utilityTitle = memory.tab === 'watch' ? i18n.t('projectAgent.drawer.watchDetail')
    : memory.tab === 'timeline' ? i18n.t('projectAgent.drawer.leaseTimeline') : null;
  const settingsTab = utilityTitle ? undefined : TABS.find(tab => tab === memory.tab) ?? 'general';
  const selectTab = (tab: DrawerSettingsTab) => {
    const scroller = bodyRef.current?.querySelector<HTMLElement>(':scope > .bot-detail-content');
    if (tab !== memory.tab && scroller) scroller.scrollTop = 0;
    onMemory({ ...memory, open: true, tab, sessionId: null, objectiveId: undefined });
  };
  const body = (requestClose = close) => (
    <div className={resourceCover ? 'bot-drawer-body bot-drawer-panel' : 'bot-drawer-body'} ref={bodyRef}>
      <div className={`bot-drawer-chrome${!inspect ? ' bot-drawer-chrome--bar' : ''}`} hidden={embedded && Boolean(inspect?.replyId || inspect?.replyThreadId) && !inspect?.evidence}>
        {!embedded && inspect ? <header className="bot-drawer-head">
          <div className="bot-drawer-head-group">
            <p>{detailTitle}</p>
            {detailBadge ? <span className="bot-reply-thread-drawer-badge">{detailBadge}</span> : null}
          </div>
          <button
            type="button"
            className="ui-button bot-drawer-close"
            aria-label={i18n.t('projectAgent.drawer.close')}
            onClick={requestClose}
          >
            <PeerIcon name="close" size={16} />
          </button>
        </header> : null}
        {!inspect ? (
          <div className="bot-drawer-bar">
            {utilityTitle ? <h2 className="bot-drawer-watch-title">{utilityTitle}</h2> : <BotDrawerSegments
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
      <div className="bot-detail-content">
      {inspect && (inspect.evidence || (!inspect.replyId && !inspect.replyThreadId)) && !workspace?.detailParent ? (
        <button className="bot-inspect-back" type="button" onClick={onCloseInspect}>
          {i18n.t(inspect.replyId ? 'projectAgent.chat.context.back' : 'projectAgent.drawer.inspectBack')}
        </button>
      ) : null}
      {inspect?.evidence ? <EvidenceView evidence={inspect.evidence} i18n={i18n} workspaceId={workspaceId} fromDetail={workspace?.detail?.target} /> : null}
      {inspect?.rounds ? <AgentProcessView rounds={inspect.rounds} i18n={i18n} /> : null}
      {inspect?.replyId ? <div className="bot-reply-details-slot" hidden={Boolean(inspect.evidence)} ref={onReplyDetailsTarget} /> : null}
      {inspect?.replyThreadId ? <div className="bot-reply-thread-slot" hidden={Boolean(inspect.evidence)} ref={onReplyThreadTarget} /> : null}
      {!inspect ? <div ref={paneRef} key={memory.tab} id={`bot-pane-${workspaceId}`} role={settingsTab ? 'tabpanel' : undefined} aria-labelledby={settingsTab ? `bot-tab-${workspaceId}-${settingsTab}` : undefined} tabIndex={0} className={`bot-drawer-pane${paneSettled ? '' : ' motion-enter-fade'}`}>
      {visible && botBusNames && memory.tab === 'timeline' && (
        <InterBotTimeline i18n={i18n} names={botBusNames} reveal={botBusReveal} visible onRevealed={onBotBusRevealed} />
      )}
      {memory.tab === 'watch' ? (
        <ObjectivesTab key={workspaceId} workspaceId={workspaceId} workspacePath={path} i18n={i18n} selectedId={memory.objectiveId}
          onOpenSession={(sessionId) => {
            if (onOpenTask) {
              onMemory({ ...memory, open: false, sessionId: null });
              onOpenTask(sessionId);
              return;
            }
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
        <BotSettingsTab workspaceId={workspaceId} profile={profile} activeRuntimeBinding={activeRuntimeBinding} i18n={i18n}
          onProfile={onProfile} onDeleted={onDeleted} onOpenSettings={onOpenSettings}
          responsibility={responsibility.value || undefined}
          folder={folderProp} />
      ) : null}
      </div> : null}
      </div>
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
        ariaLabel={(inspect ? detailTitle : utilityTitle ?? i18n.t('projectAgent.drawer.title'))}
        panelClassName="bot-drawer-panel"
      >
        {({ requestClose }) => body(requestClose)}
      </Drawer>
    );
  }

  return (
    <div className={`bot-drawer-dock-frame${dockPhase === 'on' ? ' is-open' : ''}`} inert={!memory.open}
      aria-hidden={!memory.open} data-drawer-cover={resourceCover}>
      <BotDrawerResizer
        enabled={memory.open && dockPhase === 'on' && layout === 'push'}
        width={memory.width}
        isZh={isZh}
        onResize={(next) => onMemory(resizeDrawer(memory, next))}
      />
      <aside ref={dockRef}
        className={`bot-drawer-dock${dockPhase === 'on' ? ' is-open' : ''}`}
        style={memory.width === undefined ? undefined : { ['--pa-drawer-width' as string]: `${memory.width}px` }}
        aria-label={(inspect ? detailTitle : utilityTitle ?? i18n.t('projectAgent.drawer.title'))}
        inert={!memory.open}
        aria-hidden={!memory.open}
      >
        <BotDocumentPreview workspaceId={workspaceId} i18n={i18n}>{body()}</BotDocumentPreview>
      </aside>
    </div>
  );
}
