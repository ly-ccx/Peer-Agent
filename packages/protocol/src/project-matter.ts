/** Rust Core project.matter.* v1, used by the trusted Desktop bridge. */
export type MatterStatus = 'pending' | 'in_progress' | 'waiting' | 'delivered' | 'cancelled';
export type MatterGroup = 'needsYou' | 'active' | 'delivered' | 'cancelled';
export type MatterCriterion = { id: string; text: string; status?: 'open' | 'met' | 'waived'; waiverReceiptRef?: string };
export type MatterBrief = { title: string; goal: string; constraints?: readonly string[]; doneMeans: string | readonly MatterCriterion[] };
export type MatterSource = { kind: string; ref?: string };
export type MatterSummary = {
  matterId: string;
  number: number;
  title: string;
  status: MatterStatus;
  needsYou: boolean;
  revision: number;
  briefRevision: number;
  waitReason: string | null;
  cancelReason: string | null;
  cancelSettling: boolean;
  lastEffectiveChangeAt: string;
};
export type MatterDecisionDraft = {
  context: string;
  question: string;
  options: readonly { id: string; label: string; recommended?: boolean }[];
  approveDoneMeans?: MatterBrief['doneMeans'];
};
export type MatterDecision = MatterDecisionDraft & { requestId: string };
export type MatterGit = { repo: string | null; baseBranch: string | null; baseSha: string | null; taskBranch: string | null; isolation: string | null };
export type MatterArtifact = { kind?: string; ref?: string; path?: string; title?: string; label?: string };
export type MatterDelivery = { summary: string; deliveredAt: string; git?: MatterGit | null; evidenceRefs?: readonly string[]; artifacts?: readonly MatterArtifact[] };
export type Matter = MatterBrief & Omit<MatterSummary, 'waitReason'> & {
  origin: MatterSource;
  waiting?: { reason: string; source: MatterSource } | null;
  needsYouDecision?: MatterDecision | null;
  delivery?: MatterDelivery | null;
  deliveryHistory: readonly MatterDelivery[];
  historyWithheld?: boolean;
};
export type MatterRun = {
  sessionId: string;
  followUpEpoch: number;
  role: string;
  state: string;
  hostStatus?: string;
  executionMode?: string;
  git?: MatterGit | null;
  deliveryBinding?: import('./delegation.ts').WorkSessionDeliveryBinding;
  liveIsolationLost?: boolean;
  briefRevision?: number | null;
};
export type MatterActivity = {
  activityId: string;
  seq: number;
  kind: string;
  actorKind: string;
  body: string;
  payload: Record<string, unknown>;
  createdAt: string;
};
export type MatterChanged = { workspaceId: string; matterId: string; revision: number };
export type MatterListPage = { limit?: number; deliveredLimit?: number } & Partial<Record<`${MatterGroup}Cursor`, string>>;
export type MatterDetailPage = { afterSeq?: number; activityLimit?: number; runOffset?: number; runLimit?: number };
type Scope = { workspaceId: string; version?: 1 };
type Write = Scope & { operationId: string };
type Target = { matterId: string };
type CAS = { revision: number; briefRevision?: number };
type Answer = { requestId: string } & ({ optionId: string; text?: never } | { text: string; optionId?: never });
type Patch = {
  brief?: MatterBrief;
  status?: MatterStatus;
  waiting?: { reason: string; source: MatterSource & { ref: string } };
  decision?: MatterDecisionDraft;
  userReceiptRef?: string;
  delivery?: { summary: string; sessionId?: string; followUpEpoch?: number };
};
export type MatterList = Record<MatterGroup, readonly MatterSummary[]> & Record<`${MatterGroup}Cursor`, string | null>
  & { activeCount: number; cancelledCount: number };
export type MatterDetail = { matter: Matter; activities: readonly MatterActivity[]; runs: readonly MatterRun[];
  nextActivitySeq: number | null; nextRunOffset: number | null };
type Receipt = Target & CAS & { number: number; status: MatterStatus; seq?: number; activityId?: string };
interface MatterRequests {
  list: Scope & { page?: MatterListPage };
  get: Scope & Target & { page?: MatterDetailPage };
  create: Write & { brief: MatterBrief };
  update: Write & Target & CAS & { patch: Patch };
  comment: Write & Target & { body: string };
  answer_decision: Write & Target & CAS & { answer: Answer };
  reopen: Write & Target & CAS & { reason: string };
  cancel: Write & Target & CAS & { reason: string };
  claim_session: Write & { claim: { sessionId: string } & ({ brief: MatterBrief } | (Target & Pick<CAS, 'revision'>)) };
  export_markdown: Scope & Target;
}
type ReadResults = { list: MatterList; get: MatterDetail; export_markdown: Target & { markdown: string } };
type MatterFailure = { ok: false; code: string; revision?: number; briefRevision?: number };
export type MatterResult<K extends keyof MatterRequests> = MatterFailure
  | ({ ok: true; version: 1 } & (K extends keyof ReadResults ? ReadResults[K] : Receipt));
export type ProjectMatterRpc = <K extends keyof MatterRequests>(
  request: MatterRequests[K] & { method: K },
) => Promise<MatterResult<K>>;
