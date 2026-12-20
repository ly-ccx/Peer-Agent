import type { I18nRuntime } from '@peer-agent/i18n';
import type { ChatMsg, ChatTranscriptContext, SubtaskTranscriptContext } from './types';

export type SubtaskMessageIdentity =
  | 'parent_brief'
  | 'parent_steer'
  | 'user_followup'
  | 'subagent';

export interface ParsedBriefCriterion {
  readonly kind?: string;
  readonly text: string;
}

export interface ParsedDelegatedBrief {
  readonly isTemplate: boolean;
  readonly title: string | null;
  readonly objective: string;
  readonly isGenericObjective: boolean;
  readonly criteria: readonly ParsedBriefCriterion[];
  readonly turnBudget: number | null;
  readonly previewText: string;
  readonly isLong: boolean;
}

const DELEGATED_TASK_PREFIX_RE = /^Delegated Task:\s*/;
const DELEGATED_TASK_HEADER_RE = /^Delegated Task:[ \t]*([^\n]*)(?:\n|$)/;
const OBJECTIVE_HEADING_RE = /^Objective:[ \t]*(?:\n|$)/i;
const SUCCESS_CRITERIA_RE = /(?:^|\n)Success Criteria:[ \t]*\n([\s\S]*)$/i;
const TURN_BUDGET_RE = /(?:^|\n)Turn budget:[ \t]*(\d+)[ \t]*turns?\.?[ \t]*$/i;
const CRITERION_LINE_RE = /^-[ \t]*(?:\[([^\]]+)\][ \t]*)?(.+)$/;
const GENERIC_OBJECTIVE_RE = /^(?:carry out|execute|complete)\s+the\s+(?:matter|task)\s+goal\.?$/i;
const AUTHORITATIVE_SPEC_TAIL_RE = /\n\nAuthoritative specification:\s*\S+[\s\S]*$/;

const TEMPLATE_LONG_CHAR_LIMIT = 240;
const TEMPLATE_LONG_LINE_LIMIT = 4;
const PLAIN_LONG_CHAR_LIMIT = 260;
const PLAIN_LONG_LINE_LIMIT = 5;
const VISIBLE_CRITERIA_PREVIEW_LIMIT = 2;

export function readMessageSenderMeta(
  raw: Record<string, unknown>,
): Pick<ChatMsg, 'senderRole' | 'senderKind'> {
  const senderRole = raw.senderRole === 'parent_bot' || raw.senderRole === 'user'
    ? raw.senderRole
    : undefined;
  const senderKind = raw.senderKind === 'task_brief'
    || raw.senderKind === 'parent_steer'
    || raw.senderKind === 'user_followup'
    ? raw.senderKind
    : undefined;
  return {
    ...(senderRole ? { senderRole } : {}),
    ...(senderKind ? { senderKind } : {}),
  };
}

export function areTranscriptContextsEqual(
  previous: ChatTranscriptContext | undefined,
  next: ChatTranscriptContext | undefined,
): boolean {
  if (previous === next) return true;
  if (!previous || !next) return false;
  return previous.kind === next.kind
    && previous.leadBotName === next.leadBotName
    && previous.workerLabel === next.workerLabel
    && previous.taskTitle === next.taskTitle;
}

/**
 * Classify a message within a delegated sub-task transcript into one of four
 * visible participant roles, preserving backward compatibility with historical
 * sessions persisted before `senderRole` / `senderKind` existed.
 */
export function classifySubtaskMessage(
  msg: Pick<ChatMsg, 'id' | 'role' | 'content' | 'senderRole' | 'senderKind'>,
): SubtaskMessageIdentity | null {
  if (msg.role === 'assistant') return 'subagent';
  if (msg.role !== 'user') return null;

  if (msg.senderKind === 'task_brief') return 'parent_brief';
  if (
    msg.senderRole !== 'user'
    && (msg.id.startsWith('brief-') || DELEGATED_TASK_PREFIX_RE.test(msg.content))
  ) {
    return 'parent_brief';
  }
  if (
    msg.senderRole === 'parent_bot'
    || msg.senderKind === 'parent_steer'
    || (msg.senderRole === undefined && msg.id.startsWith('agent-answer-'))
  ) {
    return 'parent_steer';
  }
  return 'user_followup';
}

/**
 * Return true when an assistant message contains only tool-call / thinking
 * process steps and no visible prose reply yet, so sub-task views can render
 * it as a lighter compact step block distinct from formal answer cards.
 */
export function isSubagentProcessOnlyMessage(
  msg: Pick<ChatMsg, 'role' | 'content' | 'segments'>,
): boolean {
  if (msg.role !== 'assistant') return false;
  if (msg.content.trim().length > 0) return false;
  const segments = msg.segments;
  if (!segments || segments.length === 0) return false;
  let hasProcess = false;
  for (const segment of segments) {
    if (segment.type === 'text' && segment.content && segment.content.trim().length > 0) {
      return false;
    }
    if (segment.type === 'tool-call' || segment.type === 'thinking') {
      hasProcess = true;
    }
  }
  return hasProcess;
}

