// OpenAI Chat Completions token-limit field.
// Keep this predicate aligned with crates/peer-runtime wire::uses_max_completion_tokens
// and packages/runtime-node/src/provider-encoders/openai-completion-tokens.mjs.

export const OPENAI_COMPLETION_TOKEN_PROBE = 16;

const COMPLETION_TOKEN_MODEL = /^(?:gpt-(?:[5-9]|1\d)(?:[.-].*)?|o[134](?:-.*)?|codex-mini.*)$/;

export function usesMaxCompletionTokens(model) {
  const raw = String(model ?? '').trim().toLowerCase();
  if (!raw) return false;
  const slash = raw.lastIndexOf('/');
  const id = (slash >= 0 ? raw.slice(slash + 1) : raw).trim();
  return COMPLETION_TOKEN_MODEL.test(id);
}

function quotedIdent(rest) {
  const text = String(rest || '').trimStart();
  const quote = text[0];
  if (quote !== "'" && quote !== '"' && quote !== '`') return null;
  const end = text.indexOf(quote, 1);
  if (end <= 1) return null;
  const ident = text.slice(1, end);
  return /^[a-z0-9_]+$/.test(ident) ? ident : null;
}

function rejectedParameter(lower) {
  const marker = 'unsupported parameter:';
  const markerAt = lower.indexOf(marker);
  if (markerAt >= 0) return quotedIdent(lower.slice(markerAt + marker.length));
  const paramAt = lower.indexOf('"param"');
  if (paramAt < 0) return null;
  const rest = lower.slice(paramAt + '"param"'.length).trimStart();
  if (!rest.startsWith(':')) return null;
  return quotedIdent(rest.slice(1));
}

function suggestedParameter(lower) {
  const at = lower.indexOf('use ');
  if (at < 0) return null;
  return quotedIdent(lower.slice(at + 4));
}

function asksForMaxCompletionTokens(lower) {
  if (!lower.includes('max_completion_tokens')) return false;
  if (!lower.includes('max_tokens') && !lower.includes('unsupported parameter')) return false;
  const rejected = rejectedParameter(lower);
  if (rejected === 'max_tokens') return true;
  if (rejected === 'max_completion_tokens') return false;
  if (rejected) return suggestedParameter(lower) === 'max_completion_tokens';
  return suggestedParameter(lower) !== 'max_tokens';
}

function rejectsMaxCompletionTokens(lower) {
  const rejected = rejectedParameter(lower);
  if (rejected === 'max_completion_tokens') return true;
  if (rejected === 'max_tokens') return false;
  if (suggestedParameter(lower) === 'max_tokens' && lower.includes('max_completion_tokens')) return true;
  if (rejected) return false;
  const negative = ['not supported', 'unsupported', 'unrecognized', 'unknown parameter', 'invalid parameter']
    .some((word) => lower.includes(word));
  return lower.includes('max_completion_tokens') && negative;
}

function rejectsTemperature(lower) {
  const rejected = rejectedParameter(lower);
  if (rejected === 'temperature') return true;
  if (rejected) return false;
  return lower.includes('temperature')
    && ['not supported', 'unsupported', 'unrecognized', 'unknown parameter'].some((word) => lower.includes(word));
}

function floorCompletionProbe(value) {
  const numeric = Number(value);
  if (Number.isFinite(numeric) && numeric < OPENAI_COMPLETION_TOKEN_PROBE) return OPENAI_COMPLETION_TOKEN_PROBE;
  return value;
}

/**
 * One HTTP 400 parameter adaptation. Returns a new body, or null when the
 * rejection is not a token-field or temperature mismatch.
 * @param {Record<string, unknown>} body
 * @param {number} status
 * @param {string} errorText
 */
export function adaptOpenAIChatParamRejection(body, status, errorText) {
  if (Number(status) !== 400 || !body || typeof body !== 'object' || Array.isArray(body)) return null;
  const lower = String(errorText || '').toLowerCase();
  const sentMax = Object.hasOwn(body, 'max_tokens') && !Object.hasOwn(body, 'max_completion_tokens');
  const sentCompletion = Object.hasOwn(body, 'max_completion_tokens') && !Object.hasOwn(body, 'max_tokens');
  const next = { ...body };
  let changed = false;
  if (sentMax && asksForMaxCompletionTokens(lower)) {
    next.max_completion_tokens = floorCompletionProbe(body.max_tokens);
    delete next.max_tokens;
    changed = true;
  } else if (sentCompletion && rejectsMaxCompletionTokens(lower)) {
    next.max_tokens = body.max_completion_tokens;
    delete next.max_completion_tokens;
    changed = true;
  }
  if (Object.hasOwn(next, 'temperature') && rejectsTemperature(lower)) {
    delete next.temperature;
    changed = true;
  }
  return changed ? next : null;
}
