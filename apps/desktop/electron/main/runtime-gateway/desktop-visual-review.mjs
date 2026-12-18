import { getDesktopPreviewService } from './desktop-preview-service.mjs';
import {
  createOpenAIVisualObservationMessage,
  INDEPENDENT_VISUAL_REVIEW_PURPOSE,
} from './visual-observation-projection.mjs';
import {
  createVisualRequestScope,
  observeVisualTransportAttempt,
  trackVisualAdapterResponse,
} from './visual-request-context.mjs';
import { buildSystemContext, renderSystemContext } from '../llm-prompts.mjs';

const handles = new WeakMap();
const SUPPORTED_WIRES = new Set(['openai-chat', 'openai-responses', 'anthropic-messages', 'gemini']);

// Created only by the preview provider after current artifact validation. No IPC
// schema or model tool can mint this object identity. Raw images stay in memory.
export function createDesktopVisualReview({
  plan, verifierRunId, workspacePath, goalPlanStore, visual, signal, finish, cancel, recordFailure, reviewToken,
}) {
  const handle = Object.freeze({});
  handles.set(handle, {
    plan, verifierRunId, workspacePath, goalPlanStore, visual, signal, finish, cancel, recordFailure, reviewToken, used: false,
  });
  return handle;
}

export function requireDesktopVisualReview(handle, { goalPlanStore, mode, ephemeral, conversationId }) {
  const review = handles.get(handle);
  if (!review || review.used || review.goalPlanStore !== goalPlanStore || mode !== 'explorer'
    || ephemeral !== true || conversationId != null) throw new Error('visual-review-scope');
  review.signal?.throwIfAborted();
  return {
    workspacePath: review.workspacePath,
    verifierContext: {
      planId: review.plan.planId,
      verifierRunId: review.verifierRunId,
      stage: 'visual',
      plan: review.plan,
    },
    recordFailure: (reason) => review.recordFailure?.(reason),
  };
}

export function requireVisualReviewProvider(provider) {
  if (provider?.supportsVision !== true) throw new Error('visual-review-vision-unavailable');
  const wire = provider?.resolvedWire || provider?.wireOverride || 'openai-chat';
  if (!SUPPORTED_WIRES.has(wire)) throw new Error('visual-review-wire-unavailable');
}

export function cancelDesktopVisualReview(handle) {
  const review = handles.get(handle);
  if (review) { review.cancel(); handles.delete(handle); }
}

/** Single read-only visual review routed through Rust Core (`classic.llm.infer`).
 * No tool loop, no tool projection, no raw image in UI/persistence, no fallback.
 */
export async function runDesktopVisualReview({
  handle, provider, inferLlm, systemPrompt, streamId, signal,
}) {
  const review = handles.get(handle);
  if (!review || review.used) throw new Error('visual-review-handle-used');
  review.used = true;
  const combined = AbortSignal.any([signal, review.signal, AbortSignal.timeout(120_000)].filter(Boolean));
  let failedReason = null;
  try {
    combined.throwIfAborted();
    requireVisualReviewProvider(provider);
    if (typeof inferLlm !== 'function') throw new Error('visual-review-infer-unavailable');
    if (!getDesktopPreviewService(review.goalPlanStore, review.workspacePath)) {
      throw new Error('visual-review-service-unavailable');
    }
    const result = { output: 'Current governed preview.', visualObservations: [review.visual] };
    const facts = JSON.stringify({
      goal: review.plan.goal,
      title: review.plan.title,
      successCriteria: review.plan.successCriteria ?? [],
      artifactRef: review.visual.artifactRef,
      scene: review.visual.scene ?? 'application',
    });
    const observationMsg = createOpenAIVisualObservationMessage([{ result }], INDEPENDENT_VISUAL_REVIEW_PURPOSE);
    const messages = [
      { role: 'system', content: systemPrompt },
      { role: 'user', content: facts },
      observationMsg,
    ];
    const scope = createVisualRequestScope({
      messages,
      goalPlanStore: review.goalPlanStore,
      workspacePath: review.workspacePath,
      conversationId: review.plan.conversationId,
      streamId,
      model: provider.model,
      signal: combined,
      reviewToken: review.reviewToken,
    });
    const response = await scope.send(() => trackVisualAdapterResponse('openai-chat', {
      model: provider.model,
      streamId,
      signal: combined,
    }, () => {
      const payload = {
        id: provider.id,
        system: systemPrompt,
        messages: messages.filter(m => m.role !== 'system'),
        effort: 'off',
        maxOutputTokens: provider.maxOutputTokens ?? undefined,
      };
      return observeVisualTransportAttempt(
        { body: JSON.stringify({ messages: payload.messages }), signal: combined },
        { provider: 'openai-chat', model: provider.model, streamId },
        async () => {
          const outcome = await inferLlm(payload);
          return {
            ok: outcome?.ok === true,
            status: outcome?.ok === true ? 200 : 500,
            content: outcome?.content ?? '',
            textContent: outcome?.content ?? '',
            streamError: outcome?.ok === true ? null : (outcome?.error ?? 'visual_review_failed'),
          };
        },
      );
    }));
    combined.throwIfAborted();
    return await review.finish(response, {
      goalPlanStore: review.goalPlanStore,
      workspacePath: review.workspacePath,
      conversationId: review.plan.conversationId,
      streamId,
    });
  } catch (error) {
    if (typeof error?.message === 'string' && error.message.startsWith('visual-review-')) {
      failedReason = error.message;
    }
    throw error;
  } finally {
    if (failedReason && typeof review.recordFailure === 'function') {
      try { review.recordFailure(failedReason); } catch { /* best-effort */ }
      handles.delete(handle);
    } else {
      review.cancel();
      handles.delete(handle);
    }
  }
}

