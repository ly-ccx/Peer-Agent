import type { BotDocumentReference, ProjectAgentActivity, MatterList, MatterSummary, TaskOverviewArtifact, TaskOverviewItem } from '@peer-agent/protocol';
import type { BotChatMessage, ConversationDisplayRow } from './botConversationState';
import type { BotWorkIndex } from './botWorkState';
import { isActivityRunning } from './botActivityState.ts';
import { deriveMatterDisplayState, type MatterDisplayState } from './matterDisplayState.ts';
import type { DrawerSession } from './drawerState';

export const BOT_WORK_PANEL_MIN_WIDTH = 740;

/** Loaded page length versus the catalog total. A plus appears only when more rows exist and the catalog has not already named the total. */
export function workArchiveCount(loaded: number, knownTotal: number, incomplete: boolean): string {
  const total = Math.max(loaded, Math.max(0, knownTotal));
  if (incomplete && knownTotal <= loaded) return `${loaded}+`;
  return String(total);
}

/** Active matters win. A pending-only board still carries a count so the collapsed toggle is not silent. */
export function workPanelBadgeCount(activeCount: number, pendingCount: number): number {
  if (activeCount > 0) return activeCount;
  return Math.max(0, pendingCount);
}

export function workPanelBadgeText(count: number): string {
  return count > 99 ? '99+' : String(Math.max(0, count));
}

export interface WorkPanelFocusRequest {
  readonly token: number;
  readonly sessionId?: string;
  readonly matterId?: string;
}

export interface BotWorkMaterial {
  readonly id: string;
  readonly label: string;
  readonly kind: 'file' | 'code' | 'image';
  readonly source: 'artifact' | 'output' | 'reference';
  readonly sourceLabel?: string;
  readonly reference?: BotDocumentReference;
  readonly preview?: TaskOverviewArtifact['preview'];
  readonly sessionId?: string;
}

/** Only published current activity can describe the Bot's attention. */
export function workPanelActivity(rows: readonly ConversationDisplayRow[]): ProjectAgentActivity | undefined {
  return [...rows].reverse().flatMap(row => row.type === 'separator' ? [] : row.activity ? [row.activity] : [])
    .find(activity => isActivityRunning(activity));
}

export type WorkPanelLane = 'needsYou' | 'doing' | 'closed';
export type WorkPanelStatus = MatterDisplayState | 'failed';

interface WorkPanelGrant {
  readonly grantId: string;
  readonly items: readonly { readonly sessionId: string; readonly title?: string }[];
}

export interface WorkPanelCard {
  readonly id: string;
  readonly messageId: string;
  readonly cardId: string;
  readonly sessionId?: string;
  readonly content: string;
  readonly timestamp: string;
}

type WorkPanelTarget =
  | { kind: 'matter'; matter: MatterSummary; workSessions?: readonly DrawerSession[] }
  | { kind: 'task' | 'blocker' | 'grant'; id: string }
  | { kind: 'card'; card: WorkPanelCard };

export interface WorkPanelRow {
  readonly id: string;
  readonly matterId?: string;
  readonly matterNumber?: number;
  readonly sessionId?: string;
  readonly title: string;
  readonly timestamp: string;
  readonly lane: WorkPanelLane;
  readonly status: WorkPanelStatus;
  readonly target: WorkPanelTarget;
  readonly session?: DrawerSession;
}

export function workPanelInteractiveRefs(messages: readonly BotChatMessage[]): string[] {
  return [...new Set([...messages].reverse().flatMap(message => message.meta?.evidenceRefs ?? [])
    .filter(ref => ref.startsWith('interactive-result://')))];
}

export function workPanelRelativeTime(value: string, now: number, isZh: boolean): string {
  const timestamp = Date.parse(value);
  if (!Number.isFinite(timestamp)) return '';
  const minutes = Math.max(0, Math.floor((now - timestamp) / 60_000));
  if (minutes < 1) return isZh ? '刚刚' : 'Now';
  if (minutes < 60) return `${minutes}m`;
  if (minutes < 1440) return `${Math.floor(minutes / 60)}h`;
  return `${Math.floor(minutes / 1440)}d`;
}

