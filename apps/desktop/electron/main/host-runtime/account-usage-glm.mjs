function planTier(value) {
  if (typeof value !== 'string' || !/^[A-Za-z0-9 +_-]{1,48}$/.test(value.trim())) return undefined;
  const titled = value.trim().split(/[ +_-]+/).filter(Boolean)
    .map((part) => part[0].toUpperCase() + part.slice(1).toLowerCase()).join(' ');
  return titled || undefined;
}

function glmIdentity(item) {
  const duration = Number.isSafeInteger(item.number) ? item.number : undefined;
  if (item.type === 'TIME_LIMIT') {
    if (item.unit === 5) return ['mcp_monthly', 'mcp', 'MCP 额度'];
    if (item.unit === 6) return ['mcp_weekly', 'mcp', 'MCP 额度'];
    if (item.unit === 3 && duration === 5) return ['mcp_5h', 'mcp', 'MCP 额度'];
    if (item.unit === 1) return ['mcp_daily', 'mcp', 'MCP 额度'];
    return ['mcp', 'mcp', 'MCP 额度'];
  }
  let id;
  let kind;
  if (item.unit === 3 && duration === 5) { id = '5h'; kind = 'rolling_5h'; }
  else if (item.unit === 6) { id = 'weekly'; kind = 'weekly'; }
  else if (item.unit === 5) { id = 'monthly'; kind = 'monthly'; }
  else if (item.unit === 1) { id = 'daily'; kind = 'daily'; }
  else return [item.type === 'CREDIT_LIMIT' ? 'credit_plan' : 'plan', 'session', '计划额度'];
  if (item.type === 'CREDIT_LIMIT') id = `credit_${id}`;
  const units = { 1: '天', 3: '小时', 5: '月', 6: '周' };
  const label = duration && units[item.unit] ? `${duration} ${units[item.unit]}` : '计划额度';
  return [id, kind, label];
}

/** GLM personal Coding Plan quota; region routing belongs to the adapter registry. */
export function parseGlmUsage(payload, now = Date.now()) {
  const windows = [];
  if (payload?.success === true && payload.code === 200 && Array.isArray(payload.data?.limits)) {
    for (const item of payload.data.limits) {
      const rawPercentage = Number(item?.percentage);
      const percentage = Number.isFinite(rawPercentage) && rawPercentage >= 0 && rawPercentage <= 100
        ? rawPercentage : undefined;
      if (!item || !['TOKENS_LIMIT', 'CREDIT_LIMIT', 'TIME_LIMIT'].includes(item.type)) continue;
      const identity = glmIdentity(item);
      if (!identity) continue;
      const [id, kind, label] = identity;
      const count = (value) => Number.isSafeInteger(value) && value >= 0 ? value : undefined;
      const limit = count(item.usage);
      const current = count(item.currentValue);
      const remaining = count(item.remaining);
      const used = limit !== undefined && remaining !== undefined
        ? Math.max(0, limit - remaining, current ?? 0) : current;
      const measured = limit > 0 && used !== undefined ? used / limit * 100 : percentage;
      if (measured === undefined) continue;
      const usedPercent = Math.max(0, Math.min(100, measured));
      const units = { 1: ['天', 1440], 3: ['小时', 60], 5: ['月', 43200], 6: ['周', 10080] };
      const duration = count(item.number);
      const unit = units[item.unit];
      const minutes = duration && unit ? duration * unit[1] : undefined;
      const isMcp = item.type === 'TIME_LIMIT';
      const reset = count(item.nextResetTime);
      const plausible = reset !== undefined && reset <= 8.64e15 && (isMcp || minutes !== 300 || reset <= now + 18_060_000);
      windows.push({
        id, kind, label, available: true,
        usedPercent, remainingPercent: Math.max(0, Math.min(100, 100 - usedPercent)), limit, used, remaining,
        resetsAt: plausible ? new Date(reset).toISOString() : undefined,
        source: 'api_key', scope: 'subscription',
      });
    }
  }
  return {
    success: windows.length > 0, status: windows.length ? 'ok' : 'invalid_response', windows, partial: true,
    planLabel: planTier(payload?.data?.level),
    unavailable: [{ dimension: 'balance', reason: 'Coding Plan 额度不是现金余额' }, { dimension: 'spend', reason: '当前查询不包含费用明细' }],
  };
}
