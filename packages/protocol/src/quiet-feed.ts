export const QUIET_FEED_SCHEMA_VERSION = 1;
export const QUIET_FEED_RANK = {
  CROSS_BOT_MAIL_IN: 10,
  SILENT_TURN: 20,
  WORKER_HANDOFF: 30,
  WORKER_STATUS: 40,
  WORKER_DELIVERY: 50,
  CROSS_BOT_MAIL_OUT: 60,
  EVENT_WAIT_SETTLED: 70,
  COORDINATION_EVENT: 80,
} as const;
export interface QuietFeedSortKey {
  occurredAtMs: number;
  sourceRank: number;
  sourceSeq: number | string;
  stableId: string;
}
export type QuietTurnDisposition = 'quiet_settled' | 'deferred';
export interface QuietStepPreview {
  category: string;
  label: string;
  status: string;
  durationMs?: number;
}
export interface QuietTurnSummary {
  schemaVersion: number;
  disposition: QuietTurnDisposition;
  durationMs: number;
  commandCount: number;
  toolCount: number;
  triggerKind: string;
  triggerRefs: string[];
  stepsPreview: QuietStepPreview[];
}
export type QuietFeedSource = 'turns' | 'bus' | 'matters' | 'waits';
export interface QuietActorRef {
  kind: string;
  id: string;
  displayName: string;
  avatarSeed?: string;
}
export type QuietTimelinePayload =
  | { kind: 'cross_bot_mail'; direction: string; messageId: string; deliveryId?: string; peerBot: QuietActorRef; subject: string; preview?: string; mailKind: string; correlationId?: string; deliveryState: string; }
  | { kind: 'silent_turn'; turnId: string; turnKind: string; summary: QuietTurnSummary; causalMailId?: string; }
  | { kind: 'worker_handoff'; matterId?: string; matterNumber?: number; sessionId?: string; executor: QuietActorRef; targetTitle: string; instructionPreview: string; action: string; }
  | { kind: 'worker_status'; matterId?: string; matterNumber?: number; sessionId?: string; executor: QuietActorRef; targetTitle: string; statusText: string; phase: string; }
  | { kind: 'worker_delivery'; matterId?: string; matterNumber?: number; sessionId?: string; executor: QuietActorRef; targetTitle: string; outcome: string; summary: string; prNumber?: number; reviewPhase?: 'awaiting_confirmation' | 'revision_requested' | 'accepted'; replyMessageId?: string; verificationReceiptId?: string; }
  | { kind: 'event_wait_settled'; waitId: string; provider: QuietActorRef; waitKind: string; title: string; finalStatus: string; outcomeSummary?: string; matterId?: string; externalUrl?: string; }
  | { kind: 'coordination_event'; eventKind: string; actor: QuietActorRef; title: string; detail?: string; matterId?: string; };
export interface QuietTimelineItem {
  id: string;
  occurredAt: string;
  sortKey: QuietFeedSortKey;
  payload: QuietTimelinePayload;
  inspectTarget: QuietInspectTarget;
}
export type QuietInspectTarget =
  | { kind: 'silent_turn'; turnId: string; }
  | { kind: 'cross_bot_mail'; messageId: string; deliveryId?: string; }
  | { kind: 'matter'; matterId: string; sessionId?: string; }
  | { kind: 'work_session'; sessionId: string; }
  | { kind: 'event_wait'; waitId: string; };
export interface LiveWaitItem {
  waitId: string;
  waitKind: string;
  provider: QuietActorRef;
  title: string;
  status: string;
  createdAt: string;
  deadlineAt?: string;
  matterId?: string;
  externalUrl?: string;
  version: number;
}
export interface QuietFeedPage {
  schemaVersion: number;
  feedVersion: string;
  items: QuietTimelineItem[];
  activeWaits: LiveWaitItem[];
  truncated: boolean;
  degradedSources: QuietFeedSource[];
}
export type QuietItemDetail =
  | { kind: 'silent_turn'; turnId: string; traceRef?: string; summary: QuietTurnSummary; }
  | { kind: 'cross_bot_mail'; messageId: string; deliveryId: string; sender: QuietActorRef; correlationId: string; deliveryState: string; subject: string; body: string; }
  | { kind: 'matter'; matterId: string; title: string; status: string; summary: string; }
  | { kind: 'work_session'; sessionId: string; title: string; status: string; summary: string; }
  | { kind: 'event_wait'; waitId: string; waitKind: string; createdAt: string; deadlineAt?: string; externalUrl?: string; title: string; status: string; summary: string; };
export type InlineEntityKind = 'matter' | 'session' | 'mail' | 'wait';

export function compareQuietFeedSortKeys(a: QuietFeedSortKey, b: QuietFeedSortKey) {
  return a.occurredAtMs - b.occurredAtMs || a.sourceRank - b.sourceRank ||
    (BigInt(a.sourceSeq) < BigInt(b.sourceSeq) ? -1 : BigInt(a.sourceSeq) > BigInt(b.sourceSeq) ? 1 : 0) || (a.stableId < b.stableId ? -1 : a.stableId > b.stableId ? 1 : 0);
}

export function parseInlineEntityHref(href: string) {
  const match = /^(matter|session|mail|wait):([A-Za-z0-9._-]{1,96})$/.exec(href);
  if (!match || match[2] === '.' || match[2].includes('..')) return;
  return { kind: match[1] as InlineEntityKind, id: match[2] };
}

export function safeWaitExternalUrl(kind: string, url: string) {
  if (kind !== 'pr' && kind !== 'workflow_run') return;
  const match = /^https:\/\/github\.com\/([\w.-]+)\/([\w.-]+)\/(pull\/[1-9]\d*|actions\/runs\/[1-9]\d*(?:\/attempts\/[1-9]\d*)?)$/.exec(url);
  if (!match || match.slice(1, 3).some(s => s === '.' || s === '..')) return;
  if (match[3].startsWith('pull/') === (kind === 'pr')) return url;
}
