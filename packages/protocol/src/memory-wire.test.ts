import { deepStrictEqual, equal } from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import {
  isMemoryRevision, isMemoryScopeKey, type MemoryHealth, type MemoryMutationReceipt,
  type MemoryProvenance, type MemoryRef, type MemoryStatus, type MemoryKind, type MemoryTrust,
  type MemorySourceKind, type MemoryErrorCode,
} from './memory.ts';

test('TypeScript round trips the shared Rust memory wire fixture', () => {
  const golden = JSON.parse(readFileSync(new URL('../test-fixtures/adr140-memory-wire.json', import.meta.url), 'utf8'));
  const reference = {
    scopeKey: 'project:workspace-01',
    id: 'topic-01',
    revision: createHash('sha256').update('abc').digest('hex'),
  } as const satisfies MemoryRef;
  const provenance = {
    sourceKind: 'model',
    sources: ['attachment:brief', 'workspace:file'],
    taintSet: ['workspace_file', 'attachment', 'model'],
    refs: [reference],
  } as const satisfies MemoryProvenance;
  const receipt = {
    mutationId: 'batch-1',
    ...reference,
    previousRevision: createHash('sha256').update('').digest('hex'),
    status: 'conflict',
    code: 'revision_conflict',
  } as const satisfies MemoryMutationReceipt;
  const newFileReceipt = {
    mutationId: 'op-2',
    scopeKey: 'global',
    id: 'preference-01',
    revision: reference.revision,
    status: 'committed',
  } as const satisfies MemoryMutationReceipt;
  const health = {
    scopeKey: 'global',
    code: 'parse_warning',
    line: 3,
    column: 1,
    reason: 'duplicate_key',
  } as const satisfies MemoryHealth;
  const statuses = ['active', 'needs_reverify', 'conflicted', 'quarantined', 'archived'] as const satisfies readonly MemoryStatus[];
  const kinds = ['fact', 'decision', 'procedure', 'responsibility', 'preference'] as const satisfies readonly MemoryKind[];
  const trustLevels = ['stated', 'verified', 'inferred'] as const satisfies readonly MemoryTrust[];
  const sourceKinds = [
    'unknown', 'user_message_span', 'local_user_edit', 'independent_verification',
    'workspace_file', 'web', 'attachment', 'mcp', 'model',
  ] as const satisfies readonly MemorySourceKind[];
  const errorCodes = [
    'parse_warning', 'quarantined', 'revision_conflict', 'commit_unknown', 'memory_governance_unavailable',
    'invalid_scope', 'path_escape', 'duplicate_id', 'memory_disabled', 'invalid_id', 'invalid_revision',
    'needs_reverify', 'not_eligible', 'missing_id', 'not_found', 'cancelled', 'revoked', 'purged', 'storage_unavailable',
  ] as const satisfies readonly MemoryErrorCode[];
  for (const scope of golden.scopes) equal(isMemoryScopeKey(scope), true);
  deepStrictEqual(kinds, golden.kinds);
  deepStrictEqual(trustLevels, golden.trustLevels);
  deepStrictEqual(sourceKinds, golden.sourceKinds);
  deepStrictEqual(errorCodes, golden.errorCodes);
  const wire = JSON.parse(JSON.stringify({ reference, provenance, receipt, newFileReceipt, health, statuses }));
  deepStrictEqual(wire, {
    reference: golden.reference,
    provenance: golden.provenance,
    receipt: golden.receipt,
    newFileReceipt: golden.newFileReceipt,
    health: golden.health,
    statuses: golden.statuses,
  });
});

test('scope and revision validators reject malformed inputs', () => {
  for (const value of [null, 'global\n', 'project:other\n', 'project:../x', 'project:C:\\path', 'project:lPt6.md', 'project:alpha.']) {
    equal(isMemoryScopeKey(value), false);
  }
  for (const value of [0, 'A'.repeat(64), 'a'.repeat(63), `${'a'.repeat(64)}\n`]) {
    equal(isMemoryRevision(value), false);
  }
});
