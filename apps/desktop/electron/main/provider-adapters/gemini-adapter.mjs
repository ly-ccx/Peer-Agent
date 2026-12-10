import { sendGeminiStream as sendSharedGeminiStream } from '../host-runtime/index.mjs';
import { fetchWithConnectionRecovery } from '../provider-transports/recovering-fetch.mjs';
import { trackVisualAdapterResponse } from '../provider-transports/visual-request-context.mjs';

/**
 * Desktop host adapter for the shared Gemini stream algorithm.
 * Electron owns the concrete network transport; the shared runtime owns request
 * encoding, SSE parsing, tracing, and stream result behavior.
 */
export async function sendGeminiStream(input = {}) {
  return trackVisualAdapterResponse('gemini', input, () => sendSharedGeminiStream({
    ...input,
    fetchImpl: input.fetchImpl ?? fetchWithConnectionRecovery,
  }));
}
