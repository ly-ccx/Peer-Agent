const scope = ['workspaceId', 'botId', 'logicalConversationId'];
const text = x => typeof x === 'string' && x.trim().length > 0 && x.length <= 4096 && !x.includes('\0');
const integer = x => Number.isSafeInteger(x) && x >= 0;
const optional = (x, check) => x === undefined || check(x);

export function validProjectionRequest(method, p) {
  if (!p || !scope.every(k => text(p[k])) || !/^[a-zA-Z0-9_.:-]+$/.test(p.workspaceId) || p.workspaceId.includes('..')) return false;
  const only = (...fields) => Object.keys(p).every(k => scope.includes(k) || fields.includes(k));
  const page = max => optional(p.cursor, text) && integer(p.limit) && p.limit >= 1 && p.limit <= max;
  switch (method) {
    case 'readProjectionV1':
      return only('cursor', 'afterSeq', 'limit', 'locale') && page(512)
        && optional(p.afterSeq, integer) && ['zh', 'en'].includes(p.locale);
    case 'resolveLegacyDeepLink':
      return only('sourceConversationId', 'messageId', 'originalOrdinal') && text(p.sourceConversationId)
        && text(p.messageId) && optional(p.originalOrdinal, integer);
    case 'readArchivedMatter':
      return only('matterId', 'messageId', 'cursor', 'limit') && text(p.matterId) && optional(p.messageId, text)
        && optional(p.cursor, x => text(x) && /^\d+$/.test(x)) && (p.limit === undefined || page(200));
    case 'retryAttempt':
    case 'reopenFinalization':
    case 'reconcileEffectUnknown':
    case 'answerDecisionGate':
      return only('operationId', 'actionId', 'expectedVersion', 'answers') && text(p.operationId)
        && Buffer.byteLength(p.operationId) <= 256 && text(p.actionId) && integer(p.expectedVersion)
        && p.expectedVersion > 0 && (method === 'answerDecisionGate' ? Array.isArray(p.answers) && p.answers.length > 0 : !('answers' in p));
    default: return false;
  }
}

export function projectionError(error) {
  if (error?.causeCode === 'BINDING_INVALID') return {ok: false, code: 'BINDING_INVALID'};
  const {code, userVersion} = error?.data ?? {};
  if (code === 'offline_cutover_required' && integer(userVersion)) return {ok: false, code, userVersion};
  const known = ['HistoricalSourceUnavailable', 'QuarantinedUnknown', 'PermissionDenied', 'VERSION_CONFLICT', 'UPGRADE_REQUIRED'];
  return {ok: false, code: known.includes(code) ? code : 'UNAVAILABLE'};
}
