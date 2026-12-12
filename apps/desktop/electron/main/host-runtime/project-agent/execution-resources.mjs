import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, statSync, lstatSync, readdirSync, readFileSync, chmodSync } from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from '../sqlite/connection.mjs';
import { executionIdentity, sameExecution } from './session-control-kernel.mjs';
import { sessionFactsFromPlan } from './session-facts.mjs';
import { workBudgetBinding } from './work-budget.mjs';
import { directoryResource, fileResource } from './execution-scopes.mjs';

const digest = value => createHash('sha256').update(JSON.stringify(value)).digest('hex');
const ended = new Set(['completed', 'failed', 'cancelled']);
export function unsettledExecution(plan) {
  const origin = plan?.delegationOrigin;
  const binding = workBudgetBinding(origin?.workspaceId);
  const work = typeof origin?.workId === 'string' && origin.workId ? binding?.store.readWork?.(origin.workId) : undefined;
  const relevant = row => !row.planId || row.planId === plan.planId;
  const rows = [...(work?.budget?.uncertainDispatches || []).filter(relevant),
    ...Object.entries(work?.budget?.attempts || {}).filter(([attemptId, attempt]) => relevant(attempt)
      && !(attempt.role === 'project_agent' && !attempt.planId && binding?.activeAttempts.has(attemptId)))
      .flatMap(([, attempt]) => attempt.pendingTools || [])];
  return [...new Set([...rows.map(row => row.toolCallId).filter(Boolean), ...(!work ? origin?.cancellation?.evidenceCalls || [] : [])])];
}
/** Cancellation completion outranks a superseded takeover, but never actual execution. */
export function executionProtection(plan) {
  const origin = plan?.delegationOrigin;
  if (!origin) return 'released';
  // A host-receipted closure ends this execution even after a ledger rebuild
  // restores protection from the plan mirror.
  if (origin.executionClaimClosure && sameExecution(origin.executionClaimClosure.execution, executionIdentity(plan))) return 'released';
  if (sessionFactsFromPlan(plan).executionOwnership === 'live') return 'active';
  const control = workBudgetBinding(origin.workspaceId)?.store.readSessionControl?.(origin.sessionId) || origin.executionControl;
  if (control && sameExecution(control.expectedExecution, executionIdentity(plan))) {
    if (control.phase !== 'settled') return control.phase === 'reconciling' ? 'reconciling' : 'draining';
    if (control.stopReceipt) return unsettledExecution(plan).length ? 'reconciling' : 'released';
  }
  if (origin.cancellation?.phase === 'completed') return unsettledExecution(plan).length
    || sessionFactsFromPlan(plan).executionOwnership !== 'ended' ? 'reconciling' : 'released';
  if (origin.cancellation) return origin.cancellation.phase === 'awaiting_outcome' ? 'reconciling' : 'draining';
  if (origin.takeover?.phase === 'stopping') return 'draining';
  if (origin.executionControl && origin.executionControl.phase !== 'settled') return 'draining';
  if (origin.phase === 'running') return ended.has(plan.status) && ['completed', 'failed', 'cancelled', 'stopped'].includes(plan.runner?.status)
    ? unsettledExecution(plan).length ? 'reconciling' : 'released' : 'active';
  if (unsettledExecution(plan).length) return 'reconciling';
  return 'released';
}
export function executionResource(plan, { allowMissing = false } = {}) {
  if (plan.delegationOrigin?.readOnly === true) return null;
  const directory = plan.deliveryBinding?.executionIsolation === 'worktree' && plan.deliveryBinding.worktreePath
    || plan.targetWorkspacePath || plan.deliveryBinding?.targetWorkspacePath || plan.originWorkspacePath;
  if (!directory) throw new Error('execution_resource_scope_unknown');
  return directoryResource(directory, { allowMissing });
}
function resourceSet(plan, scopes = []) {
  if (!Array.isArray(scopes) || scopes.length > 32 || scopes.some(scope => scope?.kind !== 'directory' && scope?.kind !== 'file')) throw new Error('execution_resource_scope_unknown');
  const resources = [executionResource(plan), ...scopes.map(scope => scope.kind === 'file' ? fileResource(scope.path, { allowMissing: true }) : directoryResource(scope.path))].filter(Boolean);
  return [...new Map(resources.map(resource => [resource.resourceRef, resource])).values()].sort((a, b) => a.resourceRef.localeCompare(b.resourceRef));
}
/** Kind-aware overlap: directories nest by prefix, files collide only with themselves or their containing directory. */
const conflicts = (a, b) => {
  const parse = ref => typeof ref === 'string' && ref.startsWith('directory:')
    ? { kind: 'directory', path: ref.slice('directory:'.length) }
    : typeof ref === 'string' && ref.startsWith('file:') ? { kind: 'file', path: ref.slice('file:'.length) } : null;
  const first = parse(a), second = parse(b);
  if (!first || !second) return a === b;
  if (first.kind === 'directory' && second.kind === 'directory') {
    return first.path === second.path || first.path.startsWith(second.path.endsWith(path.sep) ? second.path : `${second.path}${path.sep}`)
      || second.path.startsWith(first.path.endsWith(path.sep) ? first.path : `${first.path}${path.sep}`);
  }
  if (first.kind === 'file' && second.kind === 'file') return first.path === second.path;
  const file = first.kind === 'file' ? first : second, directory = first.kind === 'file' ? second : first;
  return file.path === directory.path || file.path.startsWith(directory.path.endsWith(path.sep) ? directory.path : `${directory.path}${path.sep}`);
};
function claimScope(claim) {
  if (typeof claim.resourceRef !== 'string') return undefined;
  if (claim.resourceRef.startsWith('directory:')) return { kind: 'directory', path: claim.resourceRef.slice('directory:'.length) };
  if (claim.resourceRef.startsWith('file:')) return { kind: 'file', path: claim.resourceRef.slice('file:'.length) };
  return undefined;
}
/** ADR 127 §5.7: narrow only when every unknown dispatch declared exactly one file scope inside the primary directory. */
function scopedNarrowing(plan, unknown) {
  const origin = plan?.delegationOrigin;
  const binding = origin?.workspaceId ? workBudgetBinding(origin.workspaceId) : null;
  let work = null;
  if (binding && typeof origin.workId === 'string' && origin.workId) {
    try { work = typeof binding.store.readWork === 'function' ? binding.store.readWork(origin.workId)
      : binding.store.read().works[origin.workId]; } catch { work = null; }
  }
  const budget = work?.budget;
  if (!budget) return null;
  const rowsById = new Map([...(budget.uncertainDispatches || []), ...Object.values(budget.attempts || {})
    .flatMap(attempt => attempt.pendingTools || [])].filter(row => row?.toolCallId).map(row => [row.toolCallId, row]));
  const files = new Map();
  for (const id of unknown) {
    const scopes = rowsById.get(id)?.declaredScopes;
    if (!Array.isArray(scopes) || scopes.length !== 1 || scopes[0]?.kind !== 'file'
      || typeof scopes[0].path !== 'string' || !path.isAbsolute(scopes[0].path)) return null;
    const ids = files.get(scopes[0].path) || []; ids.push(id); files.set(scopes[0].path, ids);
  }
  let primary = null;
  try { primary = executionResource(plan, { allowMissing: true }); } catch { return null; }
  if (!primary) return null;
  let resolved;
  try {
    resolved = [...files.entries()].map(([file, ids]) => ({ resource: fileResource(file, { allowMissing: true }), ids: [...new Set(ids)].sort() }));
  } catch { return null; }
  if (!resolved.every(entry => conflicts(entry.resource.resourceRef, primary.resourceRef))) return null;
  return { primary, files: resolved };
}

