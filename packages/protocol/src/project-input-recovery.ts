import type { RuntimeBinding, RuntimeKind } from './project.ts';
import type { ResourceFeedback } from './resource-feedback.ts';
import type { ProjectInputAttachment, ProjectAgentSubmitInputResult, WorkSessionStatus } from './delegation.ts';

export type LocalInputSurface = 'desktop' | 'quick_chat' | 'tui';
export interface InputDraftQuote { readonly messageId: string; readonly text: string }
export interface InputDraftTaskRef {
  readonly sessionId: string;
  readonly title: string;
  readonly status: WorkSessionStatus | string;
  readonly anchorMessageId?: string;
}
export interface InputDraftValue {
  readonly runtimeOverride?: RuntimeBinding | null;
  readonly text: string;
  readonly quote: InputDraftQuote | null;
  readonly attachments: readonly ProjectInputAttachment[];
  readonly taskRefs?: readonly InputDraftTaskRef[];
  readonly resourceFeedback?: readonly ResourceFeedback[];
}
/** User intent only. Presence here never means the input was received or executed. */
export interface UnconfirmedProjectInput {
  readonly runtimeOverride?: RuntimeBinding;
  readonly inputId: string;
  readonly text: string;
  readonly quoteRefs: readonly string[];
  readonly taskRefs?: readonly InputDraftTaskRef[];
  readonly answerTo?: string;
  readonly attachments: readonly ProjectInputAttachment[];
  readonly resourceFeedback?: readonly ResourceFeedback[];
  readonly createdAt: string;
}
const RUNTIME_KINDS: ReadonlySet<string> = new Set<RuntimeKind>(['peer', 'codex', 'claude_code', 'acp']);
const RUNTIME_BINDING_FIELDS = ['model', 'effort', 'profileOverride', 'acpProductId'] as const;
const RUNTIME_TOKEN_EXTRA = '.:_-/';
const RUNTIME_MODEL_EXTRA = '[]=,/:._-@+';

function asciiAlnum(code: number) {
  return (code >= 48 && code <= 57) || (code >= 65 && code <= 90) || (code >= 97 && code <= 122);
}

/** Mirrors Rust `runtime_token`: ASCII, bounded length, no empty or relative path segments. */
function runtimeToken(value: string, extra: string) {
  if (value.length === 0 || value.length > 256 || !asciiAlnum(value.charCodeAt(0))) return false;
  for (let index = 0; index < value.length; index += 1) {
    const code = value.charCodeAt(index);
    if (code > 127 || (!asciiAlnum(code) && !extra.includes(value[index]!))) return false;
  }
  return !value.split('/').some(part => part.length === 0 || part === '.' || part === '..');
}

/** Mirrors Rust RuntimeBinding validation for the compatibility draft and input stores. */
export function normalizeProjectInputRuntimeOverride(value: unknown): RuntimeBinding | undefined {
  if (value == null) return undefined;
  const invalid = Object.assign(new TypeError('INVALID_INPUT'), { code: 'INVALID_INPUT' });
  if (typeof value !== 'object' || Array.isArray(value)) throw invalid;
  const record = value as Record<string, unknown>;
  const kind = record.kind;
  if (typeof kind !== 'string' || !RUNTIME_KINDS.has(kind)) throw invalid;
  const { instanceId } = record;
  if (instanceId != null && (typeof instanceId !== 'string' || !/^[a-z](?:[a-z0-9-]{0,62}[a-z0-9])?$/.test(instanceId)
    || instanceId.includes('--'))) throw invalid;
  const fields: Partial<Record<typeof RUNTIME_BINDING_FIELDS[number], string>> = {};
  for (const key of Object.keys(record)) {
    if (key !== 'kind' && key !== 'instanceId' && key !== 'fastMode' && !RUNTIME_BINDING_FIELDS.some(field => field === key)) throw invalid;
  }
  for (const field of RUNTIME_BINDING_FIELDS) {
    const id = record[field];
    if (id == null) continue;
    if (typeof id !== 'string') throw invalid;
    const accepted = field === 'model' ? runtimeToken(id, RUNTIME_MODEL_EXTRA) : runtimeToken(id, RUNTIME_TOKEN_EXTRA);
    if (!accepted || (field === 'profileOverride' && /[/:]/.test(id))) throw invalid;
    fields[field] = id;
  }
  if ((kind === 'acp') !== (fields.acpProductId !== undefined)) throw invalid;
  if (record.fastMode != null && typeof record.fastMode !== 'boolean') throw invalid;
  return { kind: kind as RuntimeKind, ...(typeof record.fastMode === 'boolean' ? { fastMode: record.fastMode } : {}), ...(typeof instanceId === 'string' ? { instanceId } : {}), ...fields };
}

