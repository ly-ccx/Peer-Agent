// 订阅额度查询（GPT / Grok）。
// 数据源对齐 CodexBar：
// - GPT: ChatGPT backend wham/usage
// - Grok: grok.com GrokBuildBilling GetGrokCreditsConfig
// 只在 main 进程运行；复用已有 OAuth 登录态，不引入第三方依赖。

const QUOTA_TTL_MS = 60_000;

function requireHostPort(name, value) {
  if (typeof value !== 'function') {
    throw new TypeError(`subscription quota requires the ${name} host port`);
  }
  return value;
}
/** 新鲜缓存：TTL 内直接返回，避免重复打供应商接口。 */
const quotaCache = new Map(); // cacheKey -> { expiresAt, result }
/**
 * 上次成功额度：进程生命周期内保留，TTL 过期后仍可先回给 UI，
 * 便于设置页进入时立刻展示「上次额度」，再后台 force 静默刷新。
 */
const lastSuccessByKey = new Map(); // cacheKey -> result

const OAUTH_METHODS = new Set(['oauth_chatgpt', 'oauth_grok']);

function nowIso() {
  return new Date().toISOString();
}

function clampPercent(value) {
  if (typeof value !== 'number' || !Number.isFinite(value)) return null;
  return Math.max(0, Math.min(100, value));
}

function grokUsedPercent(floats) {
  const finite = floats.filter((value) => Number.isFinite(value) && value >= 0 && value <= 100);
  if (finite.length === 0) return null;
  if (finite.some((value) => value > 1)) return clampPercent(Math.max(...finite));
  return clampPercent(Math.max(...finite.map((value) => value * 100)));
}

function remainingFromUsed(usedPercent) {
  const used = clampPercent(usedPercent);
  if (used == null) return null;
  return clampPercent(100 - used);
}

function isoFromUnixSeconds(seconds) {
  if (typeof seconds !== 'number' || !Number.isFinite(seconds) || seconds <= 0) return undefined;
  // CodexBar 的 reset_at 可能是秒或毫秒
  const ms = seconds > 1e12 ? seconds : seconds * 1000;
  const date = new Date(ms);
  if (Number.isNaN(date.getTime())) return undefined;
  return date.toISOString();
}

function isoFromMaybeDate(value) {
  if (!value) return undefined;
  if (typeof value === 'number') return isoFromUnixSeconds(value);
  if (typeof value === 'string') {
    const asNum = Number(value);
    if (Number.isFinite(asNum) && asNum > 0) return isoFromUnixSeconds(asNum);
    const date = new Date(value);
    if (!Number.isNaN(date.getTime())) return date.toISOString();
  }
  return undefined;
}

function planTier(value) {
  if (typeof value !== 'string' || !/^[A-Za-z0-9 +_-]{1,48}$/.test(value.trim())) return undefined;
  const titled = value.trim().split(/[ +_-]+/).filter(Boolean)
    .map((part) => part[0].toUpperCase() + part.slice(1).toLowerCase()).join(' ');
  return titled || undefined;
}

function windowKind(id) {
  const suffix = String(id).includes('_') ? String(id).slice(String(id).lastIndexOf('_') + 1) : String(id);
  if (suffix === '5h') return 'rolling_5h';
  if (suffix === 'daily' || suffix === 'weekly' || suffix === 'monthly') return suffix;
  return 'session';
}

function windowLabel(seconds) {
  if (typeof seconds !== 'number' || !Number.isFinite(seconds) || seconds <= 0) return undefined;
  if (seconds <= 60 * 60 * 6) return '5h';
  if (seconds <= 60 * 60 * 48) return 'daily';
  if (seconds <= 60 * 60 * 24 * 10) return 'weekly';
  return 'monthly';
}

function plausibleReset(window, limitSeconds) {
  const raw = isoFromMaybeDate(window.reset_at ?? window.resetAt);
  const after = Number(window.reset_after_seconds ?? window.resetAfterSeconds);
  const horizon = Number.isFinite(limitSeconds) && limitSeconds > 0 ? limitSeconds + 3600 : undefined;
  if (raw) {
    const delta = Date.parse(raw) / 1000 - Date.now() / 1000;
    if (delta > 0 && (horizon == null || delta <= horizon)) return raw;
  }
  if (Number.isFinite(after) && after > 0 && (horizon == null || after <= horizon)) {
    return new Date(Date.now() + after * 1000).toISOString();
  }
  return undefined;
}