/** Device-local arbitration. A project lease alone cannot serialize directory aliases across projects. */
export function createExecutionResources({ rootDir, now = () => new Date().toISOString() } = {}) {
  let db, fileIdentity;
  const file = rootDir ? path.join(rootDir, 'execution-resources.sqlite') : ':memory:';
  function open() {
    if (db) {
      if (rootDir && (!existsSync(file) || statSync(file).ino !== fileIdentity)) throw new Error('execution_resource_store_changed');
      if (db.prepare('PRAGMA user_version').get().user_version > 3) throw new Error('execution_resource_schema_unsupported');
      return db;
    }
    if (rootDir) { mkdirSync(rootDir, { recursive: true }); if (existsSync(file) && lstatSync(file).isSymbolicLink()) throw new Error('execution_resource_store_invalid'); }
    if (rootDir && !existsSync(file)) for (const name of readdirSync(rootDir)) {
      const manifest = path.join(rootDir, name, 'coordination-v2', 'manifest.json');
      if (existsSync(manifest)) {
        const version = JSON.parse(readFileSync(manifest, 'utf8')).minimumWriterVersion;
        // Independent intent format 8 predates the resource ledger.
        if (version === 7 || version >= 9) throw new Error('execution_resource_store_missing');
      }
    }
    const connection = new DatabaseSync(file);
    if (rootDir) chmodSync(file, 0o600);
    try {
      connection.exec('PRAGMA busy_timeout=100; PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;');
      const version = connection.prepare('PRAGMA user_version').get().user_version;
      if (version > 3) throw new Error('execution_resource_schema_unsupported');
      connection.exec('CREATE TABLE IF NOT EXISTS claims (id TEXT PRIMARY KEY, planId TEXT NOT NULL, sessionId TEXT NOT NULL, workspaceId TEXT NOT NULL, resource TEXT NOT NULL, epoch TEXT NOT NULL, state TEXT NOT NULL, revision INTEGER NOT NULL, value TEXT NOT NULL);'
        + 'CREATE INDEX IF NOT EXISTS claims_resource ON claims(resource,state);'
        + 'CREATE TABLE IF NOT EXISTS receipts (id TEXT PRIMARY KEY,value TEXT NOT NULL);'
        + 'CREATE TABLE IF NOT EXISTS requirements (planId TEXT PRIMARY KEY,value TEXT NOT NULL);'
        + 'CREATE TABLE IF NOT EXISTS closures (id TEXT PRIMARY KEY, planId TEXT NOT NULL, sessionId TEXT NOT NULL, epoch TEXT NOT NULL, resource TEXT NOT NULL, value TEXT NOT NULL);'
        + 'CREATE INDEX IF NOT EXISTS closures_execution ON closures(planId,sessionId,epoch);'
        + 'CREATE TABLE IF NOT EXISTS retained_unknowns (id TEXT PRIMARY KEY, value TEXT NOT NULL);'
        + 'CREATE TABLE IF NOT EXISTS resource_events (revision INTEGER PRIMARY KEY AUTOINCREMENT,resource TEXT NOT NULL,operationId TEXT NOT NULL);'
        // ADR 127 UO-01: unknown-outcome reconciliation evidence and resolution receipts.
        // Writers arrive with UO-03/UO-04; a schema-3 file must stay unreadable to older hosts.
        + 'CREATE TABLE IF NOT EXISTS reconciliation_evidence (id TEXT PRIMARY KEY, claimId TEXT NOT NULL, value TEXT NOT NULL);'
        + 'CREATE INDEX IF NOT EXISTS reconciliation_evidence_claim ON reconciliation_evidence(claimId);'
        + 'CREATE TABLE IF NOT EXISTS resolutions (id TEXT PRIMARY KEY, claimId TEXT NOT NULL, value TEXT NOT NULL);'
        + 'CREATE INDEX IF NOT EXISTS resolutions_claim ON resolutions(claimId);');
      if (version < 3) connection.exec('PRAGMA user_version=3;');
      db = connection; if (rootDir) fileIdentity = statSync(file).ino;
      return db;
    } catch (error) { connection.close(); throw error; }
  }
  function transaction(run) {
    const connection = open(); connection.exec('BEGIN IMMEDIATE');
    try {
      if (connection.prepare('PRAGMA user_version').get().user_version > 3) throw new Error('execution_resource_schema_unsupported');
      const result = run(connection); connection.exec('COMMIT'); return result;
    }
    catch (error) { connection.exec('ROLLBACK'); throw error; }
  }
  const rows = connection => connection.prepare("SELECT value FROM claims WHERE state!='released'").all().map(row => JSON.parse(row.value));
  function closed(connection, plan) {
    const execution = executionIdentity(plan);
    return connection.prepare('SELECT value FROM closures WHERE planId=? AND sessionId=? AND epoch=?')
      .all(execution.planId, execution.sessionId, execution.executionEpoch)
      .some(row => sameExecution(JSON.parse(row.value).execution, execution));
  }
  function put(connection, claim) {
    connection.prepare('INSERT OR REPLACE INTO claims VALUES (?,?,?,?,?,?,?,?,?)').run(claim.claimId, claim.execution.planId,
      claim.execution.sessionId, claim.workspaceId, claim.resourceRef, claim.execution.executionEpoch, claim.state, claim.revision, JSON.stringify(claim));
  }
  function owned(plan, resource, hostEpoch) {
    const execution = executionIdentity(plan);
    return { claimId: `claim-${digest([resource.resourceRef, execution])}`, ...resource, execution, workspaceId: plan.delegationOrigin.workspaceId,
      hostEpoch, title: plan.title || '', state: 'reserved', revision: 1, evidenceCalls: [], updatedAt: now() };
  }
  function blocker(claim) {
    return ['draining', 'reconciling'].includes(claim.state)
      ? { kind: 'protection', nextAction: claim.evidenceCalls.length ? 'reconcile_execution_outcome' : 'confirm_execution_stopped', code: claim.evidenceCalls.length ? 'execution_outcome_unknown' : 'execution_stop_unconfirmed',
        resourceRef: claim.resourceRef, claimId: claim.claimId, sessionId: claim.execution.sessionId, operationId: claim.operationId, evidenceCalls: claim.evidenceCalls,
        closeClaimAvailable: !Object.values(claim.handles || {}).some(handle => handle.state !== 'ended'), scope: claim.scope || claimScope(claim) }
      : { kind: 'owner', code: 'resource_busy', resourceRef: claim.resourceRef, claimId: claim.claimId,
        sessionId: claim.execution.sessionId, title: claim.title };
  }
  function requiredScopes(connection, plan) {
    const row = connection.prepare('SELECT value FROM requirements WHERE planId=?').get(plan.planId), request = row && JSON.parse(row.value);
    return request && sameExecution(request.execution, executionIdentity(plan)) ? request.scopes : [];
  }
  function inspect(plan, connection = open(), hostEpoch, scopes = []) {
    if (plan.delegationOrigin?.readOnly === true) return { allowed: true };
    const execution = executionIdentity(plan), current = rows(connection);
    const requested = [...new Map([...requiredScopes(connection, plan), ...scopes].map(scope => [scope?.path ?? scope?.ref, scope])).values()];
    // ADR 127 §5.7: a protection-state file claim holds its file, not the whole directory.
    // Plan admission (no scopes) and file-granular dispatches pass it; directory-scoped
    // dispatches (shell) stay strict because their effects are not bounded to files.
    const relaxFileClaims = requested.length === 0 || requested.some(scope => scope?.kind === 'file');
    let primary = null;
    try { primary = executionResource(plan, { allowMissing: true })?.resourceRef || null; } catch { primary = null; }
    for (const resource of resourceSet(plan, requested)) for (const claim of current) {
      if (!conflicts(claim.resourceRef, resource.resourceRef)) continue;
      if (sameExecution(claim.execution, execution) && hostEpoch && claim.hostEpoch !== hostEpoch) return { allowed: false,
        blocker: { kind: 'recovery', code: 'execution_resource_owner_changed', resourceRef: resource.resourceRef } };
      if (sameExecution(claim.execution, execution) && !['draining', 'reconciling'].includes(claim.state)
        && (claim.resourceRef !== resource.resourceRef || claim.identity === resource.identity)) continue;
      if (relaxFileClaims && primary && resource.resourceRef === primary
        && ['draining', 'reconciling'].includes(claim.state) && claim.resourceRef.startsWith('file:')) continue;
      return { allowed: false, blocker: blocker(claim) };
    }
    return { allowed: true };
  }
  return {
    /** A user checkout shares the admission ledger with both runner hosts. It has no GoalPlan.
     * Hold the writer transaction only while the owned external command is running.
     * WAL readers can keep observing existing claims. No synthetic claim survives a crash.
     */
    async withUserDirectoryMutation(paths, run) {
      let connection;
      try {
        const targets = paths.map(directory => directoryResource(directory));
        open(); // Check the ledger identity and initialize through the normal schema gate.
        connection = rootDir ? new DatabaseSync(file) : open();
        connection.exec('PRAGMA busy_timeout=100; BEGIN IMMEDIATE;');
        try {
          if (rows(connection).some(claim => targets.some(target => conflicts(claim.resourceRef, target.resourceRef)))) {
            return { ok: false, code: 'repository_busy' };
          }
          return await run();
        } finally {
          connection.exec('ROLLBACK');
        }
      } catch (error) {
        // The command supplies its own structured outcome. A failing ledger blocks writes.
        return { ok: false, code: error?.errcode === 5 || error?.errcode === 6 ? 'repository_busy' : 'resource_unavailable' };
      } finally {
        if (rootDir) connection?.close();
      }
    },
    inspect: (plan, hostEpoch) => inspect(plan, open(), hostEpoch),
    reserve(plan, hostEpoch, scopes = [], { recordConflict = false } = {}) {
      if (plan.delegationOrigin?.readOnly === true) return { allowed: true };
      if (!hostEpoch) return { allowed: false, blocker: { kind: 'recovery', code: 'execution_resource_owner_unknown' } };
      return transaction(connection => {
        const required = [...new Map([...requiredScopes(connection, plan), ...scopes].map(scope => [scope.path, scope])).values()];
        const decision = inspect(plan, connection, hostEpoch, required);
        if (!decision.allowed) {
          if (recordConflict) {
            resourceSet(plan, required); // Validate the complete host-derived set before retaining it.
            connection.prepare('INSERT OR REPLACE INTO requirements VALUES (?,?)').run(plan.planId,
              JSON.stringify({ execution: executionIdentity(plan), scopes: required }));
          }
          return decision;
        }
        const claims = [];
        for (const resource of resourceSet(plan, required)) {
          const claim = owned(plan, resource, hostEpoch), old = connection.prepare('SELECT value FROM claims WHERE id=?').get(claim.claimId);
          if (old) {
            const previous = JSON.parse(old.value);
            // A closure ends this exact execution. A new epoch has a different claim id.
            if (previous.closureId) throw new Error('execution_resource_claim_closed');
            if (previous.state !== 'released') { claims.push(previous); continue; }
            claim.revision = previous.revision + 1;
          }
          put(connection, claim); claims.push(claim);
        }
        return { allowed: true, claim: claims[0], claims };
      });
    },
    rebindRequirements(from, to, receiptId) {
      return transaction(connection => {
        const row = connection.prepare('SELECT value FROM requirements WHERE planId=?').get(from.planId);
        if (!row) return;
        const request = JSON.parse(row.value);
        if (sameExecution(request.execution, to)) return;
        const recorded = connection.prepare('SELECT value FROM receipts WHERE id=?').get(`resource-settlement:${receiptId}`);
        if (from.planId !== to.planId || from.sessionId !== to.sessionId || !sameExecution(request.execution, from)
          || !recorded || !sameExecution(JSON.parse(recorded.value).execution, from)) throw new Error('execution_resource_receipt_invalid');
        connection.prepare('UPDATE requirements SET value=? WHERE planId=?').run(JSON.stringify({ ...request, execution: to }), from.planId);
      });
    },
    activate(plan, hostEpoch) {
      if (plan.delegationOrigin?.readOnly === true) return true;
      return transaction(connection => {
        const execution = executionIdentity(plan);
        const claims = rows(connection).filter(row => sameExecution(row.execution, execution)), primary = executionResource(plan);
        const currentIdentity = claim => {
          const scope = claimScope(claim);
          if (!scope) throw new Error('execution_resource_scope_unknown');
          return scope.kind === 'file' ? fileResource(scope.path, { allowMissing: true }).identity : directoryResource(scope.path).identity;
        };
        if (!claims.some(claim => claim.resourceRef === primary.resourceRef) || claims.some(claim => claim.hostEpoch !== hostEpoch
          || !['reserved', 'active'].includes(claim.state) || currentIdentity(claim) !== claim.identity)) return false;
        for (const claim of claims) if (claim.state !== 'active') put(connection, { ...claim, state: 'active', revision: claim.revision + 1, updatedAt: now() });
        return true;
      });
    },
    protect(plan, { hostEpoch, operationId, state = 'draining', evidenceCalls = [] } = {}) {
      if (plan.delegationOrigin?.readOnly === true) return;
      return transaction(connection => {
        // A user-authorized closure is an end state. Reconcilers and late barriers
        // must not recreate the same execution claim from stale plan mirrors.
        if (closed(connection, plan)) return;
        const resource = executionResource(plan, { allowMissing: true }), next = owned(plan, resource, hostEpoch);
        const claims = rows(connection).filter(row => sameExecution(row.execution, next.execution));
        if (!claims.some(claim => claim.claimId === next.claimId)) {
          const previous = connection.prepare('SELECT value FROM claims WHERE id=?').get(next.claimId);
          claims.push(previous ? JSON.parse(previous.value) : next);
        }
        for (const old of claims) {
          if (old.state === state && old.operationId === operationId && JSON.stringify(old.evidenceCalls) === JSON.stringify(evidenceCalls)) continue;
          put(connection, { ...old, state, operationId, evidenceCalls: [...new Set([...(old.evidenceCalls || []), ...evidenceCalls])],
            revision: old.revision + 1, updatedAt: now() });
        }
      });
    },
    settle(plan, receipt, hostEpoch) {
      if (plan.delegationOrigin?.readOnly === true) return;
      if (!Array.isArray(receipt?.resourceClaims) || !receipt?.receiptId || !receipt.operationId || receipt.scope !== 'managed_execution' || !Array.isArray(receipt.unknownCalls) || !sameExecution(receipt.execution, executionIdentity(plan)) || !receipt.admissionClosed || !receipt.runnerIdle || !receipt.schedulerIdle) throw new Error('execution_resource_receipt_invalid');
      return transaction(connection => {
        const id = `resource-settlement:${receipt.receiptId}`, previous = connection.prepare('SELECT value FROM receipts WHERE id=?').get(id);
        if (previous) {
          const recorded = JSON.parse(previous.value);
          if (recorded.requestDigest !== digest(receipt)) throw new Error('execution_resource_receipt_conflict');
          return recorded;
        }
        const current = rows(connection);
        const claims = receipt.resourceClaims.flatMap(ref => {
          const claim = current.find(row => row.claimId === ref.claimId);
          if (!claim) return [];
          if (!sameExecution(claim.execution, receipt.execution) || claim.revision !== ref.revision) throw new Error('execution_resource_receipt_stale');
          return [claim];
        });
        const unknown = [...new Set(receipt.unknownCalls || [])];
        // ADR 127 §5.7: fully declared file unknowns protect those files, not the whole directory.
        const narrowing = unknown.length ? scopedNarrowing(plan, unknown) : null;
        // An open handle can stay recorded only as an unknown outcome. It is never marked ended here,
        // and a receipt that omits its tool id still cannot release or settle the claim.
        const open = claims.flatMap(claim => Object.values(claim.handles || {}).filter(handle => handle.state !== 'ended'));
        if (open.some(handle => typeof handle.toolCallId !== 'string' || !unknown.includes(handle.toolCallId))) throw new Error('execution_stop_unconfirmed');
        for (const claim of claims) {
          // The caller rechecks the current project writer. The matching durable stop
          // receipt, rather than the expired host's PID, authorizes an ownership handoff.
          if (unknown.length && claim.state === 'reconciling' && claim.operationId === receipt.operationId
            && JSON.stringify(claim.evidenceCalls) === JSON.stringify(unknown)) continue;
          if (narrowing && claim.resourceRef === narrowing.primary.resourceRef) {
            put(connection, { ...claim, state: 'released', revision: claim.revision + 1,
              releaseProof: 'scope_narrowed', releasedAt: now(), updatedAt: now() });
            connection.prepare('INSERT INTO resource_events(resource,operationId) VALUES (?,?)').run(claim.resourceRef, `scope-narrow:${receipt.operationId}`);
            for (const entry of narrowing.files) {
              const claimId = `claim-${digest([entry.resource.resourceRef, claim.execution])}`;
              const existing = connection.prepare('SELECT value FROM claims WHERE id=?').get(claimId);
              const previous = existing ? JSON.parse(existing.value) : null;
              if (previous?.closureId) continue;
              put(connection, { claimId, ...entry.resource, execution: claim.execution, workspaceId: claim.workspaceId,
                hostEpoch: claim.hostEpoch, title: claim.title, state: 'reconciling',
                revision: previous ? previous.revision + 1 : 1,
                evidenceCalls: [...new Set([...(previous?.evidenceCalls || []), ...entry.ids])],
                operationId: receipt.operationId, scope: { kind: 'file', path: entry.resource.resourceRef.slice('file:'.length) },
                updatedAt: now() });
              connection.prepare('INSERT INTO resource_events(resource,operationId) VALUES (?,?)').run(entry.resource.resourceRef, receipt.operationId);
            }
            continue;
          }
          put(connection, { ...claim, state: unknown.length ? 'reconciling' : 'released', evidenceCalls: unknown,
            operationId: receipt.operationId, revision: claim.revision + 1, updatedAt: now() });
          connection.prepare('INSERT INTO resource_events(resource,operationId) VALUES (?,?)').run(claim.resourceRef, receipt.operationId);
        }
        const result = { receiptId: receipt.receiptId, requestDigest: digest(receipt), execution: receipt.execution, updatedAt: now() };
        connection.prepare('INSERT INTO receipts VALUES (?,?)').run(id, JSON.stringify(result)); return result;
      });
    },
    /** A user-authorized end to one claim. Unknown calls stay as evidence and are never replayed. */
    closeClaim(plan, { claimId, claimRevision, authorityRef, unknownCalls = [], proof = 'legacy_user_confirmed', at = now(), resolution = null } = {}) {
      if (plan.delegationOrigin?.readOnly === true) throw new Error('execution_resource_read_only');
      if (typeof claimId !== 'string' || !claimId || !Number.isSafeInteger(claimRevision) || claimRevision < 1
        || typeof authorityRef !== 'string' || !authorityRef
        || !['verified_dead', 'legacy_user_confirmed'].includes(proof)
        || !Array.isArray(unknownCalls)) throw new Error('execution_resource_closure_invalid');
      // ADR 127 §5.6: a delegated closure must carry its evidence digest and policy reference.
      if (resolution !== null && resolution !== undefined) {
        if (!resolution || typeof resolution !== 'object'
          || !['user_confirmed', 'bot_verified'].includes(resolution.tier)
          || !['no_effect_observed', 'effect_observed'].includes(resolution.verdict)
          || typeof resolution.evidenceDigest !== 'string' || !resolution.evidenceDigest
          || resolution.policyRef !== undefined && typeof resolution.policyRef !== 'string') throw new Error('execution_resource_closure_invalid');
        // A delegated closure draws its authority from a saved policy; both references are mandatory.
        if (resolution.tier === 'bot_verified' && (typeof resolution.policyRef !== 'string' || !resolution.policyRef)) throw new Error('execution_resource_closure_invalid');
      }
      return transaction(connection => {
        const row = connection.prepare('SELECT value FROM claims WHERE id=?').get(claimId);
        if (!row) throw new Error('execution_resource_claim_missing');
        const claim = JSON.parse(row.value);
        if (!sameExecution(claim.execution, executionIdentity(plan))) throw new Error('execution_resource_claim_scope');
        const unknown = [...new Set(unknownCalls)].sort();
        const evidence = [...new Set(claim.evidenceCalls || [])].sort();
        // Replaying the same authorized closure is idempotent even after release.
        const closureId = `closure-${digest([claimId, claimRevision, authorityRef, unknown])}`;
        const previous = connection.prepare('SELECT value FROM closures WHERE id=?').get(closureId);
        if (previous) return JSON.parse(previous.value);
        if (!['draining', 'reconciling'].includes(claim.state)) throw new Error('execution_resource_claim_active');
        if (claim.revision !== claimRevision) throw new Error('execution_resource_closure_stale');
        if (Object.values(claim.handles || {}).some(handle => handle.state !== 'ended')) throw new Error('execution_stop_unconfirmed');
        if (JSON.stringify(unknown) !== JSON.stringify(evidence)) throw new Error('execution_resource_closure_unknown_mismatch');
        let resolutionRecord = null;
        if (resolution) {
          const resolutionId = `resolution-${digest([claim.claimId, claim.revision, resolution.evidenceDigest, authorityRef])}`;
          resolutionRecord = { resolutionId, claimId: claim.claimId, claimRevision: claim.revision, execution: claim.execution,
            scope: claim.scope || claimScope(claim), verdict: resolution.verdict, evidenceDigest: resolution.evidenceDigest,
            tier: resolution.tier, ...(resolution.policyRef ? { policyRef: resolution.policyRef } : {}),
            authorityRef, unknownCalls: unknown, at };
        }
        const receipt = { closureId, claimId: claim.claimId, claimRevision: claim.revision, execution: claim.execution,
          resourceRef: claim.resourceRef, unknownCalls: unknown, authorityRef, proof, scope: 'managed_execution',
          ...(resolutionRecord ? { resolution: { resolutionId: resolutionRecord.resolutionId, tier: resolutionRecord.tier,
            verdict: resolutionRecord.verdict, evidenceDigest: resolutionRecord.evidenceDigest,
            ...(resolutionRecord.policyRef ? { policyRef: resolutionRecord.policyRef } : {}) } } : {}), at };
        const released = { ...claim, state: 'released', revision: claim.revision + 1, closureId,
          releasedUnknownCalls: unknown, releaseAuthorityRef: authorityRef, releaseProof: proof, releasedAt: at, updatedAt: at };
        connection.prepare("UPDATE claims SET state='released', revision=?, value=? WHERE id=?").run(released.revision, JSON.stringify(released), claim.claimId);
        connection.prepare('INSERT INTO closures VALUES (?,?,?,?,?,?)').run(closureId, claim.execution.planId, claim.execution.sessionId,
          claim.execution.executionEpoch, claim.resourceRef, JSON.stringify(receipt));
        if (resolutionRecord) connection.prepare('INSERT INTO resolutions VALUES (?,?,?)')
          .run(resolutionRecord.resolutionId, claim.claimId, JSON.stringify(resolutionRecord));
        connection.prepare('INSERT INTO retained_unknowns VALUES (?,?)').run(closureId, JSON.stringify({ ...receipt, planId: claim.execution.planId,
          sessionId: claim.execution.sessionId, title: claim.title || '' }));
        connection.prepare('INSERT INTO resource_events(resource,operationId) VALUES (?,?)').run(claim.resourceRef, `claim-closure:${closureId}`);
        return receipt;
      });
    },
    hasClosure(plan) {
      const execution = executionIdentity(plan);
      return open().prepare('SELECT value FROM closures WHERE planId=? AND sessionId=? AND epoch=?')
        .all(execution.planId, execution.sessionId, execution.executionEpoch)
        .some(row => sameExecution(JSON.parse(row.value).execution, execution));
    },
    retainedUnknowns(plan) {
      const execution = executionIdentity(plan);
      return open().prepare('SELECT value FROM retained_unknowns ORDER BY id').all()
        .map(row => JSON.parse(row.value)).filter(row => sameExecution(row.execution, execution));
    },
    /** ADR 127 UO-01 readers. Writers arrive with UO-03 (evidence) and UO-04 (resolutions). */
    resolutionsFor(plan) {
      const execution = executionIdentity(plan);
      return open().prepare('SELECT value FROM resolutions ORDER BY id').all()
        .map(row => JSON.parse(row.value)).filter(row => sameExecution(row.execution, execution));
    },
    resolutionFor(claimId) {
      if (typeof claimId !== 'string' || !claimId) return undefined;
      const row = open().prepare('SELECT value FROM resolutions WHERE claimId=? ORDER BY id').get(claimId);
      return row ? JSON.parse(row.value) : undefined;
    },
    reconciliationEvidenceFor(claimId) {
      if (typeof claimId !== 'string' || !claimId) return [];
      return open().prepare('SELECT value FROM reconciliation_evidence WHERE claimId=? ORDER BY id').all(claimId)
        .map(row => JSON.parse(row.value));
    },
    /** ADR 127 UO-03 host writer. The digest is the identity: same evidence replays, different evidence gets its own row. */
    recordReconciliation(evidence) {
      const verdicts = new Set(['no_effect_observed', 'effect_observed', 'inconclusive', 'unfenced_external']);
      const kinds = new Set(['process', 'handle', 'workspace', 'git', 'receipt']);
      if (!evidence || typeof evidence !== 'object' || typeof evidence.claimId !== 'string' || !evidence.claimId
        || !Number.isSafeInteger(evidence.claimRevision) || evidence.claimRevision < 1
        || !verdicts.has(evidence.verdict) || !Array.isArray(evidence.probes) || evidence.probes.length > 64
        || evidence.probes.some(probe => !probe || typeof probe !== 'object' || !kinds.has(probe.kind)
          || typeof probe.ref !== 'string' || !probe.ref || typeof probe.result !== 'string'
          || typeof probe.observedAt !== 'string' || typeof probe.digest !== 'string' || !probe.digest)
        || typeof evidence.evidenceDigest !== 'string' || !evidence.evidenceDigest) throw new Error('reconciliation_evidence_invalid');
      const record = JSON.stringify(evidence);
      return transaction(connection => {
        const row = connection.prepare('SELECT value FROM reconciliation_evidence WHERE id=?').get(`recon-${evidence.evidenceDigest}`);
        if (row) return JSON.parse(row.value);
        connection.prepare('INSERT INTO reconciliation_evidence VALUES (?,?,?)').run(`recon-${evidence.evidenceDigest}`, evidence.claimId, record);
        return evidence;
      });
    },
    markHandle(plan, handle) {
      if (plan.delegationOrigin?.readOnly === true) return;
      return transaction(connection => {
        const claims = rows(connection).filter(row => sameExecution(row.execution, executionIdentity(plan)));
        if (!claims.length) throw new Error('execution_resource_owner_unknown');
        for (const claim of claims) {
          const handles = { ...claim.handles, [handle.handleId]: handle };
          put(connection, { ...claim, handles, revision: claim.revision + 1, updatedAt: now() });
        }
      });
    },
    unsettledHandles(plan) { return rows(open()).filter(row => sameExecution(row.execution, executionIdentity(plan)))
      .flatMap(row => Object.values(row.handles || {})).filter(handle => handle.state !== 'ended'); },
    /** Import legacy protection before admitting new writes. It never manufactures a stop proof. */
    reconcile(plans, hostEpochFor, ownsWorkspace) {
      for (const plan of plans) {
        if (plan.delegationOrigin?.readOnly === true) continue;
        const mirror = plan.delegationOrigin?.executionClaimClosure;
        if (mirror && sameExecution(mirror.execution, executionIdentity(plan))) {
          // A durable closure may reach the plan mirror before the ledger settles.
          // Close any surviving claim instead of leaving it as a stale blocker.
          for (const claim of this.claimsFor(plan)) {
            try {
              this.closeClaim(plan, { claimId: claim.claimId, claimRevision: claim.revision,
                authorityRef: mirror.authorityRef, unknownCalls: mirror.unknownCalls, proof: mirror.proof, at: mirror.at });
            } catch { /* a changed unknown set stays protected; startup must not guess */ }
          }
          continue;
        }
        if (this.hasClosure(plan)) continue;
        if (!ownsWorkspace(plan.delegationOrigin?.workspaceId)) {
          // A foreign workspace may alias an owned directory. Import only protection;
          // releasing it still requires its actual writer and a matching stop receipt.
          if (executionProtection(plan) !== 'released' && !this.hasClaim(plan)) this.protect(plan, {
            hostEpoch: `unproven:${plan.delegationOrigin.workspaceId}`, state: 'reconciling', evidenceCalls: unsettledExecution(plan) });
          continue;
        }
        const native = this.unsettledHandles(plan);
        const state = native.length && sessionFactsFromPlan(plan).executionOwnership !== 'live' ? 'reconciling' : executionProtection(plan), hostEpoch = hostEpochFor(plan.delegationOrigin.workspaceId);
        try {
          const control = workBudgetBinding(plan.delegationOrigin.workspaceId)?.store.readSessionControl?.(plan.delegationOrigin.sessionId) || plan.delegationOrigin.executionControl;
          // A durable stop may precede the SQLite commit or its GoalPlan mirror. Replay
          // it before importing protection; import must not invalidate its claim revisions.
          if (control?.stopReceipt && sameExecution(control.expectedExecution, executionIdentity(plan))
            && JSON.stringify(control.stopReceipt.unknownCalls) === JSON.stringify(unsettledExecution(plan))
            && sessionFactsFromPlan(plan).executionOwnership !== 'live' && !native.length) {
            this.settle(plan, control.stopReceipt, hostEpoch);
            continue;
          }
          if (state === 'released') continue;
          if (state === 'active') {
            const previous = rows(open()).find(row => sameExecution(row.execution, executionIdentity(plan)));
            if (!previous && sessionFactsFromPlan(plan).executionOwnership === 'unknown') {
              this.protect(plan, { hostEpoch, state: 'reconciling', evidenceCalls: [...new Set([...unsettledExecution(plan), ...native.map(handle => handle.toolCallId)])] }); continue;
            }
            if (previous?.hostEpoch === hostEpoch && ['reserved', 'active'].includes(previous.state)) continue;
            const reserved = this.reserve(plan, hostEpoch);
            if (reserved.allowed) this.activate(plan, hostEpoch);
          } else this.protect(plan, { hostEpoch, state, operationId: plan.delegationOrigin.executionControl?.operationId || plan.delegationOrigin.cancellation?.operationId || plan.delegationOrigin.takeover?.operationId,
            evidenceCalls: [...new Set([...unsettledExecution(plan), ...native.map(handle => handle.toolCallId)])] });
        } catch (error) {
          if (!['ENOENT', 'execution_resource_receipt_stale', 'execution_resource_scope_unknown'].includes(error.code || error.message)) throw error;
          this.protect(plan, { hostEpoch, state: 'reconciling', operationId: plan.delegationOrigin.executionControl?.operationId, evidenceCalls: [...new Set([...unsettledExecution(plan), ...native.map(handle => handle.toolCallId)])] });
        }
      }
    },
    revision() { return Number(open().prepare('SELECT COALESCE(MAX(revision),0) AS revision FROM resource_events').get().revision); },
    snapshot() { return rows(open()); },
    claimsFor(plan) { return rows(open()).filter(row => sameExecution(row.execution, executionIdentity(plan))); },
    admitted(plan, hostEpoch) {
      if (plan.delegationOrigin?.readOnly === true) return true;
      const resource = executionResource(plan);
      return rows(open()).some(row => sameExecution(row.execution, executionIdentity(plan)) && row.hostEpoch === hostEpoch
        && row.resourceRef === resource.resourceRef && row.identity === resource.identity && ['reserved', 'active'].includes(row.state));
    },
    hasClaim(plan) { return rows(open()).some(row => sameExecution(row.execution, executionIdentity(plan))); },
    close() { db?.close(); db = undefined; },
  };
}
