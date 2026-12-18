import type { ContextAccountingSnapshot } from './context-accounting.ts';
import type {
  RuntimeExecuteRequest,
  RuntimeExecutionContext,
  RuntimeToolCall,
  RuntimeToolResult,
} from './index.ts';

export type RuntimeSdkDecision = 'allow' | 'ask' | 'deny';

export const RUNTIME_EVENT_PROTOCOL_VERSION = 1 as const;

export type RuntimeEventProtocolVersion = typeof RUNTIME_EVENT_PROTOCOL_VERSION;

export type RuntimeSdkEventType =
  | 'session.started'
  | 'message.delta'
  | 'reasoning.delta'
  | 'stream.discard'
  | 'message.completed'
  | 'runtime.error'
  | 'tool.started'
  | 'hook.completed'
  | 'permission.requested'
  | 'permission.resolved'
  | 'tool.completed'
  | 'compaction.progress'
  | 'context.accounting';

export type RuntimeSdkToolCall = RuntimeToolCall;
export type RuntimeSdkExecuteRequest = RuntimeExecuteRequest;
export type RuntimeSdkExecutionContext = RuntimeExecutionContext;
export type RuntimeSdkToolResult = RuntimeToolResult;

export interface RuntimeSdkHookRecord {
  readonly hookId?: string;
  readonly decision?: RuntimeSdkDecision;
  readonly reason?: string;
  readonly [key: string]: unknown;
}

export interface RuntimeSdkEventBase {
  readonly protocolVersion: RuntimeEventProtocolVersion;
  readonly eventId: string;
  readonly sequence: number;
  readonly occurredAt: string;
  readonly sessionId?: string;
  readonly streamId?: string;
  readonly projectionId?: string;
  readonly conversationId?: string;
  readonly toolCallId?: string;
  readonly capabilityId?: string;
}

export interface RuntimeSdkSessionStartedEvent extends RuntimeSdkEventBase {
  readonly type: 'session.started';
  readonly sessionId: string;
  readonly streamId?: string;
  readonly mode?: string;
  readonly providerId?: string;
  readonly model?: string;
}

export interface RuntimeSdkMessageDeltaEvent extends RuntimeSdkEventBase {
  readonly type: 'message.delta';
  readonly streamId: string;
  readonly content: string;
}

export interface RuntimeSdkReasoningDeltaEvent extends RuntimeSdkEventBase {
  readonly type: 'reasoning.delta';
  readonly streamId: string;
  readonly content: string;
}

export interface RuntimeSdkStreamDiscardEvent extends RuntimeSdkEventBase {
  readonly type: 'stream.discard';
  readonly streamId: string;
  readonly textChars: number;
  readonly reasoningChars: number;
}

/**
 * Mid-turn / automatic compaction progress for host UI surfaces.
 * percent is 0-100; hosts should treat values below 100 as live progress.
 */
export interface RuntimeSdkCompactionProgressEvent extends RuntimeSdkEventBase {
  readonly type: 'compaction.progress';
  readonly streamId: string;
  readonly percent: number;
  readonly reason?: 'preflight' | 'overflow' | 'manual' | string;
  readonly phase?: 'started' | 'progress' | 'done';
  readonly label?: string;
}

/** Shared Desktop/TUI context-capacity state. Presentation consumes this verbatim. */
export interface RuntimeSdkContextAccountingEvent extends RuntimeSdkEventBase {
  readonly type: 'context.accounting';
  readonly snapshot: ContextAccountingSnapshot;
}

export interface RuntimeSdkMessageCompletedEvent extends RuntimeSdkEventBase {
  readonly type: 'message.completed';
  readonly streamId: string;
  readonly content?: string;
  readonly usage?: unknown;
  readonly lifetimeUsage?: unknown;
  readonly finishReason?: string;
}

export interface RuntimeSdkRuntimeErrorEvent extends RuntimeSdkEventBase {
  readonly type: 'runtime.error';
  readonly code: string;
  readonly message?: string;
  readonly recoverable?: boolean;
  readonly details?: unknown;
}

export interface RuntimeSdkToolStartedEvent extends RuntimeSdkEventBase {
  readonly toolCallId: string;
  readonly capabilityId: string;
  readonly type: 'tool.started';
}

export interface RuntimeSdkHookCompletedEvent extends RuntimeSdkEventBase {
  readonly toolCallId: string;
  readonly capabilityId: string;
  readonly type: 'hook.completed';
  readonly phase: 'PreToolUse' | 'PostToolUse';
  readonly decision: RuntimeSdkDecision;
  readonly records: readonly RuntimeSdkHookRecord[];
}

export interface RuntimeSdkPermissionRequestedEvent extends RuntimeSdkEventBase {
  readonly toolCallId: string;
  readonly capabilityId: string;
  readonly type: 'permission.requested';
  readonly decision: 'ask';
}

export interface RuntimeSdkPermissionResolvedEvent extends RuntimeSdkEventBase {
  readonly toolCallId: string;
  readonly capabilityId: string;
  readonly type: 'permission.resolved';
  readonly decision: RuntimeSdkDecision;
}

export interface RuntimeSdkToolCompletedEvent extends RuntimeSdkEventBase {
  readonly toolCallId: string;
  readonly capabilityId: string;
  readonly type: 'tool.completed';
  readonly decision: RuntimeSdkDecision;
  readonly result: RuntimeSdkToolResult;
}

export type RuntimeSdkEvent =
  | RuntimeSdkSessionStartedEvent
  | RuntimeSdkMessageDeltaEvent
  | RuntimeSdkReasoningDeltaEvent
  | RuntimeSdkStreamDiscardEvent
  | RuntimeSdkCompactionProgressEvent
  | RuntimeSdkContextAccountingEvent
  | RuntimeSdkMessageCompletedEvent
  | RuntimeSdkRuntimeErrorEvent
  | RuntimeSdkToolStartedEvent
  | RuntimeSdkHookCompletedEvent
  | RuntimeSdkPermissionRequestedEvent
  | RuntimeSdkPermissionResolvedEvent
  | RuntimeSdkToolCompletedEvent;

export type RuntimeSdkEventInput = RuntimeSdkEvent extends infer Event
  ? Event extends RuntimeSdkEvent
    ? Omit<Event, 'protocolVersion' | 'eventId' | 'sequence' | 'occurredAt'>
    : never
  : never;

export type RuntimeSdkEventListener = (event: RuntimeSdkEvent) => void;

/** Safe failure facts; this object does not grant retry or execution permission. */
export interface RuntimeFailureDiagnostic {
  readonly code: string;
  readonly source: 'provider' | 'gateway_validation' | 'host';
  readonly status?: number;
  readonly upstreamStatus?: number;
  readonly requestId?: string;
  readonly actual?: number;
  readonly limit?: number;
  readonly upstreamAttempted?: false;
}
