import { runtimeReason } from '../../settings/runtimeCatalog';
import { bindingForRuntime, findRuntime, runtimeDisplayName, runtimeSelectable, type RuntimeDirectoryEntry } from '../../settings/runtimeDirectoryState';
import { configureDiscoveredRuntime, probeRuntimeDirectory, useRuntimeDirectory } from '../../settings/useRuntimeDirectory';
import { RuntimeEnginePicker } from '../RuntimeEnginePicker';
import { ExecutorIcon, executorKindFromRuntime } from '../ExecutorIcon';
import type { ProjectInputRecovery } from '@peer-agent/runtime-core';
import type { I18nRuntime } from '@peer-agent/i18n';
import { isGlobalBotProfile, type BotProfile, type InputDraftTaskRef, type RuntimeBinding } from '@peer-agent/protocol';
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
import { ConversationRuntimeDialog, LockedConversationMenu, type ThreadAction } from './ConversationRuntimeControls';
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

const EmptyConversationEngine = memo(function EmptyConversationEngine({ session, directory, shown, i18n, pending, global, onPending, onOpenRuntimes }: {
  readonly session: ProjectInputRecovery;
  readonly directory: ReturnType<typeof useRuntimeDirectory>;
  readonly shown?: RuntimeDirectoryEntry;
  readonly i18n: I18nRuntime;
  readonly pending: boolean;
  readonly global: boolean;
  readonly onPending: (pending: boolean) => void;
  readonly onOpenRuntimes?: (trigger?: HTMLElement) => void;
}) {
  const toolbar = useRef<HTMLDivElement>(null);
  const [error, setError] = useState('');
  const zh = i18n.locale.startsWith('zh');
  const trigger = () => toolbar.current?.querySelector<HTMLButtonElement>('.pa-dropdown-trigger') ?? undefined;
  async function select(row: RuntimeDirectoryEntry) {
    setError('');
    const next = bindingForRuntime(row);
    if (row.source === 'discovered') {
      onPending(true);
      try {
        const failure = await configureDiscoveredRuntime(row);
        if (failure) { setError(failure); return; }
      } catch {
        setError('peer_core_not_ready');
        return;
      } finally {
        onPending(false);
      }
    }
    if (session.getSnapshot().draft.runtimeOverride?.instanceId !== next.instanceId) {
      session.edit({ runtimeOverride: next });
    }
  }
  return <div ref={toolbar} className="bot-composer-runtime" aria-busy={pending}>
    <RuntimeEnginePicker entries={global ? directory.entries.filter(row => row.manifest.category === 'builtin') : directory.entries}
      defaultId={global ? 'peer-builtin' : directory.snapshot?.defaultInstanceId}
      selected={shown} zh={zh} compact pending={pending}
      prefix={shown && shown.manifest.category !== 'builtin'
        ? <ExecutorIcon kind={executorKindFromRuntime(bindingForRuntime(shown).kind, shown.manifest.icon)} size={14} />
        : undefined}
      onSelect={row => void select(row)} onManage={onOpenRuntimes ? () => onOpenRuntimes(trigger()) : undefined} />
    {error && <span className="bot-runtime-picker-error" role="alert">{runtimeReason(error, zh)}</span>}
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
      branchPill={gitEnabled ? <BotBranchPill workspaceId={workspaceId} i18n={i18n} onOpenTask={onOpenTask} /> : undefined}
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
  onOpenRuntimes,
  onOpenThread,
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
  readonly onOpenRuntimes?: (trigger?: HTMLElement) => void;
  readonly onOpenThread?: (conversationId: string) => void;
}) {
  const session = conversation.recovery.session;
  const readOverride = useCallback(() => session.getSnapshot().draft.runtimeOverride, [session]);
  const activeRuntime = useSyncExternalStore(session.subscribe, readOverride);
  const directory = useRuntimeDirectory();
  const [runtimePending, setRuntimePending] = useState(false);
  const threadRuntime = conversation.threadRuntime;
  const lockedRuntime = threadRuntime?.lockedRuntime;
  const lockedPreference = activeRuntime?.instanceId === lockedRuntime?.instanceId ? activeRuntime : undefined;
  const fixedBinding: RuntimeBinding | undefined = lockedRuntime ? {
    kind: lockedRuntime.kind, instanceId: lockedRuntime.instanceId,
    ...(lockedRuntime.kind === 'acp' ? { acpProductId: lockedRuntime.manifestId } : {}),
    model: lockedPreference?.model ?? threadRuntime.runtimeCandidate?.model,
    effort: lockedPreference?.effort ?? threadRuntime.runtimeCandidate?.effort,
  } : undefined;
  const requestedRuntime = fixedBinding ?? activeRuntime ?? threadRuntime?.runtimeCandidate ?? profile.runtimeBinding;
  const readOnly = threadRuntime?.runtimeState === 'legacy_mixed_readonly' || Boolean(threadRuntime?.handoffDestinationId);
  const unavailable = threadRuntime?.runtimeState === 'unavailable';
  const global = isGlobalBotProfile(profile);
  const defaultId = global ? 'peer-builtin' : directory.snapshot?.defaultInstanceId;
  const row = findRuntime(directory.entries, requestedRuntime, defaultId);
  const chosenRuntime = requestedRuntime ?? (row ? bindingForRuntime(row) : undefined);
  const runtimeKind = chosenRuntime?.kind ?? 'peer';
  const runtimeReady = !unavailable && !readOnly && (row ? runtimeSelectable(row) && (!global || runtimeKind === 'peer') : !requestedRuntime);
  const probeId = row && row.manifest.category !== 'builtin' && row.source !== 'catalog' && !row.probe ? row.instance.instanceId : undefined;
  useEffect(() => {
    if (probeId) void probeRuntimeDirectory([probeId]);
  }, [probeId]);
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

  const [threadAction, setThreadAction] = useState<ThreadAction>();
  const engineControl = useRef<HTMLDivElement>(null);
  const runtimeTrigger = useRef<HTMLElement | null>(null);
  const zh = i18n.locale.startsWith('zh');
  const openThreadAction = useCallback((action: ThreadAction) => {
    runtimeTrigger.current = engineControl.current?.querySelector('.pa-dropdown-trigger') ?? null;
    setThreadAction(action);
  }, []);

  const modelControlsNode = useMemo(() => (
    <div className="bot-model-toolbar" aria-busy={!modelControls.loaded && modelControls.reading}>
      <div ref={engineControl} className={threadRuntime?.runtimeState !== 'empty' ? 'bot-composer-runtime' : undefined}>
        {threadRuntime && threadRuntime.runtimeState !== 'empty'
          ? <LockedConversationMenu thread={threadRuntime} row={lockedRuntime ? row : undefined} global={global} zh={zh} onAction={openThreadAction} />
          : <EmptyConversationEngine session={session} directory={directory} shown={row} i18n={i18n}
            pending={runtimePending || !threadRuntime} global={global} onPending={setRuntimePending} onOpenRuntimes={onOpenRuntimes} />}
      </div>
      {!readOnly && (chosenRuntime && chosenRuntime.kind !== 'peer' ? <RuntimeModelPicker
        binding={chosenRuntime}
        name={row ? runtimeDisplayName(row, i18n.locale.startsWith('zh')) : chosenRuntime.instanceId ?? chosenRuntime.kind}
        capabilities={row?.probe?.capabilities}
        compact
        zh={i18n.locale.startsWith('zh')}
        disabled={!runtimeReady || runtimePending}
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
      />)}
    </div>
  ), [
    session,
    modelControls,
    profile.modelPolicy,
    directory,
    row,
    threadRuntime,
    lockedRuntime,
    readOnly,
    openThreadAction,
    zh,
    runtimeReady,
    runtimePending,
    global,
    onOpenRuntimes,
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
    {threadAction && threadRuntime && onOpenThread && <ConversationRuntimeDialog
      action={threadAction} thread={threadRuntime} workspaceId={workspaceId} global={global} zh={zh}
      restoreFocusRef={runtimeTrigger} onClose={() => setThreadAction(undefined)} onOpenThread={onOpenThread} />}
    {(unavailable || readOnly) && <p className="bot-thread-error" role="status">
      {unavailable ? (zh ? '冻结的实例不可用' : 'The locked instance is unavailable')
        : (zh ? '此对话保留为只读历史' : 'This conversation is available as read-only history')}
      {threadRuntime?.runtimeDiagnostic ? ` · ${runtimeReason(threadRuntime.runtimeDiagnostic, zh)}` : ''}
    </p>}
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
      agentConversationId={threadRuntime?.conversationId ?? profile.agentConversationId}
      predictionVersion={predictionVersion}
      predictionEligible={predictionEligible && runtimeKind === 'peer'}
      ready={statusState.ready}
      gitEnabled={!isGlobalBotProfile(profile)}
      waitingForModel={runtimePending || readOnly || unavailable || !threadRuntime || (runtimeKind === 'peer' ? waitingForModel : !runtimeReady)}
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
