import { randomUUID } from 'node:crypto';
import {
  createBotAccessPolicyAuthority,
  readSnapshots,
  createExecutionScheduler,
  createWorkBudgetGuard,
  runBoundedVerification,
  isVerificationTurn,
  verificationExecutionBudget,
  readOnlyWorkCapabilityAllowed,
  agentCommunicationExcludedPrefixes
} from "@peer-agent/runtime-node/project-agent";
import {
  resolveRoleRoute,
  loadSharedModelMetadataList,
  type ModelMessage
} from "@peer-agent/runtime-node/models";
import {
  createFailedClientToolResult,
  encodeProviderToolResult
} from "@peer-agent/runtime-node/providers";
import {
  createGoalPlanStore
} from "@peer-agent/runtime-node/storage";
import { createRuntimePipeline, type RuntimeSdkProviderExecution, type RuntimePipelineToolExecution } from '@peer-agent/runtime-sdk';
import { collectToolEvidenceRefs, projectConversationHistory } from '@peer-agent/runtime-core';
import type { ChatModelInput, ChatModelState, ChatModelToolCall } from '../chat-controller.ts';
import { streamDraftDiscardFrom } from '../provider-chat-model.ts';
import type { TuiRuntimeMode } from '../tui-mode.ts';
import { createTuiRuntime, type TuiRuntime } from '../tui-runtime.ts';
import { resolvePersistedModelSelection } from '../tui-model-selection.ts';
import { createTuiHost, type PendingApproval, type TuiCapabilityProvider } from '../tui-host.ts';

function providerToolResultForStream(
  execution: { readonly result?: { readonly status?: string; readonly output?: unknown; readonly error?: unknown; readonly toolCallId?: string } | null },
  conversationId: string | null | undefined,
  toolCallId: string,
): string {
  try {
    return encodeProviderToolResult({
      result: execution.result,
      execution,
      conversationId,
      toolCallId,
    }).content;
  } catch {
    return JSON.stringify({
      status: execution.result?.status ?? 'completed',
      note: 'Tool result omitted from the replayed stream. The local execution record still holds the outcome.',
    });
  }
}

export interface TuiTurnRequest {
  conversationId?: string | null;
  workspaceId?: string;
  workspacePath?: string;
  streamId?: string;
  mode?: string;
  messages?: readonly ModelMessage[];
  turnProfile?: any;
  budgetGuard?: any;
  plan?: any;
  limits?: { maxRounds: number; maxToolCalls: number };
  remainingToolCalls?: number;
  hardRemainingToolCalls?: number;
  modelProviderId?: string | null;
  signal?: AbortSignal;
  shouldYield?: () => boolean;
  ephemeral?: boolean;
  assistantMessageId?: string;
  continuityContext?: readonly object[];
  runtimeReminders?: readonly object[];
  explorerContext?: object;
  verifierContext?: object;
  permissionPolicy?: object;
  agentProgress?: { onRound?(): void; onToolCall?(input: {tool: string; input: object}): void; onToolExecution?(execution: object): void };
  sink: { send(channel: string, payload: unknown): void; approver?: string };
}