function failure(code, message) {
  return {
    success: false,
    status: code,
    error: message || code,
    fetchedAt: nowIso(),
  };
}

async function readJsonResponse(response) {
  const text = await response.text();
  if (!text) return null;
  try {
    return JSON.parse(text);
  } catch {
    return null;
  }
}

// ── GPT / ChatGPT subscription (wham/usage) ─────────────────────────────

/** @returns {Promise<import('@peer-agent/protocol').LlmSubscriptionQuota>} */
export async function fetchChatGptUsage({ accessToken, accountId, fetchImpl } = {}) {
  if (!accessToken) throw new Error('oauth_not_logged_in');
  const fetchHost = requireHostPort('fetchImpl', fetchImpl);

  const headers = {
    Authorization: `Bearer ${accessToken}`,
    Accept: 'application/json',
    'User-Agent': 'PeerAgent/1.0',
  };
  if (accountId) {
    headers['ChatGPT-Account-ID'] = accountId;
    headers['chatgpt-account-id'] = accountId;
  }

  const response = await fetchHost('https://chatgpt.com/backend-api/wham/usage', {
    method: 'GET',
    headers,
  });

  if (response.status === 401 || response.status === 403) {
    throw Object.assign(new Error('oauth_session_expired'), { code: 'oauth_session_expired' });
  }
  if (!response.ok) {
    const body = await response.text().catch(() => '');
    throw Object.assign(new Error(`usage_http_${response.status}:${body.slice(0, 160)}`), {
      code: 'quota_fetch_failed',
    });
  }

  const payload = await readJsonResponse(response);
  const rateLimit = payload?.rate_limit || payload?.rateLimit || null;
  const windows = [];
  pushLimitWindows(windows, rateLimit, '', true);
  pushLimitWindows(windows, payload?.code_review_rate_limit ?? payload?.codeReviewRateLimit, 'code_review', false);
  const additional = payload?.additional_rate_limits ?? payload?.additionalRateLimits;
  if (Array.isArray(additional)) {
    for (const row of additional) {
      const slug = limitSlug(row);
      if (!slug) continue;
      const nested = row?.rate_limit ?? row?.rateLimit;
      pushLimitWindows(windows, nested && typeof nested === 'object' ? nested : row, slug, false);
    }
  }

  if (windows.length === 0) {
    throw Object.assign(new Error('usage_parse_failed'), { code: 'quota_parse_failed' });
  }

  const primaryWindow = windows.find((window) => window.available !== false) ?? windows[0];
  const credits = chatgptCredits(payload);
  return {
    success: true,
    status: 'ok',
    provider: 'chatgpt',
    planLabel: planTier(payload?.plan_type) ?? planTier(payload?.planType),
    remainingPercent: primaryWindow.remainingPercent,
    usedPercent: primaryWindow.usedPercent,
    resetsAt: primaryWindow.resetsAt,
    ...(credits ? { credits } : {}),
    windows,
    fetchedAt: nowIso(),
  };
}

function plainNumber(value) {
  if (typeof value === 'number' && Number.isFinite(value)) return value;
  if (typeof value !== 'string' || !/^[+-]?(?:\d+\.?\d*|\.\d+)$/.test(value.trim().replace(/,/g, ''))) return undefined;
  const number = Number(value.trim().replace(/,/g, ''));
  return Number.isFinite(number) ? number : undefined;
}

function limitSlug(row) {
  const raw = row?.metered_feature ?? row?.meteredFeature ?? row?.id ?? row?.limit_name ?? row?.limitName ?? row?.title;
  if (typeof raw !== 'string') return undefined;
  const slug = raw.trim().toLowerCase().replace(/[^a-z0-9]+/g, '_').replace(/^_|_$/g, '').slice(0, 32);
  return slug || undefined;
}