function truncateBriefPreview(text: string, maxChars: number, maxLines: number): string {
  const lines = text.split('\n');
  const slicedLines = lines.slice(0, maxLines).join('\n').trimEnd();
  if (slicedLines.length <= maxChars && lines.length <= maxLines) {
    return slicedLines;
  }
  const clipped = slicedLines.length > maxChars
    ? slicedLines.slice(0, maxChars).trimEnd()
    : slicedLines;
  return `${clipped}…`;
}

export function parseDelegatedTaskBrief(
  content: string,
  fallbackTitle?: string,
): ParsedDelegatedBrief {
  const normalized = content.replace(/\r\n/g, '\n').trim();
  const fallback = fallbackTitle?.trim() || null;
  const headerMatch = normalized.match(DELEGATED_TASK_HEADER_RE);

  if (!headerMatch) {
    if (!normalized || GENERIC_OBJECTIVE_RE.test(normalized)) {
      return {
        isTemplate: false,
        title: fallback,
        objective: '',
        isGenericObjective: true,
        criteria: [],
        turnBudget: null,
        previewText: '',
        isLong: false,
      };
    }
    const lineCount = normalized.split('\n').length;
    const isLong = normalized.length > PLAIN_LONG_CHAR_LIMIT || lineCount > PLAIN_LONG_LINE_LIMIT;
    return {
      isTemplate: false,
      title: null,
      objective: normalized,
      isGenericObjective: false,
      criteria: [],
      turnBudget: null,
      previewText: isLong
        ? truncateBriefPreview(normalized, PLAIN_LONG_CHAR_LIMIT - 20, PLAIN_LONG_LINE_LIMIT - 1)
        : normalized,
      isLong,
    };
  }

  const parsedTitle = headerMatch[1]?.trim() || fallback;
  let body = normalized.slice(headerMatch[0].length).trim();

  let turnBudget: number | null = null;
  const budgetMatch = body.match(TURN_BUDGET_RE);
  if (budgetMatch) {
    const parsedBudget = Number.parseInt(budgetMatch[1] ?? '', 10);
    if (Number.isFinite(parsedBudget) && parsedBudget > 0) {
      turnBudget = parsedBudget;
    }
    body = body.slice(0, budgetMatch.index ?? body.length).trim();
  }

  const criteria: ParsedBriefCriterion[] = [];
  const criteriaMatch = body.match(SUCCESS_CRITERIA_RE);
  if (criteriaMatch) {
    const rawCriteria = criteriaMatch[1] ?? '';
    for (const rawLine of rawCriteria.split('\n')) {
      const trimmed = rawLine.trim();
      if (!trimmed) continue;
      const itemMatch = trimmed.match(CRITERION_LINE_RE);
      if (itemMatch) {
        const kind = itemMatch[1]?.trim();
        const text = itemMatch[2]?.trim() ?? '';
        if (text) {
          criteria.push(kind ? { kind, text } : { text });
        }
      } else {
        criteria.push({ text: trimmed });
      }
    }
    body = body.slice(0, criteriaMatch.index ?? body.length).trim();
  }

  const objective = body
    .replace(OBJECTIVE_HEADING_RE, '')
    .replace(AUTHORITATIVE_SPEC_TAIL_RE, '')
    .trim();
  const isGenericObjective = !objective || GENERIC_OBJECTIVE_RE.test(objective);
  const cleanObjective = isGenericObjective ? '' : objective;
  const lineCount = cleanObjective ? cleanObjective.split('\n').length : 0;
  const isLong = cleanObjective.length > TEMPLATE_LONG_CHAR_LIMIT
    || lineCount > TEMPLATE_LONG_LINE_LIMIT
    || criteria.length > VISIBLE_CRITERIA_PREVIEW_LIMIT;
  const previewText = cleanObjective
    ? (isLong
        ? truncateBriefPreview(cleanObjective, TEMPLATE_LONG_CHAR_LIMIT - 20, TEMPLATE_LONG_LINE_LIMIT - 1)
        : cleanObjective)
    : '';

  return {
    isTemplate: true,
    title: parsedTitle,
    objective: cleanObjective,
    isGenericObjective,
    criteria,
    turnBudget,
    previewText,
    isLong,
  };
}

export function resolveSubtaskRoleLabel(
  identity: SubtaskMessageIdentity,
  context: SubtaskTranscriptContext,
  isZh: boolean,
  i18n?: I18nRuntime,
): string {
  switch (identity) {
    case 'parent_brief':
      return i18n
        ? i18n.t('projectAgent.task.roleDispatchedTask', { name: context.leadBotName })
        : (isZh ? `${context.leadBotName} · 派发任务` : `${context.leadBotName} · Dispatched task`);
    case 'parent_steer':
      return i18n
        ? i18n.t('projectAgent.task.roleGuidance', { name: context.leadBotName })
        : (isZh ? `${context.leadBotName} · 补充指引` : `${context.leadBotName} · Guidance`);
    case 'user_followup':
      return i18n
        ? i18n.t('projectAgent.task.roleUser')
        : (isZh ? '你' : 'You');
    case 'subagent':
      return context.workerLabel;
  }
}
