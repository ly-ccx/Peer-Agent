import { sendAnthropicMessagesStream as sendSharedAnthropicMessagesStream } from '../host-runtime/index.mjs';
import { fetchWithConnectionRecovery } from '../provider-transports/recovering-fetch.mjs';
import { trackVisualAdapterResponse } from '../provider-transports/visual-request-context.mjs';

/**
 * Desktop host adapter for the shared Anthropic Messages stream algorithm.
 * Electron owns the concrete network transport; the shared runtime owns request
 * encoding, SSE parsing, tracing, and stream result behavior.
 */
export async function sendAnthropicMessagesStream(input = {}) {
  return trackVisualAdapterResponse('anthropic', input, () => sendSharedAnthropicMessagesStream({
    ...input,
    fetchImpl: input.fetchImpl ?? fetchWithConnectionRecovery,
  }));
}
