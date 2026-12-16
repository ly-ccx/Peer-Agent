import { useProjection } from '../state/useBotProjection';
import { bindingForRuntime, findRuntime, runtimeSelectable } from '../../settings/runtimeDirectoryState';
import { probeRuntimeDirectory, useRuntimeDirectory } from '../../settings/useRuntimeDirectory';
import type { I18nRuntime } from '@peer-agent/i18n';
import { isGlobalBotProfile, resolveRuntimeImageInputSupport, type BotProfile, type InputDraftTaskRef, type RuntimeBinding } from '@peer-agent/protocol';
import { memo, useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore, type ReactNode } from 'react';
import { quoteRefsFor } from '../state/botConversationState';
import { composerDraftKeys, composerStatusKeys } from '../state/inputRecoveryProjection';
import { replyAnchorsForMessages } from '../state/replyReferenceState';
import type { TaskConversationRequest } from '../state/taskConversationState';
import type { useBotConversation } from '../state/useBotConversation';
import type { BotModelsControlState } from '../state/useBotModels';
import { useInputRecoveryState } from '../state/useInputRecovery';
import { BotAccessControl } from '../BotAccessControl';
import { BotComposer } from './BotComposer';
import { ComposerRuntimeCapsule } from './ComposerRuntimeCapsule';
import { BotBranchPill } from './BotBranchPill';
import { InputRecoveryNotice } from './InputRecoveryNotice';

