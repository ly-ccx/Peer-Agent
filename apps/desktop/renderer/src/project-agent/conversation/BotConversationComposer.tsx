import { engineLabel, engineState, engineStatus, engineSummary, probeRuntime, useRuntimeObservations } from '../../settings/runtimeCatalog';
import { Dropdown } from '../../app/components/Dropdown';
import { PeerIcon } from '../../ui/icons';
import { ExecutorIcon, executorKindFromRuntime } from '../ExecutorIcon';
import type { ProjectInputRecovery } from '@peer-agent/runtime-core';
import type { I18nRuntime } from '@peer-agent/i18n';
import { isGlobalBotProfile, type BotProfile, type InputDraftTaskRef, type RuntimeBinding, type RuntimeKind } from '@peer-agent/protocol';
import { memo, useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore, type ReactNode } from 'react';
import { quoteRefsFor } from '../state/botConversationState';
import { composerDraftKeys, composerStatusKeys } from '../state/inputRecoveryProjection';
import { replyAnchorsForMessages } from '../state/replyReferenceState';
import type { TaskConversationRequest } from '../state/taskConversationState';
import type { useBotConversation } from '../state/useBotConversation';
import type { BotModelsControlState } from '../state/useBotModels';
import { useInputRecoveryState } from '../state/useInputRecovery';
import type { SidebarTaskEntry } from '../state/botNavigationState';
import { BotAccessControl } from '../BotAccessControl';
import { RuntimeModelPicker } from '../RuntimeModelPicker';
import { BotModelControls } from '../BotModelControls';
import { BotComposer } from './BotComposer';
import { BotBranchPill } from './BotBranchPill';
import { ComposerTouchBar } from './ComposerTouchBar';
import { TouchBarTray, type TouchBarTrayMode } from './TouchBarTray';
import { InputRecoveryNotice } from './InputRecoveryNotice';
import '../styles/bot-touchbar.css';

export interface CiteTaskRequest {
  readonly id: number;
  readonly ref: InputDraftTaskRef;
  readonly prefillText?: string;
}

const COMPOSER_RUNTIME_KINDS: readonly RuntimeKind[] = ['peer', 'codex', 'claude_code'];

const ComposerRuntimeOverride = memo(function ComposerRuntimeOverride({ session, binding, i18n }: {
  readonly session: ProjectInputRecovery;
  readonly binding: RuntimeBinding | undefined;
  readonly i18n: I18nRuntime;
}) {
  const readOverride = useCallback(() => session.getSnapshot().draft.runtimeOverride, [session]);
  const active = useSyncExternalStore(session.subscribe, readOverride);
  const observations = useRuntimeObservations();
  const toolbar = useRef<HTMLDivElement>(null);
  const zh = i18n.locale.startsWith('zh');
  const shown = active ?? binding;
  const label = i18n.t('projectAgent.composer.runtimeOverride.label');
  const clearLabel = i18n.t('projectAgent.composer.runtimeOverride.clear');
  const kinds = shown?.kind === 'acp' ? [...COMPOSER_RUNTIME_KINDS, 'acp' as const] : COMPOSER_RUNTIME_KINDS;
  const admitted = (kind: RuntimeKind) => engineState(observations[kind]) === 'ready';
  const probe = (refresh = false) => {
    for (const kind of kinds) {
      if (refresh || !observations[kind]) void probeRuntime(kind);
    }
  };
  const options = kinds.map(kind => {
    const observation = observations[kind];
    const name = engineLabel(kind, zh);
    const ready = admitted(kind);
    return {
      value: kind,
      label: ready ? `${name} · ${engineStatus(observation, zh)}` : name,
      icon: <ExecutorIcon kind={executorKindFromRuntime(kind)} size={14} />,
      description: ready ? undefined : engineSummary(observation, zh),
      disabled: !ready,
    };
  });
  const name = shown ? engineLabel(shown.kind, zh) : '';
  const triggerLabel = active ? i18n.t('projectAgent.composer.runtimeOverride.active', { engine: name }) : label;
  const shownIcon = shown && (active || shown.kind !== 'peer')
    ? <ExecutorIcon kind={executorKindFromRuntime(shown.kind, shown.acpProductId)} size={14} />
    : <PeerIcon name="agentOrbit" size={14} />;
  return <div
    ref={toolbar}
    className={`bot-composer-runtime${active ? ' has-override' : ''}`}
    onFocusCapture={event => {
      if (event.target.classList.contains('pa-dropdown-trigger')) probe();
    }}
  >
    <Dropdown
      className="bot-composer-runtime-picker"
      ariaLabel={triggerLabel}
      title={label}
      menuPlacement="up"
      value={active?.kind ?? ''}
      triggerLabel={!active && shown?.kind !== 'peer' ? name : ''}
      prefix={active ? <>
        <span>{i18n.t('projectAgent.composer.runtimeOverride.active', { engine: '' }).trim()}</span>
        {shownIcon}
        <span>{name}</span>
      </> : shownIcon}
      options={options}
      onChange={value => {
        const kind = kinds.find(item => item === value);
        if (kind && kind !== 'acp' && admitted(kind)) session.edit({ runtimeOverride: { kind } });
      }}
      footerAction={{
        label: i18n.t('projectAgent.composer.runtimeOverride.refresh'),
        disabled: kinds.some(kind => observations[kind]?.busy),
        onSelect: () => probe(true),
      }}
    />
    {active && <button type="button" className="bot-composer-runtime-clear" title={clearLabel} aria-label={clearLabel}
      onClick={() => {
        toolbar.current?.querySelector<HTMLButtonElement>('.pa-dropdown-trigger')?.focus();
        session.edit({ runtimeOverride: null });
      }}>
      <PeerIcon name="close" size={14} />
    </button>}
  </div>;
});

