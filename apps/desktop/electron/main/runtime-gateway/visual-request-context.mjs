import { AsyncLocalStorage } from 'node:async_hooks';
import { createHash, randomUUID } from 'node:crypto';
import { snapshotVisualResponse, inspectVisualJudgmentCandidate } from './visual-judgment-candidate.mjs';
import {
  collectProjectedPreviewObservations,
  desktopPreviewObservationSource,
  getDesktopPreviewService,
} from './desktop-preview-service.mjs';

const requests = new AsyncLocalStorage();
const adapters = new AsyncLocalStorage();
const verifiedResponses = new WeakMap();

export const hashVisualBytes = bytes => createHash('sha256').update(bytes).digest('hex');

function pngHash(base64) {
  if (typeof base64 !== 'string' || base64.length > 12 * 1024 * 1024
    || !/^[A-Za-z0-9+/]+={0,2}$/.test(base64)) return null;
  const bytes = Buffer.from(base64, 'base64');
  if (bytes.toString('base64') !== base64 || bytes.subarray(0, 8).toString('hex') !== '89504e470d0a1a0a') return null;
  return hashVisualBytes(bytes);
}

export function visualDataUrlHash(url) {
  return typeof url === 'string' && url.startsWith('data:image/png;base64,')
    ? pngHash(url.slice('data:image/png;base64,'.length)) : null;
}

export function encodedVisualImageHashes(bodyText, wire) {
  const hashes = new Set();
  if (typeof bodyText !== 'string') return hashes;
  let body;
  try { body = JSON.parse(bodyText); } catch { return hashes; }
  if (!body || typeof body !== 'object' || Array.isArray(body)) return hashes;
  const array = value => Array.isArray(value) ? value : [];
  const add = hash => { if (hash) hashes.add(hash); };
  if (wire === 'openai' || wire === 'openai-chat') {
    for (const message of array(body.messages)) {
      if (message?.role !== 'user') continue;
      for (const block of Array.isArray(message.content) ? message.content : []) {
        if (block?.type === 'image_url') add(visualDataUrlHash(block.image_url?.url));
      }
    }
  } else if (wire === 'openai-responses') {
    for (const message of Array.isArray(body.input) ? body.input : []) {
      if (message?.role !== 'user') continue;
      for (const block of Array.isArray(message.content) ? message.content : []) {
        if (block?.type === 'input_image') add(visualDataUrlHash(block.image_url));
      }
    }
  } else if (wire === 'anthropic' || wire === 'anthropic-messages') {
    for (const message of array(body.messages)) {
      if (message?.role !== 'user') continue;
      for (const block of Array.isArray(message.content) ? message.content : []) {
        const blocks = block?.type === 'tool_result' && Array.isArray(block.content) ? block.content : [block];
        for (const image of blocks) {
          if (image?.type === 'image' && image.source?.type === 'base64' && image.source.media_type === 'image/png') add(pngHash(image.source.data));
        }
      }
    }
  } else if (wire === 'gemini') {
    const request = body.request && typeof body.request === 'object' ? body.request : body;
    for (const message of array(request.contents)) {
      if (message?.role !== 'user') continue;
      for (const part of array(message.parts)) {
        if (part?.inlineData?.mimeType === 'image/png') add(pngHash(part.inlineData.data));
      }
    }
  }
  return hashes;
}

// One-use host proof, never reconstructed from receipt JSON or model text.
export function consumeVerifiedVisualResponse(response, scope) {
  const proof = verifiedResponses.get(response);
  if (!proof || ['goalPlanStore', 'workspacePath', 'conversationId', 'streamId', 'reviewToken'].some(key => proof[key] !== scope[key])) {
    throw new Error('visual-review-response-unbound');
  }
  verifiedResponses.delete(response);
  proof.signal?.throwIfAborted();
  proof.validate();
  if (snapshotVisualResponse(response, proof.wire).responseHash !== proof.responseHash) throw new Error('visual-review-response-changed');
  return {
    modelRunId: proof.modelRunId,
    requestId: proof.requestId,
    observations: proof.observations,
    text: proof.text,
    candidate: proof.candidate,
    responseHash: proof.responseHash,
  };
}

export function trackVisualAdapterResponse(wire, options, invoke) {
  const context = requests.getStore();
  if (!context?.active) return invoke();
  if (options.model !== context.model || options.streamId !== context.streamId) {
    throw new Error('visual-request-adapter-mismatch');
  }
  const adapter = { context, wire, attempts: [], active: true };
  return adapters.run(adapter, async () => {
    try {
      const response = await invoke();
      context.signal?.throwIfAborted();
      options.signal?.throwIfAborted();
      if (context.active && response && typeof response === 'object') {
        context.responses.set(response, {
          wire,
          attempt: adapter.attempts.at(-1),
          snapshot: snapshotVisualResponse(response, wire),
        });
      }
      return response;
    } finally { adapter.active = false; }
  });
}