export interface CiteTaskRequest {
  readonly id: number;
  readonly ref: InputDraftTaskRef;
  readonly prefillText?: string;
}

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
  readOnly = false,
  sendLocked = false,
  unavailable = false,
  gitEnabled,
  taskRequest,
  onDraftPrepared,
  permissionControls,
  modelControls,
  imageUnsupportedHint,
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
  readonly readOnly?: boolean;
  readonly sendLocked?: boolean;
  readonly unavailable?: boolean;
  readonly gitEnabled: boolean;
  readonly taskRequest: TaskConversationRequest | null;
  readonly onDraftPrepared: (id: number) => void;
  readonly permissionControls: (onSavingChange: (saving: boolean) => void) => ReactNode;
  readonly modelControls: ReactNode;
  readonly imageUnsupportedHint?: string | null;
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
      readOnly={readOnly}
      sendLocked={sendLocked}
      unavailable={unavailable}
      i18n={i18n}
      botName={label}
      resourceRecipientConversationId={agentConversationId}
      permissionControls={permissionControls}
      branchPill={gitEnabled ? <BotBranchPill workspaceId={workspaceId} i18n={i18n} onOpenTask={onOpenTask} /> : undefined}
      modelUpdating={modelUpdating}
      draftRequest={draftRequest}
      onDraftPrepared={onDraftPrepared}
      modelControls={modelControls}
      imageUnsupportedHint={imageUnsupportedHint}
      quote={quote?.text ?? ''}
      quoteSource={quoteSource}
      onQuoteLocate={handleQuoteLocate}
      generating={conversation.generating}
      stopping={conversation.stopping}
      onStop={handleStop}
      onQuoteRemove={handleQuoteRemove}
      onOpenTaskRef={onOpenTask}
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
  citeRequest = null,
  onOpenTask,
  onJump,
  onOpenRuntimes,
}: {
  readonly workspaceId: string;
  readonly conversation: ReturnType<typeof useBotConversation>;
  readonly profile: BotProfile;
  readonly waitingForModel?: boolean;
  readonly modelControls: BotModelsControlState;
  readonly label: string;
  readonly i18n: I18nRuntime;
  readonly taskRequest: TaskConversationRequest | null;
  readonly citeRequest?: CiteTaskRequest | null;
  readonly onOpenTask?: (sessionId: string) => void;
  readonly onJump: (messageId: string) => void;
  readonly onOpenRuntimes?: (trigger?: HTMLElement) => void;
}) {
  const session = conversation.recovery.session;
  const readOverride = useCallback(() => session.getSnapshot().draft.runtimeOverride, [session]);
  const activeRuntime = useSyncExternalStore(session.subscribe, readOverride);
  const directory = useRuntimeDirectory();
  const [runtimePending, setRuntimePending] = useState(false);
  const threadRuntime = conversation.threadRuntime;
  const lockedRuntime = threadRuntime?.lockedRuntime;
  const storedCandidate = threadRuntime?.runtimeCandidate;
  const sameCandidateInstance = Boolean(
    lockedRuntime
    && storedCandidate
    && storedCandidate.kind === lockedRuntime.kind
    && (!storedCandidate.instanceId || !lockedRuntime.instanceId || storedCandidate.instanceId === lockedRuntime.instanceId),
  );
  const storedBinding: RuntimeBinding | undefined = lockedRuntime ? {
    kind: lockedRuntime.kind,
    instanceId: lockedRuntime.instanceId,
    ...(lockedRuntime.kind === 'acp' ? { acpProductId: lockedRuntime.manifestId } : {}),
    model: sameCandidateInstance ? storedCandidate?.model : undefined,
    effort: sameCandidateInstance ? storedCandidate?.effort : undefined,
  } : undefined;
  const requestedRuntime = activeRuntime ?? storedBinding ?? storedCandidate ?? profile.runtimeBinding;
  const global = isGlobalBotProfile(profile);
  const defaultId = directory.snapshot?.defaultInstanceId;
  const row = findRuntime(directory.entries, requestedRuntime, defaultId);
  const chosenRuntime = requestedRuntime ?? (row ? bindingForRuntime(row) : undefined);
  const runtimeKind = chosenRuntime?.kind ?? 'peer';
  const runtimeReady = row ? runtimeSelectable(row) : !requestedRuntime;
  const imageUnsupported = runtimeKind !== 'peer'
    && resolveRuntimeImageInputSupport(runtimeKind, row?.probe?.capabilities, row?.probe?.routingModels) === false;
  const projection = useProjection();
  const awaitingModel = runtimePending || !threadRuntime || (runtimeKind === 'peer' ? Boolean(waitingForModel) : !runtimeReady);
  const probeId = row && row.manifest.category !== 'builtin' && row.source !== 'catalog' && !row.probe ? row.instance.instanceId : undefined;
  useEffect(() => {
    if (probeId) void probeRuntimeDirectory([probeId]);
  }, [probeId]);
  const statusState = useInputRecoveryState(session, composerStatusKeys);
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
    const trimmed = current.text.trim();
    const nextText = !prefillText ? undefined
      : !trimmed ? prefillText
      : current.text.includes(prefillText) ? undefined
      : `${current.text.trimEnd()}\n\n${prefillText}`;
    session.edit({
      taskRefs: nextRefs,
      ...(nextText !== undefined ? { text: nextText } : {}),
    });
  }, [session]);

  useEffect(() => {
    if (!citeRequest || citeRequest.id === handledCiteIdRef.current) return;
    handledCiteIdRef.current = citeRequest.id;
    appendTaskRef(citeRequest.ref, citeRequest.prefillText);
  }, [citeRequest, appendTaskRef]);

  useEffect(() => {
    setTaskRefLimit(false);
  }, [workspaceId]);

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

  const zh = i18n.locale.startsWith('zh');

  const modelControlsNode = useMemo(() => (
    <div className="bot-model-toolbar" aria-busy={!modelControls.loaded && modelControls.reading}>
      <ComposerRuntimeCapsule
        session={session}
        directory={directory}
        threadRuntime={threadRuntime}
        row={row}
        binding={chosenRuntime}
        runtimeReady={runtimeReady}
        global={global}
        generating={conversation.generating}
        policy={profile.modelPolicy}
        modelControls={modelControls}
        i18n={i18n}
        zh={zh}
        onPending={setRuntimePending}
        onOpenRuntimes={onOpenRuntimes}
        onPersistRuntime={conversation.setConversationRuntime}
      />
    </div>
  ), [
    session,
    modelControls,
    profile.modelPolicy,
    directory,
    row,
    threadRuntime,
    zh,
    runtimeReady,
    global,
    onOpenRuntimes,
    chosenRuntime,
    conversation.generating,
    conversation.setConversationRuntime,
    i18n,
  ]);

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
      sendLocked={!!projection && (!projection.snapshot || !!projection.blocked || projection.notice === 'offline')}
      gitEnabled={!isGlobalBotProfile(profile)}
      waitingForModel={awaitingModel}
      label={label}
      i18n={i18n}
      modelUpdating={runtimeKind === 'peer' && modelControls.busy}
      taskRequest={taskRequest}
      onDraftPrepared={handleDraftPrepared}
      permissionControls={permissionControls}
      modelControls={modelControlsNode}
      imageUnsupportedHint={imageUnsupported ? i18n.t('projectAgent.chat.composerImageUnsupportedHint') : null}
      taskRefLimit={taskRefLimit}
      onOpenTask={onOpenTask}
      onJump={onJump}
      onSend={handleSend}
    />
  </>;
}
