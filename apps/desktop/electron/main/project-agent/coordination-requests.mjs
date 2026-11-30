const workspaceOrInputId = /^[A-Za-z0-9][A-Za-z0-9_.:-]{0,127}$/;

function recordWithKeys(value, allowed) {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
    && Object.keys(value).every(key => allowed.includes(key));
}

function boundedString(value, max) {
  // Each Unicode scalar occupies at most two UTF-16 code units.
  return typeof value === 'string' && value.length <= 2 * max
    && value.trim().length > 0 && [...value.trim()].length <= max;
}

function positiveRevision(value) {
  return Number.isSafeInteger(value) && value >= 1;
}

export function parseCoordinationLogQuery(value) {
  if (!recordWithKeys(value, ['workspaceId', 'sessionId', 'matterId', 'followUpEpoch', 'limit', 'beforeCursor'])) return null;
  const { workspaceId, sessionId, matterId, followUpEpoch, limit, beforeCursor } = value;
  if (typeof workspaceId !== 'string' || !workspaceOrInputId.test(workspaceId)) return null;
  if (limit !== undefined && (!positiveRevision(limit) || limit > 50)) return null;
  if (beforeCursor !== undefined && (typeof beforeCursor !== 'string' || !beforeCursor || beforeCursor.length > 400)) return null;
  const paging = {
    ...(limit !== undefined ? { limit } : {}),
    ...(beforeCursor !== undefined ? { beforeCursor } : {}),
  };
  if (sessionId === undefined && followUpEpoch === undefined && boundedString(matterId, 200)) {
    return { workspaceId, matterId, ...paging };
  }
  if (matterId === undefined && boundedString(sessionId, 200)
    && (followUpEpoch === undefined || (Number.isSafeInteger(followUpEpoch) && followUpEpoch >= 0))) {
    return { workspaceId, sessionId, ...(followUpEpoch !== undefined ? { followUpEpoch } : {}), ...paging };
  }
  return null;
}

export function parseCoordinationDecision(value) {
  if (!recordWithKeys(value, ['workspaceId', 'requestId', 'expectedRevision', 'inputId', 'actionKind', 'chosenOptionId', 'freeText'])) return null;
  const { workspaceId, requestId, expectedRevision, inputId, actionKind, chosenOptionId, freeText } = value;
  if (typeof workspaceId !== 'string' || !workspaceOrInputId.test(workspaceId)
    || typeof inputId !== 'string' || !workspaceOrInputId.test(inputId)
    || !boundedString(requestId, 200) || !positiveRevision(expectedRevision)) return null;
  const base = { workspaceId, requestId, expectedRevision, inputId, actorRef: 'user:desktop' };
  if (actionKind === 'cancel' && chosenOptionId === undefined && freeText === undefined) return { ...base, actionKind };
  if (actionKind !== 'answer') return null;
  if (freeText === undefined && boundedString(chosenOptionId, 200)) return { ...base, actionKind, chosenOptionId };
  if (chosenOptionId === undefined && boundedString(freeText, 8000)) return { ...base, actionKind, freeText };
  return null;
}
