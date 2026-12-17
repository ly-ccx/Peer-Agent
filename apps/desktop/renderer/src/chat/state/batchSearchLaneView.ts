import { isRecord } from '../utils/records.ts';

/**
 * batch_search 分路(lane)视图模型。
 *
 * 把 batch_search 工具卡的 args(queries) 与 result(聚合 JSON 字符串/对象) 折叠成
 * 一份按 laneId 唯一的子路状态列表，供 UI 还原截图式"分路检索"
 * （检索中 / 已检索 · N 个结果）。
 *
 * 折叠规则（reducer 语义）：
 *  - 以 args.queries 的顺序与 id 为基准，建立每条 lane 的初始 pending 态。
 *  - result.lanes（聚合 Provider 返回的终态）按 laneId 覆盖对应 lane 的最新阶段
 *    与结果计数；同一 laneId 多次出现时后者覆盖前者（取最新）。
 *  - result 尚未到达（运行中）时，所有 lane 保持 pending（running 显示），
 *    实时逐条 running 中间态依赖未来的 lane 进度事件 IPC seam（本期由终态兜底）。
 *
 * 设计文档：docs/design/batch-search-parallel-aggregation.md
 */

export type BatchLanePhase =
  | 'pending'
  | 'running'
  | 'completed'
  | 'failed'
  | 'timeout'
  | 'cancelled';

export interface BatchSearchLaneView {
  readonly laneId: string;
  readonly label?: string;
  readonly query: string;
  readonly phase: BatchLanePhase;
  readonly resultCount?: number;
  readonly errorMessage?: string;
}

export interface BatchSearchAggregateView {
  readonly totalUniqueMatches: number;
  readonly truncated: boolean;
  readonly matches: readonly {
    readonly path: string;
    readonly line: number;
    readonly text: string;
    readonly hitCount: number;
    readonly laneIds: readonly string[];
  }[];
}

export interface BatchSearchView {
  readonly lanes: readonly BatchSearchLaneView[];
  readonly aggregate?: BatchSearchAggregateView;
  readonly status: 'running' | 'success' | 'partial' | 'failed' | 'cancelled' | 'blocked';
}

const VALID_PHASES = new Set<BatchLanePhase>([
  'pending',
  'running',
  'completed',
  'failed',
  'timeout',
  'cancelled',
]);

function coercePhase(value: unknown): BatchLanePhase | undefined {
  return typeof value === 'string' && VALID_PHASES.has(value as BatchLanePhase)
    ? (value as BatchLanePhase)
    : undefined;
}

function parseMaybeJson(value: unknown): unknown {
  if (isRecord(value)) return value;
  if (typeof value === 'string' && value.trim().length > 0) {
    try {
      return JSON.parse(value);
    } catch {
      return undefined;
    }
  }
  return undefined;
}

function extractErrorText(record: Record<string, unknown> | undefined): string | undefined {
  if (!record) return undefined;
  if (typeof record.errorMessage === 'string' && record.errorMessage.trim()) {
    return record.errorMessage.trim();
  }
  if (typeof record.reason === 'string' && record.reason.trim()) {
    return record.reason.trim();
  }
  if (typeof record.error === 'string' && record.error.trim()) {
    return record.error.trim();
  }
  if (isRecord(record.error)) {
    const message = typeof record.error.message === 'string' ? record.error.message.trim() : '';
    const code = typeof record.error.code === 'string' ? record.error.code.trim() : '';
    if (message) return message;
    if (code) return code;
  }
  return undefined;
}

/**
 * 解码截断 JSON 中某个字符串字段的部分原始值（例如外层流截断后的 `"preview":"{\"status\":...`）。
 */
function extractPartialJsonStringField(raw: string, fieldName: string): string | undefined {
  const keyMatch = new RegExp(`"${fieldName}"\\s*:\\s*"`).exec(raw);
  if (!keyMatch) return undefined;
  let i = keyMatch.index + keyMatch[0].length;
  let out = '';
  while (i < raw.length) {
    const ch = raw[i];
    if (ch === '"') break;
    if (ch === '\\') {
      if (i + 1 >= raw.length) break;
      const next = raw[i + 1];
      if (next === '"' || next === '\\' || next === '/') {
        out += next;
        i += 2;
      } else if (next === 'n') {
        out += '\n';
        i += 2;
      } else if (next === 'r') {
        out += '\r';
        i += 2;
      } else if (next === 't') {
        out += '\t';
        i += 2;
      } else if (next === 'b') {
        out += '\b';
        i += 2;
      } else if (next === 'f') {
        out += '\f';
        i += 2;
      } else if (next === 'u' && i + 5 < raw.length) {
        const hex = raw.slice(i + 2, i + 6);
        if (/^[0-9a-fA-F]{4}$/.test(hex)) {
          out += String.fromCharCode(parseInt(hex, 16));
          i += 6;
        } else {
          break;
        }
      } else {
        break;
      }
      continue;
    }
    out += ch;
    i += 1;
  }
  return out.length > 0 ? out : undefined;
}

