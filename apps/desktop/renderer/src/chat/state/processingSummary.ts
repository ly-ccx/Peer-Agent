import { formatDuration } from './format.ts';
import type { SegmentGroup, ToolCallLegacy } from './types.ts';

/** 合并已完成工具区间，返回去重后的工具墙钟耗时；并行区间只计算一次。 */
export function calculateToolWallClockMs(tools: readonly ToolCallLegacy[]): number {
  const intervals = tools
    .filter((tool) => Number.isFinite(tool.startedAtMs) && Number.isFinite(tool.endedAtMs) && tool.endedAtMs! >= tool.startedAtMs!)
    .map((tool) => [tool.startedAtMs!, tool.endedAtMs!] as const)
    .sort((a, b) => a[0] - b[0]);
  if (intervals.length === 0) return 0;

  let total = 0;
  let [start, end] = intervals[0];
  for (const [nextStart, nextEnd] of intervals.slice(1)) {
    if (nextStart <= end) {
      end = Math.max(end, nextEnd);
    } else {
      total += end - start;
      start = nextStart;
      end = nextEnd;
    }
  }
  return total + end - start;
}

/** 构建过程折叠条文案；durationMs 表示从本轮发送到结束的整轮墙钟时间。 */
export function buildProcessingSummary(
  groups: SegmentGroup[],
  durationMs: number | undefined,
  isActive: boolean,
  isZh: boolean,
): string {
  if (isActive) return isZh ? '正在思考' : 'Thinking';

  const tools = groups.flatMap((group) => group.type === 'tool-call-group' ? group.calls : []);
  const callCount = tools.length;
  // Legacy results are text and can be empty. A missing result carries no
  // completion fact, even if the enclosing assistant message has ended.
  const resultCount = tools.filter((tool) => typeof tool.result === 'string').length;
  const callLabel = isZh
    ? `${callCount} 次工具调用`
    : `${callCount} tool call${callCount === 1 ? '' : 's'}`;
  const incompleteLabel = resultCount < callCount
    ? isZh
      ? `${callLabel}（${resultCount} 次已有结果）`
      : `${callLabel} (${resultCount} with results)`
    : undefined;

  if (typeof durationMs === 'number' && Number.isFinite(durationMs) && durationMs > 0) {
    const toolWallClockMs = calculateToolWallClockMs(tools);
    const totalLabel = isZh ? `总耗时 ${formatDuration(durationMs)}` : `Total time ${formatDuration(durationMs)}`;
    const toolTimeLabel = toolWallClockMs > 0
      ? `${isZh ? '工具' : 'Tools'} ${formatDuration(toolWallClockMs)}`
      : undefined;
    return [totalLabel, toolTimeLabel, incompleteLabel].filter(Boolean).join(' · ');
  }

  if (callCount > 0) return incompleteLabel ?? callLabel;

  return isZh ? '处理完成' : 'Completed';
}