function responseBinding(context, response, status) {
  if (status !== 'response-completed') return { status: 'unbound', reason: 'request-incomplete' };
  const binding = response && typeof response === 'object' ? context.responses.get(response) : null;
  if (!binding) return { status: 'unbound', reason: 'untracked-response' };
  if (!binding.attempt || binding.attempt !== context.attempts.at(-1)
    || !binding.attempt.imagesPresent || !binding.attempt.httpOk) {
    return { status: 'unbound', reason: 'attempt-mismatch' };
  }
  if (snapshotVisualResponse(response, binding.wire).responseHash !== binding.snapshot.responseHash) {
    return { status: 'unbound', reason: 'response-changed' };
  }
  return {
    status: 'bound',
    wire: binding.wire,
    attemptId: binding.attempt.attemptId,
    responseHash: binding.snapshot.responseHash,
    candidate: inspectVisualJudgmentCandidate(binding.snapshot, context.observations),
  };
}

export function createVisualRequestScope({ messages, goalPlanStore, workspacePath, conversationId, streamId, model, signal, reviewToken }) {
  const visuals = collectProjectedPreviewObservations(messages);
  if (!visuals.length) return { send: invoke => requests.run(null, invoke) };
  if (reviewToken == null) throw new Error('visual-request-review-pending');
  const provider = getDesktopPreviewService(goalPlanStore, workspacePath);
  if (!provider) throw new Error('visual-request-service-unavailable');
  const sources = visuals.map(visual => {
    const source = desktopPreviewObservationSource(visual);
    if (source?.goalPlanStore !== goalPlanStore || source?.conversationId !== conversationId
      || getDesktopPreviewService(source.goalPlanStore, source.workspaceRoot) !== provider) {
      throw new Error('visual-request-scope-mismatch');
    }
    return { visual, source };
  });
  const validate = () => sources.map(({ visual, source }) => {
    if (getDesktopPreviewService(goalPlanStore, workspacePath) !== provider) {
      throw new Error('visual-request-service-unavailable');
    }
    const stored = provider.validateVisualSource(visual, source);
    if (visualDataUrlHash(visual.dataUrl) !== stored.artifactHash) throw new Error('visual-request-image-mismatch');
    return Object.fromEntries([
      'planId', 'conversationId', 'workspacePath', 'artifactRef', 'artifactHash',
      'evidenceRef', 'toolCallId', 'instanceId', 'buildFingerprint', 'sourceFingerprint', 'requirementRevision', 'scene',
    ].map(key => [key, stored[key]]));
  });
  const verify = () => Promise.all(sources.map(({ visual, source }) => provider.verifyVisualSource?.(visual, source)));
  return {
    async send(invoke) {
      signal?.throwIfAborted();
      const observations = validate();
      const modelRunId = randomUUID();
      const receipt = provider.requestReceipts.start({ streamId, model, modelRunId, observations });
      const context = {
        receipt, observations, validate, verify, streamId, model, signal,
        responses: new WeakMap(), attempts: [], active: true,
      };
      return requests.run(context, async () => {
        try {
          const response = await invoke();
          signal?.throwIfAborted();
          await verify();
          validate();
          const status = response?.ok === true && !response.streamError && !response.providerError
            ? (context.attempts.at(-1)?.imagesPresent && context.attempts.at(-1)?.httpOk
              ? 'response-completed' : 'image-not-transported') : 'response-failed';
          const binding = responseBinding(context, response, status);
          receipt.finish(status, binding);
          if (binding.status === 'bound') {
            verifiedResponses.set(response, {
              goalPlanStore, workspacePath, conversationId, streamId, modelRunId, reviewToken,
              requestId: receipt.requestId, signal, validate, observations,
              ...binding, text: context.responses.get(response).snapshot.text,
            });
          }
          return response;
        } catch (error) {
          receipt.finish(signal?.aborted || error?.name === 'AbortError' ? 'cancelled' : 'failed');
          throw error;
        } finally { context.active = false; }
      });
    },
  };
}

export async function observeVisualTransportAttempt(init, { provider: wire, model, streamId }, invoke) {
  const context = requests.getStore();
  if (!context?.active) return invoke();
  if (context.model !== model || context.streamId !== streamId) throw new Error('visual-request-transport-mismatch');
  context.signal?.throwIfAborted();
  init.signal?.throwIfAborted();
  await context.verify();
  context.validate();
  const hashes = encodedVisualImageHashes(init.body, wire);
  const imagesPresent = context.observations.every(observation => hashes.has(observation.artifactHash));
  const attempt = { attemptId: randomUUID(), imagesPresent, httpOk: false };
  const finish = context.receipt.attempt({
    attemptId: attempt.attemptId, wire, model, imagesPresent,
    bodyHash: typeof init.body === 'string' ? hashVisualBytes(init.body) : null,
  });
  context.attempts.push(attempt);
  const adapter = adapters.getStore();
  if (adapter?.active && adapter.context === context && adapter.wire === wire) adapter.attempts.push(attempt);
  try {
    const response = await invoke();
    context.signal?.throwIfAborted();
    init.signal?.throwIfAborted();
    attempt.httpOk = response.ok === true;
    finish({ status: response.ok ? 'http-response' : 'http-error', httpStatus: response.status });
    return response;
  } catch (error) {
    finish({
      status: context.signal?.aborted || init.signal?.aborted || error?.name === 'AbortError'
        ? 'cancelled' : 'transport-failed',
    });
    throw error;
  }
}