/**
 * 从 Rust `local_tool_result_ref.preview` 截断的 JSON 头部中无回溯恢复
 * 顶层 status、已完整的 lanes 对象以及（若存在）aggregated.totalUniqueMatches。
 */
function extractTruncatedBatchSearchPreview(
  preview: string,
  envelopeStatus?: unknown,
): Record<string, unknown> {
  const full = parseMaybeJson(preview);
  if (isRecord(full)) return full;

  const statusMatch = preview.match(/"status"\s*:\s*"(success|partial|failed|cancelled|blocked|denied|completed)"/);
  const status = statusMatch?.[1]
    ?? (typeof envelopeStatus === 'string' && envelopeStatus ? envelopeStatus : 'success');

  const lanes: Record<string, unknown>[] = [];
  const lanesKey = preview.indexOf('"lanes"');
  if (lanesKey >= 0) {
    const arrStart = preview.indexOf('[', lanesKey);
    if (arrStart >= 0) {
      let i = arrStart + 1;
      let inString = false;
      let escaped = false;
      let depth = 0;
      let objStart = -1;
      while (i < preview.length) {
        const ch = preview[i];
        if (inString) {
          if (escaped) escaped = false;
          else if (ch === '\\') escaped = true;
          else if (ch === '"') inString = false;
        } else if (ch === '"') {
          inString = true;
        } else if (ch === '{') {
          if (depth === 0) objStart = i;
          depth += 1;
        } else if (ch === '}') {
          depth -= 1;
          if (depth === 0 && objStart >= 0) {
            const parsedObj = parseMaybeJson(preview.slice(objStart, i + 1));
            if (isRecord(parsedObj)) lanes.push(parsedObj);
            objStart = -1;
          }
        } else if (ch === ']' && depth === 0) {
          break;
        }
        i += 1;
      }
    }
  }

  const totalMatch = preview.match(/"totalUniqueMatches"\s*:\s*(\d+)/);
  const aggregated = totalMatch
    ? { totalUniqueMatches: Number(totalMatch[1]), truncated: true, matches: [] }
    : lanes.length > 0 && lanes.some((l) => typeof l.matchCount === 'number')
      ? {
          totalUniqueMatches: lanes.reduce(
            (sum, l) => sum + (typeof l.matchCount === 'number' ? l.matchCount : 0),
            0,
          ),
          truncated: true,
          matches: [],
        }
      : undefined;

  return {
    status,
    lanes,
    ...(aggregated ? { aggregated } : {}),
  };
}

/**
 * 从被流式截断（例如 `format_tool_result_for_stream` 追加 `… [truncated at ...]`）
 * 的已结算非空工具回执字符串中尽可能恢复结构化分路与终态。
 */
function extractTruncatedStreamResult(raw: string): Record<string, unknown> {
  const outerStatusMatch = raw.match(/"status"\s*:\s*"(success|partial|failed|cancelled|blocked|denied|completed)"/);
  const outerStatus = outerStatusMatch?.[1];
  const nestedPreview = extractPartialJsonStringField(raw, 'preview');
  if (nestedPreview && (nestedPreview.includes('"lanes"') || nestedPreview.includes('"status"'))) {
    const recovered = extractTruncatedBatchSearchPreview(nestedPreview, outerStatus);
    if (outerStatus === 'denied') return { ...recovered, status: 'blocked' };
    return recovered;
  }
  const outputIndex = raw.indexOf('"output"');
  if (outputIndex >= 0) {
    const braceStart = raw.indexOf('{', outputIndex);
    if (braceStart >= 0) {
      const recovered = extractTruncatedBatchSearchPreview(raw.slice(braceStart), outerStatus);
      if (outerStatus === 'denied') return { ...recovered, status: 'blocked' };
      return recovered;
    }
  }
  if (raw.trimStart().startsWith('{') && (raw.includes('"lanes"') || outerStatus)) {
    const recovered = extractTruncatedBatchSearchPreview(raw, outerStatus);
    if (outerStatus === 'denied') return { ...recovered, status: 'blocked' };
    return recovered;
  }
  // 任何已收到非空 result 回执的异常文本都属于已结算终态，绝不能退回「检索中…」。
  return { status: 'failed', reason: raw.trim().slice(0, 200) };
}