function pushLimitWindows(windows, limits, prefix, keepNullPrimary) {
  if (!limits || typeof limits !== 'object') return;
  const owned = (key, camel) => Object.prototype.hasOwnProperty.call(limits, key)
    ? limits[key]
    : Object.prototype.hasOwnProperty.call(limits, camel) ? limits[camel] : undefined;
  const primary = owned('primary_window', 'primaryWindow');
  const secondary = owned('secondary_window', 'secondaryWindow');
  for (const [fallback, window, name] of [['5h', primary, 'primary'], ['weekly', secondary, 'secondary']]) {
    if (window === undefined) continue;
    if (window === null) {
      if (keepNullPrimary && name === 'primary' && secondary && typeof secondary === 'object') {
        windows.push({ id: '5h', kind: 'rolling_5h', label: '5h', available: false });
      }
      continue;
    }
    if (typeof window !== 'object') continue;
    const used = clampPercent(Number(window.used_percent ?? window.usedPercent));
    if (used == null) continue;
    const limitSeconds = Number(window.limit_window_seconds ?? window.limitWindowSeconds);
    const base = windowLabel(limitSeconds) || fallback;
    const id = prefix ? `${prefix}_${base}` : base;
    if (windows.some((item) => item.id === id)) continue;
    windows.push({
      id,
      kind: windowKind(id),
      label: id,
      available: true,
      remainingPercent: remainingFromUsed(used) ?? undefined,
      usedPercent: used,
      resetsAt: plausibleReset(window, limitSeconds),
    });
  }
}

function chatgptCredits(payload) {
  const raw = payload?.credits && typeof payload.credits === 'object' ? payload.credits : null;
  const resets = payload?.rate_limit_reset_credits ?? payload?.rateLimitResetCredits;
  const resetObject = resets && typeof resets === 'object' ? resets : null;
  if (!raw && !resetObject) return undefined;
  const credits = {
    hasCredits: raw?.has_credits === true || raw?.hasCredits === true,
    unlimited: raw?.unlimited === true,
  };
  const balance = plainNumber(raw?.balance);
  if (balance != null) credits.balance = balance;
  const messages = plainNumber(raw?.approx_local_messages ?? raw?.approxLocalMessages);
  if (messages != null) credits.approxLocalMessages = messages;
  const remaining = plainNumber(resetObject?.available_count ?? resetObject?.availableCount);
  if (remaining != null) credits.resetTokensRemaining = remaining;
  const applicable = plainNumber(resetObject?.applicable_available_count ?? resetObject?.applicableAvailableCount);
  if (applicable != null) credits.applicableResetTokens = applicable;
  const expires = isoFromMaybeDate(
    resetObject?.next_reset_token_expires_at
      ?? resetObject?.nextResetTokenExpiresAt
      ?? resetObject?.expires_at
      ?? resetObject?.expiresAt,
  );
  if (expires) credits.nextResetTokenExpiresAt = expires;
  return credits;
}


// ── Grok web billing (GetGrokCreditsConfig, grpc-web) ───────────────────

function readVarint(bytes, indexRef) {
  let result = 0n;
  let shift = 0n;
  while (indexRef.i < bytes.length) {
    const byte = BigInt(bytes[indexRef.i]);
    indexRef.i += 1;
    result |= (byte & 0x7fn) << shift;
    if ((byte & 0x80n) === 0n) return result;
    shift += 7n;
    if (shift > 63n) return null;
  }
  return null;
}

function decodeFixed32Float(bytes, offset) {
  if (offset + 4 > bytes.length) return null;
  const view = new DataView(bytes.buffer, bytes.byteOffset + offset, 4);
  return view.getFloat32(0, true);
}

function decodeFixed64Double(bytes, offset) {
  if (offset + 8 > bytes.length) return null;
  const view = new DataView(bytes.buffer, bytes.byteOffset + offset, 8);
  return view.getFloat64(0, true);
}

