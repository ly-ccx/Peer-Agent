import assert from 'node:assert/strict';
import test from 'node:test';
import {
  appendEvidenceRecords,
  appendHookEvidence,
  applyEvidenceRedactors,
  collectToolEvidenceRefs,
  createEvidenceBundle,
  createEvidenceExportDocument,
  EVIDENCE_EXPORT_KIND,
  EVIDENCE_EXPORT_SCHEMA_VERSION,
  sanitizeHookEvidenceRecord,
  serializeEvidenceExportDocument,
  type EvidenceRecord,
} from './index.ts';

const baseRecord: EvidenceRecord = {
  evidenceId: 'evidence-1',
  kind: 'tool_result',
  source: 'runtime-core-test',
  createdAt: '2026-07-09T00:00:00.000Z',
  message: 'raw secret',
};

test('a recovered unstarted dispatch keeps its own evidence reference', () => {
  const dispatch = 'dispatch-2e52291a-341e-440b-8eaa-7215a6bd12a1';
  const options = { toolCallId: 'original-call', execution: { result: {
    status: 'cancelled', evidence: { dispatchOutcome: 'not_dispatched', retiredDispatchId: dispatch },
  } } };
  assert.deepEqual(collectToolEvidenceRefs(options), [`tool-attempt://original-call/${dispatch}`]);
  assert.deepEqual(collectToolEvidenceRefs({ ...options, execution: { result: {
    ...options.execution.result, status: 'success',
  } } }), ['tool-result://original-call']);
});

test('createEvidenceExportDocument packs admitted refs without inventing new ones', () => {
  const document = createEvidenceExportDocument({
    exportedAt: '2026-08-22T00:00:00.000Z',
    source: { planId: 'plan-1', conversationId: 'conv-1' },
    summary: '  shipped feature  ',
    refs: [' tool-result://a ', 'tool-result://a', 'local-file://src/app.ts', ''],
    records: [baseRecord],
    metadata: { authorization: { planApproved: true } },
  });

  assert.deepEqual(document, {
    kind: EVIDENCE_EXPORT_KIND,
    schemaVersion: EVIDENCE_EXPORT_SCHEMA_VERSION,
    exportedAt: '2026-08-22T00:00:00.000Z',
    source: { planId: 'plan-1', conversationId: 'conv-1' },
    summary: 'shipped feature',
    refs: ['tool-result://a', 'local-file://src/app.ts'],
    records: [baseRecord],
    metadata: { authorization: { planApproved: true } },
  });
  assert.match(serializeEvidenceExportDocument(document), /"kind": "peer.evidence.export"/);
});

test('createEvidenceBundle normalizes portable evidence defaults', () => {
  assert.deepEqual(createEvidenceBundle({
    evidenceId: 'evidence-1',
    toolCallId: 'call-1',
    summary: 'summary',
    locale: 'en-US',
    dataLevel: 'D1_internal',
    artifactRefs: ['artifact-1'],
  }), {
    evidenceId: 'evidence-1',
    toolCallId: 'call-1',
    summary: 'summary',
    locale: 'en-US',
    returnedToCloud: false,
    dataLevel: 'D1_internal',
    redactions: [],
    artifactRefs: ['artifact-1'],
  });

  assert.deepEqual(createEvidenceBundle(), {
    evidenceId: undefined,
    toolCallId: undefined,
    summary: undefined,
    locale: undefined,
    returnedToCloud: false,
    dataLevel: 'D0_public',
    redactions: [],
    artifactRefs: [],
  });
});

test('collectToolEvidenceRefs preserves canonical tool and artifact refs in stable order', () => {
  const refs = collectToolEvidenceRefs({
    toolCallId: ' call-1 ',
    execution: {
      result: {
        evidence: {
          artifactRefs: [
            'local-shell-artifact://a',
            'local-shell-artifact://a',
          ],
        },
        outputPreview: {
          artifactRef: 'local-browser-artifact://b',
          artifactRefs: ['local-shell-artifact://c'],
          localToolResultRef: {
            artifactRef: 'local-shell-artifact://c',
            artifactRefs: ['local-web-artifact://d'],
          },
        },
      },
    },
  });

  assert.deepEqual(refs, [
    'tool-result://call-1',
    'local-shell-artifact://a',
    'local-browser-artifact://b',
    'local-shell-artifact://c',
    'local-web-artifact://d',
  ]);
});