export function workPanelCards(messages: readonly BotChatMessage[]): readonly WorkPanelCard[] {
  const cards = new Map<string, WorkPanelCard>();
  for (const message of messages) for (const card of message.cards) {
    if (card.refs?.toolCallId && card.refs?.turnId && !card.refs.sessionId) continue;
    const approval = card.kind === 'approval' || card.kind === 'plan_approval';
    if (!approval && card.kind !== 'question') continue;
    const id = card.refs?.approvalId ?? card.cardId;
    const sessionId = card.refs?.sessionId ?? card.actions?.map(action => action.payload?.sessionId)
      .find((value): value is string => typeof value === 'string');
    if (card.resolvedState === 'resolved') cards.delete(id);
    else if (card.actions?.length) cards.set(id, {
      id, messageId: message.id, cardId: card.cardId, sessionId, content: card.content, timestamp: message.createdAt,
    });
  }
  return [...cards.values()];
}

const time = (value: string) => Date.parse(value) || 0;
const sessionTimestamp = (session: DrawerSession) => session.updatedAt || session.endedAt || session.startedAt || session.spawnedAt;

function sessionStatus(session: DrawerSession): WorkPanelStatus {
  const status = session.status;
  if (session.followUp?.reason === 'stop_unconfirmed') return 'waiting';
  if (status === 'cancelled' || status === 'superseded') return 'cancelled';
  if (status === 'failed' || status === 'verification_failed' || session.verification?.outcome === 'failed') return 'failed';
  if (['accepted', 'delivered', 'succeeded'].includes(status)) return 'delivered';
  if (['active', 'starting', 'running', 'verifying'].includes(status) && !session.blockedReason) return 'running';
  return 'waiting';
}

export function workPanelNeedsUser(session: DrawerSession): boolean {
  if (session.coordinationDecision) return true;
  if (session.blockedReason) return false;
  return session.followUp ? session.followUp.owner === 'user' : session.status === 'waiting_user' || session.status === 'result_ready';
}

export const canResumeArchivedSession = (session: Pick<DrawerSession, 'status' | 'supersededBy' | 'followUp'>) =>
  session.status === 'paused' && !session.supersededBy && (!session.followUp || session.followUp.reason === 'paused');

/** The terminal attempt is the summary. Only explicit host edges connect loaded legacy records. */
export function workHistoryChains(rows: readonly WorkPanelRow[]) {
  const byId = new Map(rows.flatMap(row => row.session ? [[row.session.sessionId, row] as const] : []));
  const successors = new Map<string, Set<string>>();
  const link = (from: string, to?: string) => {
    if (!to || from === to || !byId.has(from) || !byId.has(to)) return;
    const parent = byId.get(from)?.session;
    const child = byId.get(to)?.session;
    if (parent?.workId && child?.workId && parent.workId !== child.workId) return;
    const targets = successors.get(from) ?? new Set<string>();
    targets.add(to);
    successors.set(from, targets);
  };
  for (const session of [...byId.values()].flatMap(row => row.session ? [row.session] : [])) {
    link(session.sessionId, session.supersededBy);
    if (session.supersedes) link(session.supersedes, session.sessionId);
    const coordination = session.coordination;
    if (coordination?.action === 'replace' && coordination.executionEffect === 'applied' && session.workId) {
      const prior = coordination.priorSessionId;
      const replacement = coordination.replacementSessionId;
      if (prior && replacement && byId.get(prior)?.session?.workId === session.workId
        && byId.get(replacement)?.session?.workId === session.workId) link(prior, replacement);
    }
  }
  const terminal = (id: string) => {
    const visited = new Set<string>();
    let current = id;
    while (!visited.has(current)) {
      visited.add(current);
      const next = successors.get(current);
      if (!next?.size) return current;
      if (next.size !== 1) return id;
      current = next.values().next().value!;
    }
    return id;
  };
  const groups = new Map<string, { row: WorkPanelRow; attempts: WorkPanelRow[] }>();
  for (const row of rows) {
    const summary = row.session ? byId.get(terminal(row.session.sessionId)) ?? row : row;
    const group = groups.get(summary.id) ?? { row: summary, attempts: [] };
    group.attempts.push(row);
    groups.set(summary.id, group);
  }
  return [...groups.values()].sort((a, b) => time(b.row.timestamp) - time(a.row.timestamp) || a.row.id.localeCompare(b.row.id));
}