export interface ProjectInputDraftSnapshot {
  readonly revision: number;
  readonly draft: InputDraftValue;
  readonly pending: readonly UnconfirmedProjectInput[];
}
export interface ProjectInputDraftReadRequest { readonly workspaceId: string; readonly surface: LocalInputSurface }
export type ProjectInputDraftReadResult = { readonly ok: true; readonly snapshot: ProjectInputDraftSnapshot }
  | { readonly ok: false; readonly code: string };
export interface ProjectInputDraftWriteRequest extends ProjectInputDraftReadRequest {
  readonly revision: number;
  readonly draft: Omit<InputDraftValue, 'attachments'> & { readonly attachmentIds: readonly string[] };
  readonly pending: readonly (Omit<UnconfirmedProjectInput, 'attachments'> & { readonly attachmentIds: readonly string[] })[];
  /** Already-stored attachments are referred to by ID; large bytes are sent only once. */
  readonly uploads: readonly ProjectInputAttachment[];
}
export type ProjectInputDraftWriteResult = { readonly ok: true; readonly revision: number }
  | { readonly ok: false; readonly code: string };
export interface ProjectInputRecoveryPort {
  read(request: ProjectInputDraftReadRequest): Promise<ProjectInputDraftReadResult>;
  write(request: ProjectInputDraftWriteRequest): Promise<ProjectInputDraftWriteResult>;
  submit(request: UnconfirmedProjectInput & ProjectInputDraftReadRequest): Promise<ProjectAgentSubmitInputResult>;
}
export type ProjectInputMutationResult =
  | { readonly ok: true }
  | { readonly ok: false; readonly code: string };
export const DEFINITE_PROJECT_INPUT_REJECTION_CODES: ReadonlySet<string> = new Set([
  'QUESTION_CLOSED',
  'EMPTY_INPUT',
  'INPUT_TOO_LARGE',
  'INVALID_INPUT',
  'INVALID_INPUT_ID',
  'ATTACHMENT_LIMIT',
  'INVALID_ATTACHMENT',
  'RUNTIME_BINDING_REJECTED',
  'RUNTIME_ADMISSION_BLOCKED',
  'CONVERSATION_RUNTIME_LOCKED',
  'CONVERSATION_RUNTIME_UNAVAILABLE',
  'CONVERSATION_RUNTIME_REJECTED',
  'CONVERSATION_RUNTIME_IMAGE_UNSUPPORTED',
  'CONVERSATION_ATTACHMENT_MIME_UNSUPPORTED',
  'CONVERSATION_ATTACHMENT_TOO_LARGE',
  'CONVERSATION_ATTACHMENT_MISSING',
  'CONVERSATION_ATTACHMENT_UNSUPPORTED',
  'RUNTIME_ATTACHMENT_UNSUPPORTED',
  'CONVERSATION_LEGACY_READONLY',
  'CONVERSATION_HANDED_OFF_READONLY',
  'INPUT_THREAD_CONFLICT',
  'input_runtime_conflict',
  'runtime_scope_mismatch',
  'invalid_runtime_binding',
  'INVALID_RESOURCE_FEEDBACK',
  'RESOURCE_FEEDBACK_RECIPIENT_CHANGED',
  'RESOURCE_FEEDBACK_ATTACHMENT_LIMIT',
  'RESOURCE_FEEDBACK_SOURCE_CHANGED',
  'INTERACTIVE_FEEDBACK_UNAVAILABLE',
  'MATTER_RUN_UNAVAILABLE',
  'MATTER_UNAVAILABLE',
  'MATTER_NOT_AVAILABLE',
  'MATTER_ERASURE_PENDING',
  'MATTER_SCHEMA_UNSUPPORTED',
  'MATTER_CLOSING_BLOCKED',
  'MATTER_THREAD_CONFLICT',
  'BROWSER_SELECTION_REQUIRED',
  'BROWSER_ATTACH_SCOPE_CHANGED',
  'BROWSER_ATTACH_SELECTION_EXPIRED',
  'NOT_FOUND',
  'WORKSPACE_NOT_FOUND',
]);
export function emptyInputDraft(): InputDraftValue { return { text: '', quote: null, attachments: [] }; }
/** A handoff failure may follow a durable receipt. Generic ok alone proves nothing. */
export function projectInputWasReceived(result: ProjectAgentSubmitInputResult | null | undefined, workspaceId: string, inputId: string): boolean {
  return result?.input?.workspaceId === workspaceId && result.input.inputId === inputId;
}
export function isDefiniteProjectInputRejectionCode(code: string | null | undefined): boolean {
  return typeof code === 'string' && DEFINITE_PROJECT_INPUT_REJECTION_CODES.has(code);
}
/** True only when the host rejected the input before enqueuing it (no durable receipt). */
export function isDefiniteProjectInputRejection(
  result: ProjectAgentSubmitInputResult | null | undefined,
  workspaceId: string,
  inputId: string,
): boolean {
  if (!result || result.ok || projectInputWasReceived(result, workspaceId, inputId)) return false;
  return isDefiniteProjectInputRejectionCode(result.code);
}