function collectProtoNumbers(bytes, depth = 0, out = { floats: [], varints: [], timestamps: [] }) {
  if (depth > 6) return out;
  const indexRef = { i: 0 };
  while (indexRef.i < bytes.length) {
    const key = readVarint(bytes, indexRef);
    if (key == null) break;
    const wireType = Number(key & 0x7n);
    const fieldNumber = Number(key >> 3n);
    if (wireType === 0) {
      const value = readVarint(bytes, indexRef);
      if (value == null) break;
      const asNumber = Number(value);
      out.varints.push(asNumber);
      // 可能是 unix 秒
      if (asNumber > 1_700_000_000 && asNumber < 2_200_000_000) out.timestamps.push(asNumber);
    } else if (wireType === 1) {
      const value = decodeFixed64Double(bytes, indexRef.i);
      indexRef.i += 8;
      if (value != null) {
        out.floats.push(value);
        if (value > 1_700_000_000 && value < 2_200_000_000) out.timestamps.push(value);
      }
    } else if (wireType === 2) {
      const length = readVarint(bytes, indexRef);
      if (length == null) break;
      const len = Number(length);
      if (len < 0 || indexRef.i + len > bytes.length) break;
      const nested = bytes.subarray(indexRef.i, indexRef.i + len);
      indexRef.i += len;
      collectProtoNumbers(nested, depth + 1, out);
    } else if (wireType === 5) {
      const value = decodeFixed32Float(bytes, indexRef.i);
      indexRef.i += 4;
      if (value != null) out.floats.push(value);
    } else {
      break;
    }
    void fieldNumber;
  }
  return out;
}

function parseGrokGrpcWeb(body) {
  const bytes = body instanceof Uint8Array ? body : new Uint8Array(body);
  const frames = [];
  let i = 0;
  while (i + 5 <= bytes.length) {
    const flags = bytes[i];
    const length = (bytes[i + 1] << 24) | (bytes[i + 2] << 16) | (bytes[i + 3] << 8) | bytes[i + 4];
    i += 5;
    if (length < 0 || i + length > bytes.length) break;
    if ((flags & 0x80) === 0) frames.push(bytes.subarray(i, i + length));
    i += length;
  }

  const payloads = frames.length > 0 ? frames : [bytes];
  const floats = [];
  const timestamps = [];
  for (const payload of payloads) {
    const scan = collectProtoNumbers(payload);
    floats.push(...scan.floats);
    timestamps.push(...scan.timestamps);
  }

  // One frame is either a 0–100 percent or a 0–1 ratio. A value above 1
  // selects the percent scale for the whole frame.
  let usedPercent = grokUsedPercent(floats);

  if (usedPercent == null && timestamps.length > 0) {
    usedPercent = 0;
  }
  if (usedPercent == null) {
    throw Object.assign(new Error('quota_parse_failed'), { code: 'quota_parse_failed' });
  }

  const futureTs = timestamps
    .map((value) => (value > 1e12 ? value / 1000 : value))
    .filter((value) => value * 1000 > Date.now())
    .sort((a, b) => a - b);
  const resetsAt = futureTs.length > 0 ? isoFromUnixSeconds(futureTs[0]) : undefined;
  const remainingPercent = remainingFromUsed(usedPercent);

  return {
    success: true,
    status: 'ok',
    provider: 'grok',
    remainingPercent: remainingPercent ?? undefined,
    usedPercent,
    resetsAt,
    windows: [{
      id: 'weekly',
      kind: 'weekly',
      label: '每周',
      available: true,
      remainingPercent: remainingPercent ?? undefined,
      usedPercent,
      resetsAt,
    }],
    fetchedAt: nowIso(),
  };
}

/** @returns {Promise<import('@peer-agent/protocol').LlmSubscriptionQuota>} */
export async function fetchGrokQuota({ accessToken, fetchImpl } = {}) {
  if (!accessToken) throw new Error('oauth_not_logged_in');
  const fetchHost = requireHostPort('fetchImpl', fetchImpl);

  // 空 gRPC-web 消息帧：1 byte flags + 4 byte length(0)
  const emptyFrame = new Uint8Array([0x00, 0x00, 0x00, 0x00, 0x00]);
  const response = await fetchHost('https://grok.com/grok_api_v2.GrokBuildBilling/GetGrokCreditsConfig', {
    method: 'POST',
    headers: {
      Authorization: `Bearer ${accessToken}`,
      'Content-Type': 'application/grpc-web+proto',
      Accept: 'application/grpc-web+proto',
      'X-Grpc-Web': '1',
      'X-User-Agent': 'PeerAgent/1.0',
      Origin: 'https://grok.com',
      Referer: 'https://grok.com/?_s=usage',
      'User-Agent': 'PeerAgent/1.0',
    },
    body: emptyFrame,
  });

  if (response.status === 401 || response.status === 403) {
    throw Object.assign(new Error('oauth_session_expired'), { code: 'oauth_session_expired' });
  }
  if (!response.ok) {
    const text = await response.text().catch(() => '');
    throw Object.assign(new Error(`quota_http_${response.status}:${text.slice(0, 160)}`), {
      code: 'quota_fetch_failed',
    });
  }

  const buffer = new Uint8Array(await response.arrayBuffer());
  return parseGrokGrpcWeb(buffer);
}

