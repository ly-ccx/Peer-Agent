import { toolResultEvidencePreview } from './project-agent/tool-result-evidence-preview.mjs';

/** Adapt the actual Node Provider's grant to the shared retained-message shape. */
export function ordinaryToolGrant(call, grant) {
  if (grant?.capabilityId !== call.capabilityId
    || grant.toolCallId !== undefined && grant.toolCallId !== call.toolCallId
    || !['allow', 'deny'].includes(grant.decision)) throw new Error('conversation_execution_invalid');
  const granted = grant.decision === 'allow';
  return JSON.parse(JSON.stringify({
    ...grant, toolCallId: call.toolCallId, granted, decidedAt: grant.grantedAt,
    scope: call.capabilityId, duration: granted ? 'once' : 'denied',
  }));
}

/** Publish only the Host's actual tool observation, then settle against durable Evidence. */
export function commitOrdinaryToolOutcome({ prepared, execution, completedAt }) {
  const { permissionGrant, ...observed } = execution.result;
  const grant = ordinaryToolGrant(observed, permissionGrant);
  const bodyPreview = toolResultEvidencePreview(execution);
  const result = JSON.parse(JSON.stringify({
    ...observed, status: observed.status === 'completed' ? 'success' : observed.status, completedAt,
    ...(observed.evidence ? { evidence: { ...observed.evidence, permissionGrantId: grant.grantId,
      ...(bodyPreview ? { bodyPreview } : {}) } } : {}),
  }));
  prepared.publishResult(result, grant);
  prepared.settle();
}
