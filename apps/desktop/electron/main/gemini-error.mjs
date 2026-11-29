const RATE = /\b(?:rpm|tpm|rpd)\b|perminute|perday|per_minute|per_day|per minute|per day|rate_limit|rate limit/i;
const SPEND = /spend_cap|spend cap|spending limit|spending cap|monthly spend|billing limit|billing_limit|billing_hard_limit|prepay funds|prepaid balance|credits exhausted|credits_exhausted|quota_exhausted|insufficient_quota/i;

export function classifyGemini429(body) {
  let error;
  if (typeof body === 'string' && Buffer.byteLength(body) <= 64 * 1024) {
    try {
      const parsed = JSON.parse(body);
      error = (Array.isArray(parsed) ? parsed[0] : parsed)?.error;
    } catch { /* The HTTP status is still a usage-limit observation. */ }
  }
  const evidence = [error?.message];
  let retryAfterMs;
  for (const detail of Array.isArray(error?.details) ? error.details.slice(0, 32) : []) {
    if (detail?.['@type'] === 'type.googleapis.com/google.rpc.QuotaFailure' && Array.isArray(detail.violations)) {
      for (const violation of detail.violations.slice(0, 32)) {
        evidence.push(violation?.quotaId, violation?.quotaMetric, violation?.description);
      }
    } else if (detail?.['@type'] === 'type.googleapis.com/google.rpc.ErrorInfo') {
      evidence.push(detail.reason, detail.metadata?.quota_limit, detail.metadata?.quota_metric);
    } else if (detail?.['@type'] === 'type.googleapis.com/google.rpc.RetryInfo'
       && /^\d+(?:\.\d{1,9})?s$/.test(detail.retryDelay) && retryAfterMs === undefined) {
      const [whole, fraction = ''] = detail.retryDelay.slice(0, -1).split('.');
      const millis = Number(whole) * 1000 + Number(fraction.slice(0, 3).padEnd(3, '0')) +
        Number(/[1-9]/.test(fraction.slice(3)));
      if (Number.isSafeInteger(millis)) retryAfterMs = millis;
    }
  }
  const safe = evidence.filter(text => typeof text === 'string' && text.length <= 4096);
  const rate = safe.some(text => RATE.test(text));
  const spend = safe.some(text => SPEND.test(text));
  const errorCategory = rate === spend ? 'gemini_usage_limit_unknown' :
    rate ? 'gemini_rate_limited' : 'gemini_spend_or_quota_exhausted';
  return { errorCategory, ...(retryAfterMs !== undefined ? { retryAfterMs } : {}) };
}