const BotComposerDraftBridge = memo(function BotComposerDraftBridge({
  workspaceId,
  conversation,
  agentConversationId,
  predictionVersion,
  predictionEligible,
  ready,
  label,
  i18n,
  modelUpdating,
  waitingForModel,
  gitEnabled,
  taskRequest,
  onDraftPrepared,
  permissionControls,
  modelControls,
  touchBar,
  touchBarTray,
  trayOpen,
  taskRefLimit,
  onOpenTask,
  onJump,
  onSend,
}: {
  readonly workspaceId: string;
  readonly conversation: ReturnType<typeof useBotConversation>;
  readonly agentConversationId?: string;
  readonly predictionVersion: string;
  readonly predictionEligible: boolean;
  readonly ready: boolean;
  readonly label: string;
  readonly i18n: I18nRuntime;
  readonly modelUpdating: boolean;
  readonly waitingForModel?: boolean;
  readonly gitEnabled: boolean;
  readonly taskRequest: TaskConversationRequest | null;
  readonly onDraftPrepared: (id: number) => void;
  readonly permissionControls: (onSavingChange: (saving: boolean) => void) => ReactNode;
  readonly modelControls: ReactNode;
  readonly touchBar: ReactNode;
  readonly touchBarTray: ReactNode;
  readonly trayOpen: boolean;
  readonly taskRefLimit: boolean;
  readonly onOpenTask?: (sessionId: string) => void;
  readonly onJump: (messageId: string) => void;
  readonly onSend: () => void;
}) {
  const session = conversation.recovery.session;
  const { draft } = useInputRecoveryState(session, composerDraftKeys);
  const quote = draft.quote;
  const quotedId = quote?.messageId;
  const quoteSource = useMemo(() => {
    const message = quotedId ? conversation.messages.find(message => message.id === quotedId) : undefined;
    return message ? replyAnchorsForMessages([message], {
      user: i18n.t('projectAgent.chat.you'), bot: label,
    }).get(message.id)?.author : null;
  }, [quotedId, conversation.messages, i18n, label]);

  const predictionContext = useMemo(() => ({
    workspaceId,
    conversationId: agentConversationId ?? '',
    version: predictionVersion,
    eligible: predictionEligible,
    quoteMessageId: quote?.messageId,
  }), [workspaceId, agentConversationId, predictionVersion, predictionEligible, quote?.messageId]);

  const draftRequest = useMemo(
    () => (taskRequest?.draft ? { id: taskRequest.id, text: taskRequest.draft } : null),
    [taskRequest?.id, taskRequest?.draft],
  );
  const handleQuoteLocate = useMemo(
    () => (quote ? () => onJump(quote.messageId) : undefined),
    [quote, onJump],
  );
  const handleQuoteRemove = useCallback(() => session.edit({ quote: null }), [session]);
  const handleStop = useCallback(() => { void conversation.stop(); }, [conversation.stop]);

  return <>
    {taskRefLimit && (draft.taskRefs?.length ?? 0) >= 5 ? <p role="status" className="bot-drawer-note">
      {i18n.locale.startsWith('zh') ? '最多引用 5 个任务。移除一个引用后再添加。' : 'You can cite up to 5 tasks. Remove a reference to add another.'}
    </p> : null}
    <BotComposer
      key={JSON.stringify([workspaceId, agentConversationId])}
      predictionContext={predictionContext}
      draft={draft}
      onDraftChange={session.edit}
      ready={ready}
      waitingForModel={waitingForModel}
      i18n={i18n}
      botName={label}
      resourceRecipientConversationId={agentConversationId}
      permissionControls={permissionControls}
      branchPill={gitEnabled ? <BotBranchPill workspaceId={workspaceId} i18n={i18n} /> : undefined}
      modelUpdating={modelUpdating}
      draftRequest={draftRequest}
      onDraftPrepared={onDraftPrepared}
      modelControls={modelControls}
      quote={quote?.text ?? ''}
      quoteSource={quoteSource}
      onQuoteLocate={handleQuoteLocate}
      generating={conversation.generating}
      stopping={conversation.stopping}
      onStop={handleStop}
      onQuoteRemove={handleQuoteRemove}
      onOpenTaskRef={onOpenTask}
      trayOpen={trayOpen}
      touchBar={touchBar}
      touchBarTray={touchBarTray}
      onSend={onSend}
    />
  </>;
});

