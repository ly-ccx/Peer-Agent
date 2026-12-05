import { lstatSync } from 'node:fs';
import path from 'node:path';
import { readCommittedToolHistory } from '@peer-agent/conversation-store/persisted-history';
import { DESKTOP_PREVIEW_CAPABILITY } from '@peer-agent/protocol';
import { collectToolEvidenceRefs } from '@peer-agent/runtime-core';
import { mergeEvidenceIndexRecords, normalizeEvidenceIndexRecord } from './goal-plan-files.mjs';
import { normalizeConversationId, normalizeEvidenceRefList, normalizeOptionalString } from './goal-plan-domain.mjs';

const MAX_FACTS = 1024;
const MAX_FACT_BYTES = 1024 * 1024;
const ownerId = value => typeof value === 'string' && /^[A-Za-z0-9][A-Za-z0-9_-]{0,199}$/.test(value);
const noPlan = () => Object.assign(new Error('evidence_plan_required'), { code: 'evidence_plan_required' });

/** Plan-owned host observations and projections of committed tool settlements. */
export function createGoalPlanEvidence({ storeDir, getActivePlanByConversation, readPlan, commitFacts }) {
  const historyDir = path.join(storeDir, '..', 'conversations');

  function evidenceRecordMatchesPlan(record, plan) {
    const conversations = [
      plan?.conversationId,
      plan?.delegationOrigin?.workerConversationId,
      plan?.delegationOrigin?.verifierConversationId,
    ].filter(ownerId);
    return Boolean(record && plan && conversations.includes(record.conversationId)
      && (record.planId === undefined || record.planId === plan.planId));
  }

  function addConversationFacts(facts, conversation, id) {
    const messages = readCommittedToolHistory(historyDir, conversation);
    for (const message of messages) {
      for (const call of message.segments ?? []) {
        const result = call.result;
        if (call.type !== 'tool-call' || !call.tool || !result?.capabilityId || result.toolCallId !== call.toolCallId
          || result.evidence?.toolCallId !== call.toolCallId || result.error?.code === 'execution_outcome_unknown'
          || !['success', 'failed', 'cancelled', 'denied'].includes(result.status)) continue;
        const grant = message.permissionGrants?.find(grant => grant.toolCallId === call.toolCallId && grant.grantId
          && (grant.capabilityId === undefined || grant.capabilityId === result.capabilityId)
          && (result.evidence.permissionGrantId === undefined || result.evidence.permissionGrantId === grant.grantId));
        if (!grant || typeof grant.granted !== 'boolean' || result.status === 'success' && !grant.granted) continue;
        const planId = result.evidence.hostPlanId ?? message.nativeGoalPlanId ?? result.evidence.visualEpoch?.goalPlanId ?? id;
        if (id !== undefined && planId !== id) continue;
        for (const evidenceRef of collectToolEvidenceRefs({ toolCallId: call.toolCallId, execution: { result } })) {
          const row = normalizeEvidenceIndexRecord({ evidenceRef, planId, conversationId: conversation,
            streamId: message.streamId ?? message.turnId, createdAt: result.capabilityId === 'local.interactive.publish'
              ? result.evidence.publicationCreatedAt ?? result.completedAt : result.completedAt, toolCallId: call.toolCallId,
            toolName: call.tool, capabilityId: result.capabilityId, artifactRefs: result.evidence.artifactRefs,
            userArtifacts: result.evidence.userArtifacts, bodyPreview: result.evidence.bodyPreview });
          if (!row) continue;
          if (row.artifactRefs?.some(ref => ref.startsWith("local-web-ui-artifact://"))) {
            const epoch = result.evidence.visualEpoch ?? result.output;
            if (row.capabilityId !== "local.browser.observe" || !ownerId(planId) || epoch?.goalPlanId !== planId
              || !Number.isSafeInteger(epoch.documentEpoch) || epoch.documentEpoch < 0
              || !epoch.goalTargetGeneration || !row.artifactRefs.includes(epoch.goalArtifactRef)
              || result.evidence.permissionGrantId !== grant.grantId) continue;
            row.grantId = grant.grantId;
            row.documentEpoch = epoch.documentEpoch;
            row.targetGeneration = epoch.goalTargetGeneration;
          }
          facts.set(evidenceRef, row);
        }
      }
    }
  }

  function listEvidenceIndexForPlan(planOrId) {
    const id = typeof planOrId === 'string' ? planOrId : planOrId?.planId;
    if (!ownerId(id)) return [];
    // Callers select a scope. They cannot supply the authority's facts.
    const plan = readPlan(id);
    if (!plan || plan.planId !== id) return [];
    const facts = new Map();
    for (const row of plan.hostToolProvenance ?? []) {
      const record = normalizeEvidenceIndexRecord(row);
      if (record?.planId === id && evidenceRecordMatchesPlan(record, plan)) facts.set(record.evidenceRef, structuredClone(record));
    }
    for (const conversation of new Set([
      plan.conversationId,
      plan.delegationOrigin?.workerConversationId,
      plan.delegationOrigin?.verifierConversationId,
    ].filter(ownerId))) {
      addConversationFacts(facts, conversation, id);
    }
    return [...facts.values()];
  }

  function findEvidenceIndexRecords(refs, plan) {
    const wanted = new Set(normalizeEvidenceRefList(refs));
    return wanted.size ? listEvidenceIndexForPlan(plan).filter(record => wanted.has(record.evidenceRef)) : [];
  }

  function findConversationEvidenceRecords(refs, conversationId) {
    const wanted = normalizeEvidenceRefList(refs);
    if (!ownerId(conversationId) || !wanted.length) return [];
    const facts = new Map();
    addConversationFacts(facts, conversationId);
    return wanted.map(ref => facts.get(ref)).filter(Boolean);
  }

  function recordEvidenceRefs(entry = {}) {
    const refs = normalizeEvidenceRefList(entry.evidenceRefs ?? entry.evidenceRef);
    if (!refs.length) return [];
    const conversationId = normalizeConversationId(entry.conversationId);
    const planId = normalizeOptionalString(entry.planId)
      ?? (conversationId ? getActivePlanByConversation(conversationId)?.planId : null);
    if (!ownerId(planId)) throw noPlan();
    return commitFacts(planId, plan => {
      const facts = new Map((plan.hostToolProvenance ?? []).map(row => [row.evidenceRef, row]));
      const records = [];
      for (const evidenceRef of refs) {
        const row = normalizeEvidenceIndexRecord({ ...entry, evidenceRef, planId, conversationId,
          createdAt: normalizeOptionalString(entry.createdAt) ?? new Date().toISOString() });
        if (!row || !evidenceRecordMatchesPlan(row, plan)) throw noPlan();
        const previous = facts.get(evidenceRef);
        if (previous && ['conversationId', 'streamId', 'toolCallId', 'capabilityId'].some(
          field => row[field] !== undefined && previous[field] !== undefined && row[field] !== previous[field],
        )) throw Object.assign(new Error('conversation_execution_evidence_conflict'), { code: 'conversation_execution_evidence_conflict' });
        const merged = mergeEvidenceIndexRecords(previous, row);
        facts.set(evidenceRef, merged);
        records.push(merged);
      }
      const next = [...facts.values()];
      if (next.length > MAX_FACTS || Buffer.byteLength(JSON.stringify(next)) > MAX_FACT_BYTES) {
        throw new Error('evidence_plan_limit');
      }
      return { next, records };
    });
  }

  function assertAnyEvidenceRefIndexed(plan, refs, context) {
    const wanted = normalizeEvidenceRefList(refs);
    if (!wanted.length || findEvidenceIndexRecords(wanted, plan).length) return;
    throw new Error('[goal-plan-store] ' + context + ' evidenceRefs are not registered in EvidenceIndex: ' + wanted.join(', '));
  }
  function assertEvidenceRefIndexed(plan, ref, context) {
    const wanted = normalizeOptionalString(ref);
    if (!wanted || findEvidenceIndexRecords([wanted], plan).length) return;
    throw new Error('[goal-plan-store] ' + context + ' evidenceRef is not registered in EvidenceIndex: ' + wanted);
  }
  function assertInteractiveEvidenceCompatible() {
    const directory = lstatSync(storeDir, { throwIfNoEntry: false });
    if (directory && !directory.isDirectory()) {
      throw new Error('interactive_evidence_incompatible');
    }
    return true;
  }

  return {
    findEvidenceIndexRecords, findConversationEvidenceRecords, assertEvidenceRefIndexed, evidenceRecordMatchesPlan,
    readEvidenceIndex: listEvidenceIndexForPlan, listEvidenceIndexForPlan,
    assertAnyEvidenceRefIndexed, recordEvidenceRefs, assertInteractiveEvidenceCompatible,
    hasDesktopPreviewEvidence: id => listEvidenceIndexForPlan(id).some(record =>
      record.capabilityId === DESKTOP_PREVIEW_CAPABILITY
      && record.artifactRefs?.some(ref => ref.startsWith('local-desktop-preview-artifact://'))),
  };
}
