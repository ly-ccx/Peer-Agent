/** Local read only. Offer this exact format in core.initialize.deliveryReceipt.
 * It is usable only if echoed in the active connection's capabilities.domains. */
export const desktopAdmission = 'deliveryReceipt.desktopAdmission' as const;
export const readDeliveryReceipt = 'worker.delivery.receipt' as const;
export interface ReceiptQuery {
  readonly workspaceId: string;
  readonly registrationId: string;
  readonly targetKind: 'main_chat' | 'standalone_worker' | 'matter_run';
  readonly targetId: string;
  readonly method: 'project.bot.submitInput' | 'worker.delivery.send' | 'worker.queue.action';
  readonly operationId: string;
}
export type QueueObservation =
  | { readonly coverage: 'unknown' }
  | { readonly coverage: 'complete'; readonly stateRevision: string; readonly queued: number };
export interface AdmissionReceipt {
  readonly original: ReceiptQuery;
  readonly evidence:
    | { readonly stage: 'unconfirmed' }
    | { readonly stage: 'recorded'; readonly attemptId: string; readonly current: QueueObservation };
}

function record(v: unknown): v is Record<string, unknown> {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}
function token(v: unknown): v is string {
  return typeof v === 'string' && v.length > 0 && v.trim() === v && !/\p{Cc}/u.test(v);
}
export function isReceiptQuery(v: unknown): v is ReceiptQuery {
  if (!record(v) || Object.keys(v).length !== 6 ||
      ![v.workspaceId, v.registrationId, v.targetId, v.operationId].every(token)) return false;
  if (v.method === 'project.bot.submitInput') return v.targetKind === 'main_chat';
  return (v.method === 'worker.delivery.send' || v.method === 'worker.queue.action') &&
    (v.targetKind === 'main_chat' || v.targetKind === 'standalone_worker' || v.targetKind === 'matter_run');
}
function observation(v: unknown): v is QueueObservation {
  if (!record(v)) return false;
  if (v.coverage === 'unknown') return Object.keys(v).length === 1;
  return v.coverage === 'complete' && Object.keys(v).length === 3 &&
    typeof v.stateRevision === 'string' && /^[1-9][0-9]{0,18}$/.test(v.stateRevision) &&
    BigInt(v.stateRevision) <= 9223372036854775807n &&
    typeof v.queued === 'number' && Number.isInteger(v.queued) && v.queued >= 0 && v.queued <= 4294967295;
}

/** Takes the original result bytes as text. Do not stringify an already parsed RPC object. */
export function decodeAdmissionReceipt(raw: string, query: ReceiptQuery): AdmissionReceipt | undefined {
  if (!isReceiptQuery(query) || new TextEncoder().encode(raw).length > 4 * 1024 * 1024) return undefined;
  try {
    const value: unknown = JSON.parse(raw);
    // This closed format contains only objects, strings and an unsigned count.
    // JSON.parse checks syntax. Preserve repeated decoded names before adoption.
    const stack: Set<string>[] = [];
    for (const [part] of raw.matchAll(/"(?:[^"\\]|\\.)*"\s*:?|[{}]|[^\s{}":,]+/gu)) {
      if (part === '{') stack.push(new Set());
      else if (part === '}') stack.pop();
      else if (part.endsWith(':') && part.startsWith('"')) {
        const key: string = JSON.parse(part.slice(0, -1));
        const names = stack.at(-1);
        if (!names || names.has(key)) return undefined;
        names.add(key);
      } else if (!part.startsWith('"') && !/^(0|[1-9][0-9]*)$/.test(part)) return undefined;
    }
    if (!record(value) || Object.keys(value).length !== 2 || !isReceiptQuery(value.original)) return undefined;
    const original = value.original;
    if ((Object.keys(original) as (keyof ReceiptQuery)[]).some(k => original[k] !== query[k])) return undefined;
    const e = value.evidence;
    if (!record(e)) return undefined;
    if (e.stage === 'unconfirmed' && Object.keys(e).length === 1) return { original, evidence: { stage: e.stage } };
    if (query.method === 'project.bot.submitInput' && e.stage === 'recorded' && Object.keys(e).length === 3 &&
        token(e.attemptId) && observation(e.current)) {
      return { original, evidence: { stage: e.stage, attemptId: e.attemptId, current: e.current } };
    }
    return undefined;
  } catch {
    return undefined;
  }
}

/** The existing matter-specific form of project.bot.submitInput. Never coerce
 * this to an ordinary main-thread input or drop the expected version. */
export interface BoundSubmitRequest {
  readonly workspaceId: string;
  readonly inputId: string;
  readonly matterId: string;
  readonly expectedVersion: number;
  readonly text: string;
  readonly surface: 'desktop';
}
export function isBoundSubmitRequest(v: unknown): v is BoundSubmitRequest {
  return record(v) && Object.keys(v).length === 6 && token(v.workspaceId) &&
    token(v.inputId) && token(v.matterId) && v.surface === 'desktop' &&
    typeof v.text === 'string' && v.text.trim().length > 0 &&
    typeof v.expectedVersion === 'number' && Number.isSafeInteger(v.expectedVersion) && v.expectedVersion > 0;
}

/** Offer independently as core.initialize.desktopInput. Both domains must
 * be echoed by the same authenticated connection before submitting. */
export const scopedInput = 'deliveryReceipt.scopedInput' as const;
export type ScopedInputRequest<T extends {
  workspaceId: string;
  inputId: string;
  surface: 'desktop';
  text: string;
}> = T & {
  readonly registrationId: string;
  readonly conversationId: string;
};