/** Session facts are the scoped host projection of delegated GoalPlans. Merge by host identity before grouping. */
export function workPanelGroups(list: MatterList | null, index: BotWorkIndex,
  cards: readonly WorkPanelCard[] = [], grants: readonly WorkPanelGrant[] = []) {
  const matters = new Map<string, MatterSummary>();
  for (const matter of [...list?.needsYou ?? [], ...list?.active ?? [], ...list?.delivered ?? [], ...list?.cancelled ?? []]) {
    if ((matters.get(matter.matterId)?.revision ?? -1) < matter.revision) matters.set(matter.matterId, matter);
  }
  const decisions = new Map<string, WorkPanelTarget>(cards.filter(card => card.sessionId)
    .map(card => [card.sessionId!, { kind: 'card', card }]));
  for (const grant of grants) for (const item of grant.items) decisions.set(item.sessionId, { kind: 'grant', id: grant.grantId });

  const sessions = index.available ? index.byId : new Map<string, DrawerSession>();
  const linkedDecisions = new Map<string, { target: WorkPanelTarget; timestamp: string; session: DrawerSession }>();
  const linkedSessions = new Map<string, { timestamp: string; session: DrawerSession }>();
  const rows: WorkPanelRow[] = [];
  for (const session of sessions.values()) {
    if (session.followUp?.reason === 'obligation_indexed' && !decisions.has(session.sessionId)
      && !['failed', 'superseded', 'accepted', 'cancelled'].includes(session.status)) continue;
    const { sessionId, matterId } = session;
    const timestamp = sessionTimestamp(session);
    const status = sessionStatus(session);
    const closed = status === 'failed' || status === 'delivered' || status === 'cancelled' || canResumeArchivedSession(session);
    const target = decisions.get(sessionId) ?? ((session.coordinationDecision || (!closed && workPanelNeedsUser(session))) ? { kind: 'blocker', id: sessionId } as const : undefined);
    if (matterId && matters.has(matterId)) {
      if (!session.supersededBy && session.status !== 'superseded') {
        const previousSession = linkedSessions.get(matterId);
        if (!previousSession || time(timestamp) >= time(previousSession.timestamp)) {
          linkedSessions.set(matterId, { timestamp, session });
        }
      }
      const previous = linkedDecisions.get(matterId);
      if (target && (!previous || time(timestamp) > time(previous.timestamp))) linkedDecisions.set(matterId, { target, timestamp, session });
      continue;
    }
    // Keep the existing decision reachable while its parent row is unavailable.
    if (matterId && !target) continue;
    rows.push({ id: `session:${sessionId}`, sessionId, session, title: session.title, timestamp,
      lane: target ? 'needsYou' : closed ? 'closed' : 'doing', status: target ? 'attention' : status,
      target: target ?? { kind: 'task', id: sessionId } });
  }
  for (const matter of matters.values()) {
    const decision = linkedDecisions.get(matter.matterId);
    const latestSession = linkedSessions.get(matter.matterId)?.session;
    const workSessions = latestSession ? [latestSession] : undefined;
    const needsYou = matter.needsYou;
    const display = deriveMatterDisplayState(workSessions ? { ...matter, workSessions } : matter);
    const closed = display === 'delivered' || display === 'cancelled';
    rows.push({ id: `matter:${matter.matterId}`, matterId: matter.matterId, matterNumber: matter.number, title: matter.title,
      timestamp: decision && time(decision.timestamp) > time(matter.lastEffectiveChangeAt) ? decision.timestamp : matter.lastEffectiveChangeAt,
      lane: display === 'attention' ? 'needsYou' : closed ? 'closed' : 'doing',
      status: display,
      target: workSessions ? { kind: 'matter', matter, workSessions } : { kind: 'matter', matter } });
    if (decision && !needsYou) {
      const { session, target, timestamp } = decision;
      rows.push({ id: `session:${session.sessionId}`, sessionId: session.sessionId, session, title: session.title, timestamp,
        lane: 'needsYou', status: 'attention', target });
    }
  }
  // Approvals can exist before a session is visible. Their host identity is sufficient to retain the decision.
  for (const card of cards) {
    if (card.sessionId && (sessions.has(card.sessionId) || decisions.get(card.sessionId)?.kind === 'grant')) continue;
    rows.push({ id: card.sessionId ? `session:${card.sessionId}` : `card:${card.id}`, title: card.content, timestamp: card.timestamp,
      lane: 'needsYou', status: 'attention', target: { kind: 'card', card } });
  }
  for (const grant of grants) {
    if (grant.items.some(item => sessions.has(item.sessionId))) continue;
    rows.push({ id: `grant:${grant.grantId}`, title: grant.items[0]?.title ?? '', timestamp: '',
      lane: 'needsYou', status: 'attention', target: { kind: 'grant', id: grant.grantId } });
  }

  const unique = new Map(rows.map(row => [row.id, row]));
  const groups: Record<WorkPanelLane, WorkPanelRow[]> = { needsYou: [], doing: [], closed: [] };
  for (const row of [...unique.values()].sort((a, b) => time(b.timestamp) - time(a.timestamp) || a.id.localeCompare(b.id))) {
    groups[row.lane].push(row);
  }
  return groups;
}

