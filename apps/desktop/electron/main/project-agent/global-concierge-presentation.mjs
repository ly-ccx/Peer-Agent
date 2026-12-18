import { isDirectTurnApproval } from '../host-runtime/project-agent/approval-store.mjs';

const CREATE = 'local.project.concierge.create';
const EXTERNAL_CREATE = 'local.peer_control.global_bot_create';
const CREATION = new Set([CREATE, EXTERNAL_CREATE]);
const CAPABILITIES = new Map([
  ['list_project_bots', 'local.project.concierge.list'],
  ['inspect_project_bot', 'local.project.concierge.inspect'],
  ['create_project_bot', CREATE],
  ['peer_control_global_bot_create', EXTERNAL_CREATE],
]);
const TERMINAL = new Set(['approved', 'denied', 'cancelled', 'expired']);
const UUID_V4 = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;

/** The live challenge is supplied by Core. The ledger supplies durable, read-only
 * receipts and the original approval scope when the live challenge is gone. */
export function globalCreationCards(liveCards, ledger, workspaceId, conversationId) {
  const cards = new Map((liveCards ?? []).map(card => [card.cardId, card]));
  for (const row of ledger) {
    if (!isDirectTurnApproval(row) || !CREATION.has(row.capabilityId) || !TERMINAL.has(row.state)
      || row.workspaceId !== workspaceId || row.conversationId !== conversationId
      || !row.approvalId || !row.turnId || !row.toolCallId) continue;
    const cardId = `card:approval:${row.approvalId}`;
    cards.set(cardId, {
      cardId, kind: 'approval', content: row.capabilityId, resolvedState: 'resolved', resolution: { state: row.state }, actions: [],
      approvalReview: JSON.stringify({ approvalScope: row.approvalScope }),
      refs: { approvalId: row.approvalId, capabilityId: row.capabilityId, conversationId, turnId: row.turnId,
        toolCallId: row.toolCallId, decisionReason: row.decisionReason },
    });
  }
  return [...cards.values()];
}

/** Called on a scoped Core process read. Neither reply text nor the tool's
 * input parameters can supply a destination workspace. */
export function globalConciergeSteps(messages, messageId) {
  const reply = messages?.find(message => message.id === messageId && message.kind === 'agent_reply');
  if (!reply?.turnId) return undefined;
  const turn = messages.find(message => message.id === reply.turnId && message.kind === 'agent_turn');
  if (!Array.isArray(turn?.rounds)) return undefined;
  const seen = new Set();
  return turn.rounds.flatMap(round => (round.toolCalls ?? []).flatMap(call => {
    const capability = CAPABILITIES.get(call.name);
    if (!capability || call.capabilityId !== capability || !call.toolCallId || seen.has(call.toolCallId) || !call.result) return [];
    seen.add(call.toolCallId);
    const output = call.result;
    const admitted = call.effectStatus === 'success';
    const alreadyBound = admitted && output.ok === false && output.code === 'ALREADY_BOUND';
    const status = ['denied', 'cancelled'].includes(call.effectStatus) ? 'skipped'
      : admitted && (output.ok === true || alreadyBound) ? 'succeeded' : 'failed';
    const durationMs = call.endedAtMs - call.startedAtMs;
    const evidenceRef = typeof call.evidenceRef === 'string' && call.evidenceRef ? call.evidenceRef : undefined;
    const destination = CREATION.has(capability) && evidenceRef && status === 'succeeded'
      && UUID_V4.test(output.workspaceId) && typeof output.displayName === 'string' && output.displayName.trim()
      ? { workspaceId: output.workspaceId, displayName: output.displayName, alreadyBound } : undefined;
    return [{
      toolCallId: call.toolCallId, tool: call.name, action: 'run_tool', status,
      ...(Number.isSafeInteger(durationMs) && durationMs >= 0 ? { durationMs } : {}),
      ...(evidenceRef ? { evidenceRef } : {}),
      ...(destination ? { destination } : {}),
    }];
  }));
}
