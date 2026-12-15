import type { MatterDetail, MatterSummary, MatterCandidateReviewReceipt } from '@peer-agent/protocol';

type Action = { matter: MatterSummary; priority: number; text: string };

export function summarizeMatters(workspaceId: string, rows: readonly MatterSummary[], detail?: MatterDetail | null) {
  const byId = new Map<string, MatterSummary>();
  const updated = (m: MatterSummary) => m.updatedAt || m.lastEffectiveChangeAt || '';
  for (const m of rows) {
    const old = byId.get(m.matterId);
    if (!old || old.revision < m.revision || (old.revision === m.revision && updated(old) <= updated(m))) {
      byId.set(m.matterId, m);
    }
  }
  if (detail && !detail.matter.historyWithheld) {
    const m = detail.matter;
    const listed = byId.get(m.matterId);
    const run = detail.runs[0];
    const state = run?.finalizationState;
    const gate = m.needsYouDecision;
    if (listed && m.revision >= listed.revision) {
      const next = { ...listed };
      if (m.revision > listed.revision) {
        Object.assign(next, { revision: m.revision, status: m.status, cancelSettling: m.cancelSettling,
          updatedAt: m.updatedAt, openGate: m.openGate, pendingDecision: !!gate && !gate.answerReceiptId,
          decisionQuestion: gate?.question, candidateReview: m.candidateReview, finalizationState: undefined });
      }
      // Live guards can change without a revision. A committed reply takes
      // precedence over a stale queued/failed list row for the same result.
      const candidate = listed.candidateReview?.candidate;
      if (candidate && state?.kind === 'completed' && candidate.runId === state.sessionId &&
          candidate.followUpEpoch === state.followUpEpoch && candidate.resultRevision === state.resultRevision) {
        next.finalizationState = undefined;
        next.candidateReview = m.candidateReview;
      } else if (!state && run?.exhaustedWake?.canRetry && !listed.finalizationState &&
          (!candidate || (candidate.runId === run.sessionId && candidate.resultRevision === run.resultRevision &&
            candidate.followUpEpoch === run.followUpEpoch))) {
        next.finalizationState = { kind: 'exhausted', canRetry: true };
      } else if (m.revision > listed.revision && state && state.kind !== 'completed' && state.kind !== 'superseded') {
        next.finalizationState = { kind: state.kind, canRetry: state.kind === 'exhausted' && state.canRetry };
      }
      byId.set(m.matterId, next);
    }
  }
  const live: { matter: MatterSummary; running: boolean }[] = [];
  const actions: Action[] = [];
  const recent = (a: MatterSummary, b: MatterSummary) =>
    updated(b).localeCompare(updated(a)) || a.matterId.localeCompare(b.matterId);
  for (const matter of byId.values()) {
    if (matter.cancelSettling || matter.status === 'cancelled' || matter.status === 'delivered') continue;
    const { openGate, candidateReview, finalizationState, pendingDecision, number, title } = matter;
    const gate = openGate?.status === 'open' && openGate.workspaceId === workspaceId && openGate.matterId === matter.matterId;
    const phase = candidateReview?.phase;
    const running = phase === 'reviewing' || finalizationState?.kind === 'running';
    const reviewing = running || phase === 'awaiting_review' || finalizationState?.kind === 'queued';
    if (reviewing) live.push({ matter, running });
    if (gate || pendingDecision) {
      const question = gate ? openGate.questions[0]?.prompt : matter.decisionQuestion;
      actions.push({ matter, priority: 0, text: `#${number} ${question || title}` });
    } else if (!reviewing && phase === 'awaiting_confirmation') {
      actions.push({ matter, priority: 1, text: `#${number} ${title} 已验收完成，是否确认结案？` });
    } else if (!reviewing && (finalizationState?.canRetry || (!finalizationState && phase === 'review_failed'))) {
      actions.push({ matter, priority: 2, text: `#${number} ${title} 主机器人收尾异常，需要你重试收尾` });
    }
  }
  live.sort((a, b) => Number(b.running) - Number(a.running) || recent(a.matter, b.matter));
  actions.sort((a, b) => a.priority - b.priority || recent(a.matter, b.matter));
  return { byId, live, actions };
}

export function currentReceipt(receipt: MatterCandidateReviewReceipt, matter?: MatterSummary) {
  const review = matter?.candidateReview;
  const c = review?.candidate;
  if (!matter || matter.matterId !== receipt.matterId || !c || !receipt.runId || !receipt.resultRevision ||
      c.runId !== receipt.runId || c.resultRevision !== receipt.resultRevision ||
      c.followUpEpoch !== receipt.followUpEpoch || c.briefRevision !== receipt.briefRevision) return;
  switch (review.phase) {
    case 'reviewing': return ['主 Bot 验收中', '已重新发起收尾验收'];
    case 'awaiting_review': return ['已排队等待验收', '已重新发起收尾验收'];
    case 'awaiting_confirmation': return ['已验收完成', '待你确认结案'];
    case 'revision_requested': return ['已退回修改', '等待修改后的交付'];
    case 'accepted':
    case 'delivered': return ['已验收完成', '已结案'];
  }
}