// ── Facade ──────────────────────────────────────────────────────────────

export function supportsSubscriptionQuota(authMethod) {
  return OAUTH_METHODS.has(authMethod);
}

export async function fetchProviderSubscriptionQuota({
  providerId,
  llmConfigStore,
  force = false,
  fetchImpl,
  resolveCredential,
  getCredentialErrorCode,
} = {}) {
  if (!providerId) return failure('invalid_request', 'provider id required');
  const providers = llmConfigStore.listProviders() || [];
  const provider = providers.find((item) => item.id === providerId) || null;
  if (!provider) return failure('not_found', 'Provider not found');

  const authMethod = provider.authMethod || 'api_key';
  if (!supportsSubscriptionQuota(authMethod)) {
    return failure('unsupported', 'Subscription quota is only available for ChatGPT or Grok OAuth');
  }

  if (provider.oauthStatus?.status === 'disconnected') {
    return failure('not_logged_in', 'Not logged in');
  }

  const credentialId = provider.credentialId || provider.groupId || provider.id;
  const cacheKey = JSON.stringify([credentialId, authMethod, provider.channelId, provider.baseUrl,
    provider.accountUsageRevision, provider.oauthStatus?.accountId, provider.oauthStatus?.email]);
  const cached = quotaCache.get(cacheKey);
  if (!force && cached && cached.expiresAt > Date.now()) {
    return { ...cached.result, cached: true };
  }
  // TTL 过期后仍优先回上次成功结果，让 UI 能先渲染再静默 force 刷新。
  if (!force) {
    const lastSuccess = lastSuccessByKey.get(cacheKey);
    if (lastSuccess?.success) {
      return { ...lastSuccess, cached: true };
    }
  }

  try {
    const resolveCredentialHost = requireHostPort('resolveCredential', resolveCredential);
    const credential = await resolveCredentialHost({ provider, llmConfigStore });
    const accessToken = credential.apiKey;
    const accountId = credential.accountId || provider.oauthStatus?.accountId;
    let result = authMethod === 'oauth_chatgpt'
      ? await fetchChatGptUsage({ accessToken, accountId, fetchImpl })
      : await fetchGrokQuota({ accessToken, fetchImpl });

    result = {
      ...result,
      providerId,
      authMethod,
      accountId: accountId || undefined,
    };
    quotaCache.set(cacheKey, { expiresAt: Date.now() + QUOTA_TTL_MS, result });
    if (result.success) {
      lastSuccessByKey.set(cacheKey, result);
    }
    return result;
  } catch (error) {
    const credentialErrorCode = typeof getCredentialErrorCode === 'function'
      ? getCredentialErrorCode(error)
      : null;
    const code = error?.code || credentialErrorCode || 'quota_fetch_failed';
    if (code === 'oauth_not_logged_in') {
      return failure('not_logged_in', error.message || 'Not logged in');
    }
    if (code === 'oauth_session_expired' || code === 'oauth_token_refresh_failed') {
      return failure('session_expired', error.message || 'Session expired');
    }
    return failure(code === 'quota_parse_failed' ? 'parse_failed' : 'fetch_failed', error?.message || 'Quota fetch failed');
  }
}

export function clearSubscriptionQuotaCache() {
  quotaCache.clear();
  lastSuccessByKey.clear();
}

/** 仅让新鲜 TTL 失效，保留 lastSuccess（测试/调试用）。 */
export function expireFreshSubscriptionQuotaCache() {
  for (const [key, entry] of quotaCache.entries()) {
    quotaCache.set(key, { ...entry, expiresAt: 0 });
  }
}