/** Draft keystrokes and save receipts must not invalidate the conversation's history or composer chrome. */
export function BotConversationComposer({
  workspaceId,
  conversation,
  profile,
  waitingForModel,
  modelControls,
  label,
  i18n,
  taskRequest,
  activeTasks = [],
  historyTotal = 0,
  citeRequest = null,
  onOpenTask,
  onJump,
}: {
  readonly workspaceId: string;
  readonly conversation: ReturnType<typeof useBotConversation>;
  readonly profile: BotProfile;
  readonly waitingForModel?: boolean;
  readonly modelControls: BotModelsControlState;
  readonly label: string;
  readonly i18n: I18nRuntime;
  readonly taskRequest: TaskConversationRequest | null;
  readonly activeTasks?: readonly SidebarTaskEntry[];
  readonly historyTotal?: number;
  readonly citeRequest?: CiteTaskRequest | null;
  readonly onOpenTask?: (sessionId: string) => void;
  readonly onJump: (messageId: string) => void;
}) {
  const session = conversation.recovery.session;
  const readOverride = useCallback(() => session.getSnapshot().draft.runtimeOverride, [session]);
  const activeRuntime = useSyncExternalStore(session.subscribe, readOverride);
  const chosenRuntime = activeRuntime ?? profile.runtimeBinding;
  const runtimeKind = chosenRuntime?.kind ?? 'peer';
  const observations = useRuntimeObservations();
  const codexReady = runtimeKind === 'codex' && observations.codex?.result?.admitted === true;
  useEffect(() => {
    if (runtimeKind === 'codex' && !observations.codex) void probeRuntime('codex');
  }, [observations.codex, runtimeKind]);
  const statusState = useInputRecoveryState(session, composerStatusKeys);
  const [trayMode, setTrayMode] = useState<TouchBarTrayMode>(null);
  const activeTriggerRef = useRef<HTMLButtonElement>(null);
  const historyTriggerRef = useRef<HTMLButtonElement>(null);
  const [taskRefLimit, setTaskRefLimit] = useState(false);
  const handledCiteIdRef = useRef<number>(0);

  const appendTaskRef = useCallback((ref: InputDraftTaskRef, prefillText?: string) => {
    const current = session.getSnapshot().draft;
    const existing = current.taskRefs ?? [];
    const alreadyCited = existing.some((item) => item.sessionId === ref.sessionId);
    if (!alreadyCited && existing.length >= 5) {
      setTaskRefLimit(true);
      return;
    }
    setTaskRefLimit(false);
    const nextRefs = alreadyCited ? existing : [...existing, ref];
    const shouldPrefill = Boolean(prefillText && !current.text.trim());
    session.edit({
      taskRefs: nextRefs,
      ...(shouldPrefill ? { text: prefillText } : {}),
    });
  }, [session]);

  useEffect(() => {
    if (!citeRequest || citeRequest.id === handledCiteIdRef.current) return;
    handledCiteIdRef.current = citeRequest.id;
    appendTaskRef(citeRequest.ref, citeRequest.prefillText);
  }, [citeRequest, appendTaskRef]);

  useEffect(() => {
    setTrayMode(null);
    setTaskRefLimit(false);
  }, [workspaceId]);

  const toggleTray = useCallback((mode: Exclude<TouchBarTrayMode, null>) => {
    setTrayMode((current) => (current === mode ? null : mode));
  }, []);

  const closeTray = useCallback(() => setTrayMode(null), []);
  const trayTriggerRef = trayMode === 'active' ? activeTriggerRef : historyTriggerRef;

  const predictionVersion = useMemo(() => {
    let lastId = '';
    for (let index = conversation.messages.length - 1; index >= 0; index -= 1) {
      const message = conversation.messages[index];
      if (message && (message.kind === 'agent_reply' || message.role === 'user')) {
        lastId = message.id;
        break;
      }
    }
    return `${lastId}:${JSON.stringify(profile.modelPolicy)}`;
  }, [conversation.messages, profile.modelPolicy]);

  const predictionEligible = !statusState.error && statusState.pending.length === 0 && statusState.sending.length === 0;

  const permissionControls = useCallback(
    (onSavingChange: (saving: boolean) => void) => (
      <BotAccessControl key={workspaceId} workspaceId={workspaceId} i18n={i18n} onSavingChange={onSavingChange} />
    ),
    [workspaceId, i18n],
  );

  const modelControlsNode = useMemo(() => (
    <div className="bot-model-toolbar" aria-busy={!modelControls.loaded && modelControls.reading}>
      <ComposerRuntimeOverride session={session} binding={profile.runtimeBinding} i18n={i18n} />
      {chosenRuntime && chosenRuntime.kind !== 'peer' ? <RuntimeModelPicker
        binding={chosenRuntime}
        compact
        zh={i18n.locale.startsWith('zh')}
        disabled={conversation.generating}
        onChange={runtimeOverride => session.edit({ runtimeOverride })}
      /> : <BotModelControls
        role="project_agent"
        compact
        policy={profile.modelPolicy}
        models={modelControls.models}
        view={modelControls.views.project_agent}
        activeSelection={conversation.activeModelSelection}
        busy={modelControls.busy}
        replying={conversation.generating}
        feedback={modelControls}
        i18n={i18n}
        onChange={policy => modelControls.save(policy)}
      />}
    </div>
  ), [
    session,
    modelControls,
    profile.modelPolicy,
    profile.runtimeBinding,
    chosenRuntime,
    conversation.activeModelSelection,
    conversation.generating,
    i18n,
  ]);

  const touchBar = useMemo(() => (
    <ComposerTouchBar
      kind="bot"
      activeTasks={activeTasks}
      historyTotal={historyTotal}
      trayMode={trayMode}
      i18n={i18n}
      activeTriggerRef={activeTriggerRef}
      historyTriggerRef={historyTriggerRef}
      onToggleTray={toggleTray}
    />
  ), [activeTasks, historyTotal, trayMode, i18n, toggleTray]);

  const touchBarTray = useMemo(() => (trayMode ? (
    <TouchBarTray
      mode={trayMode}
      workspaceId={workspaceId}
      botName={label}
      activeTasks={activeTasks}
      historyTotalHint={historyTotal}
      i18n={i18n}
      triggerRef={trayTriggerRef}
      onClose={closeTray}
      onOpenTask={(sessionId) => onOpenTask?.(sessionId)}
      onCiteTask={(ref) => appendTaskRef(ref)}
    />
  ) : null), [trayMode, workspaceId, label, activeTasks, historyTotal, i18n, trayTriggerRef, closeTray, onOpenTask, appendTaskRef]);

  const handleDraftPrepared = useCallback((id: number) => {
    if (taskRequest?.id === id && taskRequest.messageId && taskRequest.taskTitle) {
      session.edit({ quote: { messageId: taskRequest.messageId, text: taskRequest.taskTitle } });
    }
  }, [taskRequest, session]);

  const handleSend = useCallback(() => {
    const current = session.getSnapshot().draft.quote;
    void conversation.send(undefined, current ? quoteRefsFor(current.messageId, current.text) : []);
  }, [session, conversation.send]);

  return <>
    {trayMode ? (
      <div className="bot-tray-scrim" aria-hidden="true" onClick={closeTray} />
    ) : null}
    <InputRecoveryNotice state={statusState} session={session} i18n={i18n} />
    {conversation.restoredNotice ? (
      <div className="bot-thread-feedback" role="status">
        <p>{i18n.t(conversation.restoredNotice)}</p>
        <button type="button" onClick={conversation.clearRestoredNotice}>{i18n.t('projectAgent.drawer.close')}</button>
      </div>
    ) : null}
    <BotComposerDraftBridge
      workspaceId={workspaceId}
      conversation={conversation}
      agentConversationId={profile.agentConversationId}
      predictionVersion={predictionVersion}
      predictionEligible={predictionEligible && runtimeKind === 'peer'}
      ready={statusState.ready}
      gitEnabled={!isGlobalBotProfile(profile)}
      waitingForModel={runtimeKind === 'peer' ? waitingForModel : !codexReady}
      label={label}
      i18n={i18n}
      modelUpdating={runtimeKind === 'peer' && modelControls.busy}
      taskRequest={taskRequest}
      onDraftPrepared={handleDraftPrepared}
      permissionControls={permissionControls}
      modelControls={modelControlsNode}
      touchBar={touchBar}
      touchBarTray={touchBarTray}
      trayOpen={trayMode !== null}
      taskRefLimit={taskRefLimit}
      onOpenTask={onOpenTask}
      onJump={onJump}
      onSend={handleSend}
    />
  </>;
}
