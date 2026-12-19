/** ADR 143 native Core RPC contract. Sequences are unsigned decimal strings. */
export const PARENT_COORDINATION_VERSION = 1

export interface CoordinationWakeFailure {
  readonly code: string
  readonly retryAtMs: number | null
}

export interface CoordinationOption {
  id: string
  label: string
  summary: string
  recommended?: boolean
}

export type CoordinationArtifactRef =
  | { kind: 'workspace_path'; path: string }
  | { kind: 'evidence'; ref: string }

export type CoordinationExchangeKind =
  | 'notice'
  | 'question'
  | 'parent_answer'
  | 'parent_steer'
  | 'parent_dispatch'
  | 'parent_acknowledged'
  | 'escalated'
  | 'user_decision'
  | 'delivery'

export interface CoordinationExchangeItem {
  seq: string
  itemId: string
  kind: CoordinationExchangeKind
  actorRole: 'worker' | 'parent' | 'user' | 'host'
  occurredAt: string
  sessionId: string
  followUpEpoch: number
  matterId?: string
  requestId?: string
  noticeId?: string
  relatedItemIds: string[]
  summary: string
  detail?: string
  options?: CoordinationOption[]
  artifactRefs?: CoordinationArtifactRef[]
  disposition?: string
  erased?: boolean
  erasureGeneration?: string
}

export type CoordinationLogQuery = {
  workspaceId: string
  beforeCursor?: string
  limit?: number
} & (
  | { sessionId: string; followUpEpoch?: number; matterId?: never }
  | { matterId: string; sessionId?: never; followUpEpoch?: never }
)

export interface CoordinationLogPage {
  items: CoordinationExchangeItem[]
  nextCursor?: string
  highWatermark: string
}

export type SubmitCoordinationDecision = {
  workspaceId: string
  requestId: string
  expectedRevision: number
  actorRef: string
  inputId: string
} & (
  | { actionKind: 'answer'; chosenOptionId: string; freeText?: never }
  | { actionKind: 'answer'; freeText: string; chosenOptionId?: never }
  | { actionKind: 'cancel'; chosenOptionId?: never; freeText?: never }
)

export interface UserDecisionReceipt {
  receiptId: string
  requestId: string
  actionKind: 'answer' | 'cancel'
  chosenOption?: CoordinationOption
  freeText?: string
  answeredAt: string
  actorRef: string
  inputId: string
  requestRevision: number
}

export type CoordinationDecisionCardOption =
  | (CoordinationOption & { actionKind: 'answer' })
  | { actionKind: 'free_text' | 'cancel'; label: string }

export interface CoordinationDecisionCard {
  kind: 'needs-you'
  requestId: string
  revision: number
  question: string
  context?: string | null
  parentRationale: string
  options: CoordinationDecisionCardOption[]
  freeText: true
  recentQuestions?: { question: string; answer: string }[] | null
}