test('collectToolEvidenceRefs ignores arbitrary output and malformed result fields', () => {
  assert.deepEqual(collectToolEvidenceRefs({
    toolCallId: ' ',
    execution: {
      result: {
        output: {
          evidenceRefs: ['model-invented://ref'],
          artifactRef: 'model-invented://artifact',
        },
        evidence: 'not-an-object',
        outputPreview: [],
      },
    },
  }), []);
});
test('formal EvidenceBundle refs propagate inspection facts without turning arbitrary output or labels into Evidence', () => {
  assert.deepEqual(collectToolEvidenceRefs({ toolCallId: 'inspect', execution: { result: {
    evidence: { refs: ['interactive-inspection://host-id', 'interactive-inspection://host-id'] },
    outputPreview: { text: 'interactive-inspection://invented', evidenceRefs: ['interactive-inspection://invented'] },
  } } }), ['tool-result://inspect', 'interactive-inspection://host-id']);
});

test('applyEvidenceRedactors applies redactors in order without side effects', () => {
  const redacted = applyEvidenceRedactors(baseRecord, [
    (record) => ({ ...record, message: 'redacted' }),
    (record) => ({ ...record, metadata: { redacted: true } }),
  ]);

  assert.equal(baseRecord.message, 'raw secret');
  assert.deepEqual(redacted, {
    ...baseRecord,
    message: 'redacted',
    metadata: { redacted: true },
  });
});

test('appendEvidenceRecords preserves existing evidence fields and appends records refs metadata', () => {
  const result = appendEvidenceRecords(
    {
      toolCallId: 'call-1',
      evidence: {
        summary: 'existing summary',
        records: [{ ...baseRecord, evidenceId: 'existing-record' }],
        refs: ['existing-ref'],
        metadata: { provider: 'desktop' },
      },
    },
    [baseRecord],
    {
      refs: ['new-ref'],
      metadata: { stage: 'post-tool-use' },
    },
  );

  assert.equal(result.evidence.summary, 'existing summary');
  assert.deepEqual(result.evidence.records, [
    { ...baseRecord, evidenceId: 'existing-record' },
    baseRecord,
  ]);
  assert.deepEqual(result.evidence.refs, ['existing-ref', 'new-ref']);
  assert.deepEqual(result.evidence.metadata, {
    provider: 'desktop',
    stage: 'post-tool-use',
  });
});

test('appendEvidenceRecords returns the original result when there is nothing to append', () => {
  const result = { toolCallId: 'call-1', evidence: { summary: 'unchanged' } };
  assert.equal(appendEvidenceRecords(result, []), result);
});

test('sanitizeHookEvidenceRecord keeps only portable hook evidence fields', () => {
  assert.deepEqual(
    sanitizeHookEvidenceRecord({
      id: 'hook-1',
      hookId: 'legacy-hook-id',
      event: 'PreToolUse',
      decision: 'deny',
      reason: 'blocked',
      outcome: 'ok',
      durationMs: 12,
      exitCode: 0,
      command: 'should-not-leak',
    } as never),
    {
      id: 'hook-1',
      event: 'PreToolUse',
      decision: 'deny',
      reason: 'blocked',
      outcome: 'ok',
      durationMs: 12,
      exitCode: 0,
    },
  );

  assert.equal(sanitizeHookEvidenceRecord({ hookId: 'hook-2' }).id, 'hook-2');
});

test('appendHookEvidence appends hook records and uses an injected timestamp', () => {
  const result = appendHookEvidence(
    {
      toolCallId: 'call-1',
      evidence: {
        summary: 'existing summary',
        hooks: [{ id: 'existing', event: 'PreToolUse', decision: 'allow' }],
      },
    },
    [
      {
        id: 'post',
        event: 'PostToolUse',
        decision: 'ask',
        reason: 'needs approval',
        outcome: 'ok',
        durationMs: 3,
        exitCode: 0,
        rawStdout: 'should-not-leak',
      } as never,
    ],
    'ask',
    { recordedAt: '2026-07-09T00:00:01.000Z' },
  );

  const evidence = result.evidence as Record<string, unknown>;

  assert.equal(evidence.summary, 'existing summary');
  assert.deepEqual(evidence.hooks, [
    { id: 'existing', event: 'PreToolUse', decision: 'allow' },
    {
      id: 'post',
      event: 'PostToolUse',
      decision: 'ask',
      reason: 'needs approval',
      outcome: 'ok',
      durationMs: 3,
      exitCode: 0,
    },
  ]);
  assert.equal(evidence.hookFinalDecision, 'ask');
  assert.equal(evidence.hookRecordedAt, '2026-07-09T00:00:01.000Z');
});

test('appendHookEvidence keeps existing final decision when no new final decision is provided', () => {
  const result = appendHookEvidence(
    {
      toolCallId: 'call-1',
      evidence: {
        hookFinalDecision: 'deny',
      },
    },
    [{ id: 'post', event: 'PostToolUse', decision: 'allow' }],
    undefined,
    { now: () => '2026-07-09T00:00:02.000Z' },
  );

  const evidence = result.evidence as Record<string, unknown>;

  assert.equal(evidence.hookFinalDecision, 'deny');
  assert.equal(evidence.hookRecordedAt, '2026-07-09T00:00:02.000Z');
});