/** Independent turn runtimes preserve model, workspace, cancellation and permission identity. */
export function createTuiTurnExecutor(options: {
  dataHome: string;
  getSettings(): any;
  holdsLease(workspaceId: string): boolean;
  resolveWorkspacePath(workspaceId: string): string;
  readMessages(conversationId: string): readonly any[];
  readInteractionContext?(conversationId: string): Promise<readonly any[]>;
  readMemory(workspaceId: string): readonly any[];
  memoryEnabled(workspaceId: string): boolean;
  getProviders(): readonly TuiCapabilityProvider[];
  captureExecution?: import('../tui-host.ts').CreateTuiHostOptions['captureExecution'];
  userMaterialNotices?: (toolContext: Record<string, unknown>) => readonly unknown[];
  onApproval?(approval: PendingApproval | null, streamId: string): void;
  oneTimeApprovals?: { match(input: object): boolean };
  goalPlanStore?: ReturnType<typeof createGoalPlanStore>;
  persistTurn?(input: TuiTurnRequest, output: {text: string; calls: readonly any[]; usage?: object; interrupted: boolean}): void;
  scheduler?: ReturnType<typeof createExecutionScheduler>;
  createRuntime?: typeof createTuiRuntime;
}) {
  const botAccess = createBotAccessPolicyAuthority({ dataHome: options.dataHome, goalPlanStore: options.goalPlanStore,
    legacyAccessLevel: options.getSettings().localAccessLevel });
  botAccess.initialize();
  botAccess.close();
  const executionScheduler = options.scheduler ?? createExecutionScheduler();
  const active = new Map<string, { workspaceId: string; controller: AbortController; done: Promise<any> }>();
  const sessionApprovals = new Set<string>();
  const runtimeFactory = options.createRuntime ?? createTuiRuntime;
  function resolveGoalRole(input: any) {
    const settings = options.getSettings();
    const providers = loadSharedModelMetadataList({ userDataPath: options.dataHome }).map(model => ({
      id: model.entryId ?? model.credentialId, groupId: model.credentialId, model: model.model,
      providerType: model.providerId, authMethod: model.authMethod, apiKeyConfigured: model.credentialStored, supportsTools: model.supportsTools,
      supportsVision: model.supportsVision, supportsStructured: model.supportsStructured, contextWindow: model.contextWindow,
      supportsReasoning: model.supportsReasoning, reasoningEffortLevels: model.supportedReasoningEfforts,
      defaultEffort: model.defaultReasoningEffort,
    }));
    return resolveRoleRoute({ providers, routing: settings.modelRouting, ...input });
  }
  async function execute(input: TuiTurnRequest, controller: AbortController) {
    const profile = input.turnProfile ?? {};
    const workspaceId = input.workspaceId ?? profile.workspaceId ?? '';
    if (workspaceId && !options.holdsLease(workspaceId)) return { ok: false, error: 'host_unavailable', retryable: false };
    const workspacePath = input.workspacePath || options.resolveWorkspacePath(workspaceId);
    const mode = (input.mode ?? (profile.role === 'project_agent' ? 'project_agent' : 'chat')) as TuiRuntimeMode;
    const streamId = input.streamId || randomUUID();
    const runtime: TuiRuntime = runtimeFactory({ workspaceRoot: workspacePath, userDataPath: options.dataHome,
      accessLevel: options.getSettings().localAccessLevel ?? 'restricted_local', providers: options.getProviders(), oneTimeApprovals: options.oneTimeApprovals, goalPlanStore: options.goalPlanStore, sessionApprovals, captureExecution: options.captureExecution });
    const selectedId = input.modelProviderId || profile.modelSelection?.modelProviderId;
    runtime.setSessionFastMode(profile.modelSelection?.fastMode === true);
    if (selectedId) {
      const selected = resolvePersistedModelSelection(runtime.modelSelection, {
        providerId: selectedId, modelId: profile.modelSelection?.modelId ?? '', reasoningEffort: profile.modelSelection?.reasoningEffort ?? 'default',
      });
      if (!selected) { await runtime.dispose(); return { ok: false, error: 'model_unavailable', retryable: false }; }
      runtime.modelSelection.setSelection(selected);
    }
    const unsubscribeApproval = runtime.host.subscribeApproval(approval => options.onApproval?.(approval, streamId));
    const calls: any[] = [];
    const checkpointIdentity = { provider: 'tui', modelProviderId: input.modelProviderId, providerId: input.modelProviderId,
      model: profile.modelSelection?.modelId, modelFamily: profile.modelSelection?.family };
    let toolReservations = 0, streamedText = '';
    if (profile.providerCheckpoint && (profile.providerCheckpoint.provider !== 'tui' || profile.providerCheckpoint.modelProviderId !== input.modelProviderId)) throw new Error('continuity_model_changed');
    const saved = profile.role === 'project_agent' && profile.providerCheckpoint?.provider === 'tui'
      && profile.providerCheckpoint.modelProviderId === input.modelProviderId ? profile.providerCheckpoint : null;
    const publicFacts = profile.role === 'project_agent' && options.readInteractionContext
      ? await options.readInteractionContext(input.conversationId ?? '') : null;
    const messages = saved?.messages ?? input.messages ?? projectConversationHistory(publicFacts ?? options.readMessages(input.conversationId ?? '')).messages;
    const last = messages.at(-1);
    const content = !saved && last?.role === 'user' && typeof last.content === 'string' ? last.content : '';
    const history = content ? messages.slice(0, -1) : messages;
    const useMemory = options.memoryEnabled(workspaceId);
    const planReminder = profile.role === 'project_agent' ? input.plan?.reminder : null;
    const runtimeReminders = planReminder ? [...(input.runtimeReminders ?? []), planReminder] : input.runtimeReminders;
    const toolContext: Record<string, any> = { workspaceId, workspacePath, conversationId: input.conversationId,
      permissionPolicy: input.permissionPolicy,
      mode, role: profile.role, turnRole: profile.role, planId: profile.planId, turnProfile: profile, surface: 'tui', turnId: streamId, messages: publicFacts ?? options.readMessages(input.conversationId ?? ''),
      currentInputAnchors: (profile.context?.inputAnchors ?? []).map((row: any) => row.messageId),
      objectiveWakeIds: (profile.context?.events ?? []).filter((row: any) => row.kind === 'objective_signal' && row.workspaceId === workspaceId).map((row: any) => row.objectiveId),
      objectiveWakeEvents: (profile.context?.events ?? []).filter((row: any) => row.kind === 'objective_signal' && row.workspaceId === workspaceId),
      sessionWakeIds: (profile.context?.events ?? []).filter((row: any) => ['report_available','result_ready','session_verified'].includes(row.kind) && row.workspaceId === workspaceId).map((row: any) => row.sessionId),
      turnToolCalls: calls, quoteRefs: input.plan?.userInputs?.flatMap((row: any) => row.quoteRefs ?? []) ?? [],
    };
    const model = { ...runtime.model,
      checkpoint(state: ChatModelState, executions: readonly RuntimePipelineToolExecution<ChatModelToolCall, RuntimeSdkProviderExecution>[]) {
        input.budgetGuard?.checkpoint({ ...checkpointIdentity, messages: state.modelMessages }, executions);
      },
      runTurn(state: ChatModelState, context: any) {
      input.budgetGuard?.beforeRequest();
      input.agentProgress?.onRound?.();
      return runtime.model.runTurn(state, context);
    } };
    const pipeline = createRuntimePipeline<ChatModelInput, ChatModelState, ChatModelToolCall, RuntimeSdkProviderExecution, string>({
      model, defaultMaxTurns: input.limits?.maxRounds ?? Number.POSITIVE_INFINITY,
      events: { emit(event) {
        const discard = streamDraftDiscardFrom(event as { readonly type: string });
        if (discard) {
          if (discard.textChars > 0) streamedText = streamedText.slice(0, Math.max(0, streamedText.length - discard.textChars));
          input.sink.send('chat:stream:discard', { streamId, ...discard });
          return null;
        }
        if (event.type === 'message.delta') { streamedText += event.content; input.sink.send('chat:stream:delta', { streamId, content: event.content }); }
        return null;
      } },
      tools: { notExecuted: (call, reason) => ({ call, result: { result: createFailedClientToolResult({ call, locale: 'zh-CN', reason, status: 'denied' }) }, terminal: true, terminalReason: reason }),
        async execute(call, context) {
        try { input.budgetGuard?.beforeTool(call); } catch (error) {
          const reason = error instanceof Error ? error.message : String(error);
          return { call, result: { result: createFailedClientToolResult({ call, locale: 'zh-CN', reason, status: 'denied' }) }, terminal: true, terminalReason: reason };
        }
        const budget = profile.role === 'project_agent' ? input.hardRemainingToolCalls ?? Infinity : input.remainingToolCalls ?? input.limits?.maxToolCalls ?? Infinity;
        const ordinal = toolReservations++;
        if (ordinal >= budget) return { call, result: { result: createFailedClientToolResult({
          call, locale: 'zh-CN', reason: 'project_agent_tool_limit', status: 'denied',
        }) }, terminal: true, terminalReason: 'project_agent_tool_limit' };
        const toolName=call.name ?? runtime.host.toolDefinitionsForMode?.(mode).find(tool=>tool.capabilityId===call.capabilityId)?.name ?? '';
        input.agentProgress?.onToolCall?.({tool: toolName, input: call.arguments});
        input.sink.send('chat:stream:tool-call', { streamId, toolCallId: call.toolCallId, tool: toolName, args: call.arguments });
        const execution = await runtime.host.execute(call.capabilityId, call.arguments, {
          sessionId: context.run.sessionId, conversationId: input.conversationId ?? undefined,
          streamId, turnId: streamId, turnIndex: context.turn, toolCallId: call.toolCallId, mode, signal: controller.signal,
          toolContext: { ...toolContext, toolCallOrdinal: ordinal },
          ...(workspaceId ? { project: { workspaceId, sessionId: profile.sessionId, planId: profile.planId,
            readOnly: profile.context?.workSessionOrigin?.readOnly === true || input.plan?.delegationOrigin?.readOnly === true,
            approver: !input.ephemeral || profile.role === 'project_agent', holdsLease: () => options.holdsLease(workspaceId) } } : {}),
        });
        input.agentProgress?.onToolExecution?.({ call: { ...call, capabilityId: call.capabilityId },
          grant: execution.grant ?? execution.result.permissionGrant, result: execution.result });
        const legacy = (execution.result.outputPreview as any)?.legacyResult;
        let result: any = execution.result.output ?? legacy?.output ?? execution.result;
        if (typeof result === 'string') { try { result = JSON.parse(result); } catch { /* Text remains factual output. */ } }
        calls.push({ toolCallId: call.toolCallId, execution, name: toolName, input: call.arguments, result });
        input.sink.send('chat:stream:tool-result', { streamId, toolCallId: call.toolCallId,
          result: providerToolResultForStream(execution, input.conversationId, call.toolCallId),
          evidenceRefs: collectToolEvidenceRefs({toolCallId:call.toolCallId, execution}) });
        const control = (execution.result as any).control ?? (execution.result.outputPreview as any)?.control
          ?? (execution.result.output as any)?.control ?? (execution.result.metadata as any)?.control;
        const requestUserInput = control?.requestUserInput || control?.kind === 'request_user_input' || control?.reason === 'request_user_input';
        return { call, result: execution, ...(control?.terminal === true || requestUserInput
          ? {terminal: true, terminalReason: requestUserInput ? 'requested_user_input' : control.reason} : {}) };
      } },
    });
    try {
      const result = await pipeline.run({ sessionId: `tui:${input.conversationId || streamId}`, conversationId: input.conversationId ?? undefined,
        streamId, mode, ...(isVerificationTurn(profile) ? verificationExecutionBudget() : profile.role === 'project_agent' ? {
          maxTurns: 2, maxToolCalls: input.hardRemainingToolCalls, sliceToolCalls: Math.min(4, input.remainingToolCalls ?? input.limits?.maxToolCalls ?? 4),
          yieldAtTurnLimit: true, shouldYield: input.shouldYield, maxToolBatchCalls: 32,
        } : {}), input: { content, omitCurrentUser: !content, history: [], modelMessages: history, turnId: streamId, turnIndex: 0,
          systemContextInput: { role: profile.role, workspaceId, workId: profile.workId, sessionId: profile.sessionId, planId: profile.planId,
            interactiveMaterials: options.userMaterialNotices?.(toolContext),
            turnContext: {...profile.context, agentKind: profile.agentKind, requiredCapabilities: profile.requiredCapabilities}, runtimeReminders, continuityContext: input.continuityContext,
            ...(profile.role === 'project_agent' && useMemory ? { projectMemory: options.readMemory(workspaceId) } : {}),
            ...(profile.role === 'work_session' ? { workSessionExecution: { phase: input.plan?.delegationOrigin?.phase, goalRevision: input.plan?.delegationOrigin?.coordinationBinding?.goalRevision, takeover: input.plan?.delegationOrigin?.takeover?.text }, workSessionOrigin: { ...profile.context?.workSessionOrigin,
              readOnly: input.plan?.delegationOrigin?.readOnly === true,
              summary: input.plan?.goal,
              snapshotItems: useMemory && profile.memorySnapshotId ? (readSnapshots(workspaceId, {rootDir: options.dataHome}).find((snapshot: any) => snapshot.snapshotId === profile.memorySnapshotId) as any)?.items ?? [] : [] } } : {}),
            explorerContext: input.explorerContext, verifierContext: input.verifierContext,
          },
        } }, { signal: controller.signal });
      const requestedUserInput = result.reason === 'requested_user_input';
      const projectTurnCompleted = result.status === 'stopped'
        && (result.reason === 'project_agent_reply' || result.reason === 'project_agent_wait');
      const ok = result.status === 'completed' || result.status === 'yielded' || requestedUserInput || projectTurnCompleted;
      const text = !ok && streamedText ? streamedText : result.output ?? '';
      input.sink.send(ok ? 'chat:stream:done' : 'chat:stream:error', { streamId, error: result.reason });
      if (!input.ephemeral) options.persistTurn?.(input, { text, calls, usage: result.state?.usage,
        interrupted: !ok });
      return { ok, text, toolCalls: calls, toolCallCount: calls.length,
        ...(result.status === 'yielded' ? { turnEnd: 'yielded', providerCheckpoint: { ...checkpointIdentity, messages: result.state?.modelMessages } } : {}),
        ...(requestedUserInput ? { requestedUserInput: true } : {}),
        continued: result.status === 'exhausted', terminalStatus: controller.signal.aborted ? 'aborted' : ok ? 'completed' : 'error',
        usage: result.state?.usage, ...(ok ? {} : { error: result.reason || result.status, failureReason: result.reason || result.status, retryable: false }) };
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      if (!input.ephemeral) options.persistTurn?.(input, { text: streamedText, calls, interrupted: true });
      input.sink.send('chat:stream:error', { streamId, error: message });
      return { ok: false, error: message, failureReason: message, retryable: false, terminalStatus: controller.signal.aborted ? 'aborted' : 'error', toolCalls: calls };
    } finally { unsubscribeApproval(); await runtime.dispose(); }
  }
  function runTurn(input: TuiTurnRequest): Promise<any> {
    const controller = new AbortController(), key = randomUUID();
    const abort = () => controller.abort();
    input.signal?.addEventListener('abort', abort, { once: true });
    if (input.signal?.aborted) abort();
    const done = executionScheduler.withTurn({ planId: input.turnProfile?.planId, workspaceId: input.workspaceId,
      lane: input.turnProfile?.role === 'project_agent' ? 'coordination' : 'work', signal: controller.signal,
      priority: input.plan?.kind === 'user' ? 'high' : ['memory_curator', 'objective_probe'].includes(input.turnProfile?.role) ? 'low' : undefined,
    }, async (signal: AbortSignal) => {
      const cancel = () => controller.abort(signal.reason);
      signal.addEventListener('abort', cancel, { once: true });
      if (signal.aborted) cancel();
      const budgetGuard = createWorkBudgetGuard(input.turnProfile);
      let outcome: any;
      try {
        outcome = isVerificationTurn(input.turnProfile) ? await runBoundedVerification({ signal,
          run: verificationSignal => {
            const abortReview = () => controller.abort(verificationSignal.reason);
            verificationSignal.addEventListener('abort', abortReview, { once: true });
            return execute({ ...input, budgetGuard, signal: verificationSignal }, controller)
              .finally(() => verificationSignal.removeEventListener('abort', abortReview));
          } }).catch(error => {
            if (error?.code === 'verifier_cancelled') return { ok: false, terminalStatus: 'aborted', error: error.code };
            throw error;
          }) : await execute({ ...input, budgetGuard, signal }, controller);
        return outcome;
      }
      finally { budgetGuard?.finish(outcome?.usage); signal.removeEventListener('abort', cancel); }
    }).finally(() => {
      input.signal?.removeEventListener('abort', abort); active.delete(key);
    });
    active.set(key, { workspaceId: input.workspaceId ?? input.turnProfile?.workspaceId ?? '', controller, done });
    return done;
  }
  return { runTurn, resolveGoalRole, executionScheduler,
    async readDelegationCapabilities({ readOnly, workspaceId, agentKind = 'worker', requiredCapabilities }: {
      readOnly: boolean; workspaceId: string; agentKind?: string; requiredCapabilities?: readonly string[];
    }) {
      const host = createTuiHost({ workspaceRoot: options.resolveWorkspacePath(workspaceId), userDataPath: options.dataHome,
        accessLevel: options.getSettings().localAccessLevel, providers: options.getProviders(), goalPlanStore: options.goalPlanStore });
      try {
        const turnProfile = { role: 'work_session', agentKind, workspaceId, requiredCapabilities };
        const excluded = agentCommunicationExcludedPrefixes(turnProfile);
        return (host.toolDefinitionsForMode?.('goal') || []).filter(tool => !tool.capabilityId.startsWith('local.web.control.')
          && !excluded.some((prefix: string) => tool.capabilityId.startsWith(prefix))
          && (!readOnly || readOnlyWorkCapabilityAllowed({ capabilityId: tool.capabilityId, riskLevel: tool.metadata?.riskLevel, turnProfile })))
          .map(tool => tool.capabilityId);
      } finally { await host.dispose(); }
    },
    async stop(workspaceId?: string) {
      const turns = [...active.values()].filter(turn => !workspaceId || turn.workspaceId === workspaceId);
      turns.forEach(turn => turn.controller.abort());
      await Promise.allSettled(turns.map(turn => turn.done));
      sessionApprovals.clear();
    },
  };
}
