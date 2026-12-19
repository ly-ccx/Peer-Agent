import type {
  BotAttentionItem,
  MatterProjectionV2,
  NeedsYouActionProjection,
  ReadProjectionV1Response,
} from '@peer-agent/protocol';
import { availableActions } from './needsYouSummary.ts';

export interface WorkspaceProjectionAttention {
  readonly workspaceId: string;
  readonly actions: readonly NeedsYouActionProjection[];
  readonly items: readonly MatterProjectionV2[];
  readonly generation: number;
  readonly snapshotSeq: number;
}

const byWorkspace = new Map<string, WorkspaceProjectionAttention>();
const listeners = new Set<() => void>();

function emit() {
  listeners.forEach(fn => fn());
}

function isQuarantined(snapshot?: ReadProjectionV1Response): boolean {
  return Boolean(
    snapshot?.actions.some(
      a => a.kind === 'quarantine' || ('gateId' in a.subject && a.subject.gateId === 'workspace-quarantine'),
    ),
  );
}

export function publishProjectionAttention(
  workspaceId: string,
  snapshot: ReadProjectionV1Response | undefined,
): void {
  if (!snapshot) {
    if (byWorkspace.delete(workspaceId)) emit();
    return;
  }
  const actions = availableActions(snapshot.actions, isQuarantined(snapshot));
  byWorkspace.set(workspaceId, {
    workspaceId,
    actions,
    items: snapshot.items,
    generation: snapshot.generation,
    snapshotSeq: snapshot.snapshotSeq,
  });
  emit();
}

export function clearProjectionAttention(workspaceId?: string): void {
  if (workspaceId === undefined) {
    if (byWorkspace.size > 0) {
      byWorkspace.clear();
      emit();
    }
    return;
  }
  if (byWorkspace.delete(workspaceId)) emit();
}

export function getProjectionAttention(workspaceId: string): WorkspaceProjectionAttention | undefined {
  return byWorkspace.get(workspaceId);
}

export function getAllProjectionAttention(): ReadonlyMap<string, WorkspaceProjectionAttention> {
  return byWorkspace;
}

export function subscribeProjectionAttention(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/**
 * Single authoritative pending count for S8 `BotAttentionBadge` (ADR 164 §5.3):
 * when `read_projection_v1` has active Matter actions, use that exact count
 * (matching `<ProjectionBar>`). When `snapshot.actions` is empty, preserve
 * non-Matter foreground attention (e.g. open chat reply questions or direct
 * tool approvals) computed by `directory.rs` so foreground prompts stay visible.
 */
export function resolveAttentionBadgeCount(
  workspaceId: string,
  fallbackNeedsYou: number,
): number {
  const entry = byWorkspace.get(workspaceId);
  if (!entry) return fallbackNeedsYou;
  return entry.actions.length > 0 ? entry.actions.length : fallbackNeedsYou;
}

export interface ProjectedAttentionRow {
  readonly id: string;
  readonly workspaceId: string;
  readonly action: NeedsYouActionProjection;
  readonly matter?: MatterProjectionV2;
  readonly title: string;
  readonly badgeLabel?: string;
  readonly tone?: MatterProjectionV2['presentation']['tone'];
}

/**
 * Derive authoritative pending rows from `read_projection_v1` `snapshot.actions`
 * and deduplicate against any non-Matter legacy `projectAgentListAttention` rows.
 */
export function mergeAttentionWithProjection(
  workspaceId: string | undefined,
  legacyItems: readonly BotAttentionItem[],
  locale: 'zh' | 'en',
): {
  readonly projected: readonly ProjectedAttentionRow[];
  readonly legacy: readonly BotAttentionItem[];
} {
  const entries = workspaceId
    ? (byWorkspace.has(workspaceId) ? [byWorkspace.get(workspaceId)!] : [])
    : [...byWorkspace.values()];
  const projected: ProjectedAttentionRow[] = [];
  const coveredGateIds = new Set<string>();
  const coveredActionIds = new Set<string>();
  const coveredWorkspaces = new Set<string>();

  for (const entry of entries) {
    coveredWorkspaces.add(entry.workspaceId);
    for (const action of entry.actions) {
      coveredActionIds.add(action.actionId);
      if ('gateId' in action.subject && action.subject.gateId) {
        coveredGateIds.add(action.subject.gateId);
      }
      const matter = entry.items.find(item => item.actionIds.includes(action.actionId));
      const itemLabel = matter?.display[locale] ?? '';
      const actionLabel = action.display[locale] ?? '';
      const title = itemLabel && actionLabel && itemLabel.endsWith(actionLabel)
        ? itemLabel
        : [itemLabel, actionLabel].filter(Boolean).join(' · ') || action.actionId;
      projected.push({
        id: `projection:${entry.workspaceId}:${action.actionId}`,
        workspaceId: entry.workspaceId,
        action,
        matter,
        title,
        badgeLabel: matter?.presentation?.badgeLabel[locale],
        tone: matter?.presentation?.tone,
      });
    }
  }

  const legacy = legacyItems.filter(item => {
    if (!coveredWorkspaces.has(item.workspaceId)) return true;
    if (coveredActionIds.has(item.id)) return false;
    const gateId = item.card?.actions?.find(a => a.id === 'open_matter')?.payload?.gateId;
    if (typeof gateId === 'string' && coveredGateIds.has(gateId)) return false;
    // Keep non-Matter legacy approvals/questions (e.g. direct tool approvals) that aren't in snapshot.actions.
    return item.card?.kind !== 'decision_gate';
  });

  return { projected, legacy };
}