function normalizeAggregate(raw: unknown): BatchSearchAggregateView | undefined {
  if (!isRecord(raw)) return undefined;
  const matchesRaw = Array.isArray(raw.matches) ? raw.matches : [];
  const matches = matchesRaw.filter(isRecord).map((m) => ({
    path: typeof m.path === 'string' ? m.path : '',
    line: typeof m.line === 'number' ? m.line : 0,
    text: typeof m.text === 'string' ? m.text : '',
    hitCount: typeof m.hitCount === 'number' ? m.hitCount : 1,
    laneIds: Array.isArray(m.laneIds) ? m.laneIds.filter((x): x is string => typeof x === 'string') : [],
  }));
  return {
    totalUniqueMatches:
      typeof raw.totalUniqueMatches === 'number' ? raw.totalUniqueMatches : matches.length,
    truncated: raw.truncated === true,
    matches,
  };
}

/**
 * 折叠 batch_search 工具卡为分路视图。
 * @param args 工具入参（含 queries）。
 * @param result 工具结果：可为聚合对象，或后端序列化后的 JSON 字符串；undefined 表示仍在运行。
 */
export function buildBatchSearchView(
  args: Record<string, unknown> | undefined,
  result: unknown,
): BatchSearchView {
  // 1) 以 args.queries 建立 lane 基准顺序与初始 pending。
  const baseLanes = new Map<string, BatchSearchLaneView>();
  const order: string[] = [];
  const queries = args && Array.isArray(args.queries) ? args.queries : [];
  queries.forEach((q, i) => {
    if (!isRecord(q)) return;
    const query = typeof q.query === 'string' ? q.query : '';
    let laneId =
      typeof q.id === 'string' && q.id.trim() ? q.id.trim() : `lane-${i + 1}`;
    if (baseLanes.has(laneId)) laneId = `${laneId}-${i + 1}`;
    const label = typeof q.label === 'string' && q.label.trim() ? q.label.trim() : undefined;
    baseLanes.set(laneId, { laneId, label, query, phase: 'pending' });
    order.push(laneId);
  });

  const hasSettledResult =
    result !== undefined
    && result !== null
    && !(typeof result === 'string' && result.trim().length === 0);
  const parsed = parseMaybeJson(result);
  const resultRecord = isRecord(parsed) ? parsed : undefined;

  // 后端会把聚合 Provider 结果包裹成多种形态：
  // 1) Rust 实时流外层工具包络：{ toolCallId, capabilityId: 'local.search.aggregate', status, output, outputPreview: { kind: 'json' }, error? }
  // 2) Rust 大结果卸载引用：{ kind: 'local_tool_result_ref', preview: '{"status":"success","lanes":[...<truncated>' }
  // 3) 旧版能力结果包裹：{ kind: 'local_capability_result_ref', tool, status: 'completed', outputPreview: { status, lanes, aggregated } }
  // 4) 流式截断 JSON 字符串：format_tool_result_for_stream 截断后追加 `… [truncated at ...]`
  // 5) 历史裸结构：{ status, lanes, aggregated }
  const innerRecord = ((): Record<string, unknown> | undefined => {
    if (!resultRecord) {
      if (typeof result === 'string' && result.trim().length > 0) {
        return extractTruncatedStreamResult(result);
      }
      return undefined;
    }
    const outerStatus = typeof resultRecord.status === 'string' ? resultRecord.status : undefined;
    const outerError = extractErrorText(resultRecord);
    const mergeOuterError = (payload: Record<string, unknown>): Record<string, unknown> => {
      if (outerStatus === 'denied') {
        return {
          ...payload,
          status: 'blocked',
          ...(outerError && !payload.errorMessage ? { errorMessage: outerError } : {}),
          ...(outerError && !payload.reason ? { reason: outerError } : {}),
        };
      }
      const allFailed = outerStatus === 'failed'
        && (payload.completedCount === 0 || payload.status === 'failed' || !payload.status);
      if (allFailed || (outerStatus === 'failed' && outerError)) {
        return {
          ...payload,
          ...(allFailed ? { status: 'failed' } : {}),
          ...(outerError && !payload.errorMessage ? { errorMessage: outerError } : {}),
          ...(outerError && !payload.reason ? { reason: outerError } : {}),
        };
      }
      return payload;
    };

    if (isRecord(resultRecord.output)) {
      const output = resultRecord.output;
      if (output.kind === 'local_tool_result_ref' && typeof output.preview === 'string') {
        return mergeOuterError(extractTruncatedBatchSearchPreview(output.preview, outerStatus));
      }
      if (Array.isArray(output.lanes) || typeof output.status === 'string') {
        return mergeOuterError(output);
      }
    }
    // 仅当 outputPreview 本身承载了真实 lanes 或 status 时才解包，
    // 绝不命中 Rust 外层包络的元数据壳 `{ kind: 'json' }`。
    if (
      isRecord(resultRecord.outputPreview)
      && (Array.isArray(resultRecord.outputPreview.lanes) || typeof resultRecord.outputPreview.status === 'string')
    ) {
      return resultRecord.outputPreview;
    }
    if (resultRecord.kind === 'local_tool_result_ref' && typeof resultRecord.preview === 'string') {
      return mergeOuterError(
        extractTruncatedBatchSearchPreview(resultRecord.preview, resultRecord.envelopeStatus ?? outerStatus),
      );
    }
    if (outerStatus === 'denied' || outerStatus === 'blocked' || outerStatus === 'failed' || outerError) {
      return {
        ...resultRecord,
        status: outerStatus === 'denied' || outerStatus === 'blocked' ? 'blocked' : 'failed',
        ...(outerError ? { errorMessage: outerError, reason: outerError } : {}),
      };
    }
    return resultRecord;
  })();

  // blocked / 无结果（运行中）处理。
  const status = ((): BatchSearchView['status'] => {
    const s = innerRecord?.status;
    if (s === 'blocked' || s === 'denied') return 'blocked';
    // 后端能力包裹层用 'completed' 表达成功终态，归一为视图的 'success'。
    if (s === 'completed') return 'success';
    if (s === 'success' || s === 'partial' || s === 'failed' || s === 'cancelled') return s;
    if (hasSettledResult) return 'failed';
    return 'running';
  })();

  // 2) result.lanes 按 laneId 覆盖最新阶段（取最新）。
  const resultLanes = innerRecord && Array.isArray(innerRecord.lanes) ? innerRecord.lanes : [];
  for (const rl of resultLanes) {
    if (!isRecord(rl)) continue;
    const laneId = typeof rl.id === 'string' ? rl.id : typeof rl.laneId === 'string' ? rl.laneId : undefined;
    if (!laneId) continue;
    const phase = coercePhase(rl.status) ?? coercePhase(rl.lanePhase) ?? 'completed';
    const resultCount =
      typeof rl.matchCount === 'number'
        ? rl.matchCount
        : typeof rl.laneResultCount === 'number'
          ? rl.laneResultCount
          : undefined;
    const errorMessage =
      typeof rl.errorMessage === 'string' && rl.errorMessage ? rl.errorMessage : undefined;
    const existing = baseLanes.get(laneId);
    const label =
      existing?.label ??
      (typeof rl.label === 'string' && rl.label ? rl.label : undefined);
    const query =
      existing?.query ?? (typeof rl.query === 'string' ? rl.query : '');
    baseLanes.set(laneId, { laneId, label, query, phase, resultCount, errorMessage });
    if (!order.includes(laneId)) order.push(laneId);
  }

  // 运行中（status=running 且尚无结果 lane）：基准 lane 显示为 running。
  if (status === 'running' && resultLanes.length === 0) {
    for (const id of order) {
      const lane = baseLanes.get(id);
      if (lane) baseLanes.set(id, { ...lane, phase: 'running' });
    }
  } else if (status !== 'running') {
    // 终态（含大结果截断预览或整轮失败/拦截）时，未出现在截断片段里的剩余 lane 不应卡在 pending。
    const fallbackPhase: BatchLanePhase =
      status === 'failed' || status === 'blocked'
        ? 'failed'
        : status === 'cancelled'
          ? 'cancelled'
          : 'completed';
    const fallbackError =
      (status === 'failed' || status === 'blocked')
        && typeof innerRecord?.errorMessage === 'string'
        && innerRecord.errorMessage
        ? innerRecord.errorMessage
        : (status === 'failed' || status === 'blocked')
            && typeof innerRecord?.reason === 'string'
            && innerRecord.reason
          ? innerRecord.reason
          : undefined;
    for (const id of order) {
      const lane = baseLanes.get(id);
      if (lane && lane.phase === 'pending') {
        baseLanes.set(id, {
          ...lane,
          phase: fallbackPhase,
          ...(fallbackError && !lane.errorMessage ? { errorMessage: fallbackError } : {}),
        });
      }
    }
  }

  const lanes = order.map((id) => baseLanes.get(id)).filter((l): l is BatchSearchLaneView => Boolean(l));
  const aggregate = normalizeAggregate(innerRecord?.aggregated);

  return { lanes, aggregate, status };
}

/** 子路阶段对应的本地化短标签。 */
export function lanePhaseLabel(phase: BatchLanePhase, isZh: boolean): string {
  if (isZh) {
    return (
      {
        pending: '待检索',
        running: '检索中',
        completed: '已检索',
        failed: '失败',
        timeout: '超时',
        cancelled: '已取消',
      } as Record<BatchLanePhase, string>
    )[phase];
  }
  return (
    {
      pending: 'queued',
      running: 'searching',
      completed: 'done',
      failed: 'failed',
      timeout: 'timeout',
      cancelled: 'cancelled',
    } as Record<BatchLanePhase, string>
  )[phase];
}