export function workPanelMaterialSections(materials: readonly BotWorkMaterial[]) {
  return { outputs: materials.filter(item => item.source !== 'reference'), references: materials.filter(item => item.source === 'reference') };
}

/** Public read/write locators and host-projected artifacts only; never scrape assistant prose. */
export function workPanelMaterials(workspaceId: string, index: BotWorkIndex, items: readonly TaskOverviewItem[],
  messages: readonly BotChatMessage[], activity?: Pick<ProjectAgentActivity, 'resourceReferences'>): readonly BotWorkMaterial[] {
  const byPlan = new Map([...index.byId.values()].flatMap(session => session.planId ? [[session.planId, session] as const] : []));
  const materials = new Map<string, BotWorkMaterial>();
  const pathKey = (reference: BotDocumentReference) => JSON.stringify([reference.workspaceId, reference.task?.sessionId ?? '',
    reference.task?.planId ?? '', reference.path.replace(/\\/g, '/')]);
  for (const item of items) {
    if (item.source !== 'goal_plan') continue;
    const session = byPlan.get(item.taskId);
    const task = session?.planId ? { sessionId: session.sessionId, planId: session.planId } : undefined;
    for (const artifact of item.planSteps?.flatMap(step => step.artifacts ?? []) ?? []) {
      const reference: BotDocumentReference | undefined = artifact.openPath
        ? { workspaceId, path: artifact.openPath, ...(task ? { task } : {}) } : undefined;
      const id = reference ? pathKey(reference) : JSON.stringify([item.taskId, artifact.ref]);
      if (!materials.has(id)) materials.set(id, { id, label: artifact.label, kind: artifact.kind, source: 'artifact', sourceLabel: item.title,
        reference, preview: artifact.preview, sessionId: session?.sessionId });
    }
  }
  const references = [...messages].reverse().flatMap(message => message.resourceReferences ?? []);
  if (activity?.resourceReferences) references.unshift(...activity.resourceReferences);
  for (const hint of references) {
    const reference = { workspaceId, path: hint.path };
    const id = pathKey(reference);
    const existing = materials.get(id);
    if (existing && (existing.source !== 'reference' || hint.tool === 'read_file')) continue;
    const name = hint.path.replace(/\\/g, '/').split('/').filter(Boolean).at(-1) || hint.path;
    materials.set(id, { id, label: name, kind: /\.(?:png|jpe?g|webp|gif|svg|avif)$/i.test(name) ? 'image' : 'file',
      source: hint.tool === 'read_file' ? 'reference' : 'output', reference });
  }
  return [...materials.values()];
}