export async function runPlanVisualVerifier({
  plan,
  verifierRunId,
  signal,
  goalPlanStore,
  workspacePath,
  listProviders = null,
  inferLlm = null,
  llmChatService = null,
  modelProviderId = null,
}) {
  const providerService = getDesktopPreviewService(goalPlanStore, workspacePath);
  if (!providerService?.prepareVisualReview) throw new Error('visual-review-service-unavailable');
  const handle = await providerService.prepareVisualReview(plan.planId, verifierRunId, signal);
  if (llmChatService) {
    let terminal = null;
    try {
      const outcome = await llmChatService.sendMessage({
        messages: [],
        streamId: verifierRunId,
        mode: 'explorer',
        ephemeral: true,
        conversationId: null,
        workspacePath,
        modelProviderId,
        visualReviewHandle: handle,
        webContents: {
          send(channel, payload) {
            if (['chat:stream:error', 'chat:stream:aborted'].includes(channel)) {
              terminal = payload?.error || channel;
            }
          },
        },
      });
      signal?.throwIfAborted();
      if (!outcome?.visualReviewReport) throw new Error(terminal || 'visual-review-no-report');
      return outcome.visualReviewReport;
    } finally {
      cancelDesktopVisualReview(handle);
    }
  }

  let visualReview = null;
  try {
    visualReview = requireDesktopVisualReview(handle, {
      goalPlanStore,
      mode: 'explorer',
      ephemeral: true,
      conversationId: null,
    });
    const rawProviders = typeof listProviders === 'function' ? await listProviders() : [];
    const providers = (Array.isArray(rawProviders) ? rawProviders : [])
      .filter((p) => p && p.apiKeyConfigured !== false);
    const provider = modelProviderId
      ? providers.find((p) => p.id === modelProviderId) ?? null
      : providers.find((p) => p.isDefault) ?? providers[0] ?? null;
    if (!provider) {
      throw new Error(modelProviderId ? 'visual-review-selected-provider-missing' : 'no_provider_configured');
    }
    requireVisualReviewProvider(provider);
    const systemContext = buildSystemContext(visualReview.workspacePath, {
      mode: 'explorer',
      provider: provider.provider || 'openai',
      model: provider.model,
      verifierContext: visualReview.verifierContext,
      goalPlanStore,
    });
    const systemPrompt = renderSystemContext(systemContext);
    const report = await runDesktopVisualReview({
      handle,
      provider,
      inferLlm,
      systemPrompt,
      streamId: verifierRunId,
      signal,
    });
    signal?.throwIfAborted();
    if (!report) throw new Error('visual-review-no-report');
    return report;
  } catch (error) {
    if (typeof error?.message === 'string' && error.message.startsWith('visual-review-')) {
      try { visualReview?.recordFailure?.(error.message); } catch { /* best-effort */ }
    }
    throw error;
  } finally {
    cancelDesktopVisualReview(handle);
  }
}
