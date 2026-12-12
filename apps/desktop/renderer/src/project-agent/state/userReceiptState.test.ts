import test from 'node:test';
import assert from 'node:assert/strict';
import { createI18n } from '@peer-agent/i18n';
import { userReceipt } from './userReceiptState.ts';
import type { BotDispositionMark } from './botConversationState.ts';

const answered = (sessionIds: string[]): BotDispositionMark => ({ kind: 'answered', sessionIds, labelKey: 'projectAgent.chat.disposition.answered' });
test('one reply with three task sources produces one input receipt, with no duplicate task buttons', () => {
  const receipt = userReceipt({ inputId: 'u', dispositions: [answered(['a', 'b', 'c'])] }, true);
  assert.equal(receipt.labelKey, 'projectAgent.chat.replied');
  assert.deepEqual(receipt.taskMarks, []);
  assert.deepEqual(userReceipt({ dispositions: [answered(['a']), answered(['b']), answered(['c'])] }, false), receipt);
});
test('reply acknowledgement preserves distinct task actions and never implies task completion', () => {
  const stopped: BotDispositionMark = { kind: 'stopped', sessionIds: ['a'], labelKey: 'projectAgent.chat.disposition.stopped' };
  const marks = [stopped, answered(['a', 'b'])];
  assert.deepEqual(userReceipt({ dispositions: marks }, true).taskMarks, [stopped]);
  assert.equal(marks.length, 2, 'canonical facts remain intact');
  assert.equal(userReceipt({ dispositions: [stopped] }, false).labelKey, null);
});
test('pending delivery and failure take precedence over historical replies, and retry retains input identity', () => {
  const base = { inputId: 'u', dispositions: [answered(['old'])] };
  assert.equal(userReceipt({ ...base, pending: 'sending' }, true).labelKey, 'projectAgent.chat.sending');
  assert.equal(userReceipt({ ...base, pending: 'received' }, true).labelKey, 'projectAgent.chat.replied');
  assert.equal(userReceipt({ ...base, pending: 'failed' }, true).retryInputId, 'u');
  assert.equal(userReceipt({ ...base, pending: 'failed' }, true).labelKey, 'projectAgent.chat.failed');
  assert.equal(userReceipt({ inputId: 'u', dispositions: [] }, false).labelKey, 'projectAgent.chat.received');
  assert.equal(userReceipt({ dispositions: [] }, false).labelKey, null);
});

test('unknown delivery is neither received nor a definitive failure and retains retry, restore and confirmed discard actions', () => {
  const receipt = userReceipt({ inputId: 'same-id', pending: 'unknown', dispositions: [] }, false);
  assert.equal(receipt.labelKey, 'projectAgent.chat.inputUnconfirmed');
  assert.equal(receipt.retryInputId, 'same-id');
  assert.equal(receipt.restoreInputId, 'same-id');
  assert.equal(receipt.discardInputId, 'same-id');
  assert.equal(receipt.requiresDiscardConfirm, true);
});

test('definitive rejection hides retry, maps specific causes, and only disables restore when the target is unavailable', () => {
  const closed = userReceipt({ inputId: 'q1', pending: 'rejected', rejectionCode: 'QUESTION_CLOSED', dispositions: [] }, false);
  assert.equal(closed.labelKey, 'projectAgent.chat.inputRejectedQuestionClosed');
  assert.equal(closed.retryInputId, undefined);
  assert.equal(closed.restoreInputId, 'q1');
  assert.equal(closed.discardInputId, 'q1');
  assert.equal(closed.requiresDiscardConfirm, false);

  const resource = userReceipt({ inputId: 'r1', pending: 'rejected', rejectionCode: 'RESOURCE_FEEDBACK_RECIPIENT_CHANGED', dispositions: [] }, false);
  assert.equal(resource.labelKey, 'projectAgent.chat.inputRejectedResourceFeedback');
  assert.equal(resource.restoreInputId, 'r1');

  const missing = userReceipt({ inputId: 'm1', pending: 'rejected', rejectionCode: 'NOT_FOUND', dispositions: [] }, false);
  assert.equal(missing.labelKey, 'projectAgent.chat.inputRejectedTargetUnavailable');
  assert.equal(missing.retryInputId, undefined);
  assert.equal(missing.restoreInputId, undefined);
  assert.equal(missing.discardInputId, 'm1');
  assert.equal(missing.requiresDiscardConfirm, false);

  const invalid = userReceipt({ inputId: 'i1', pending: 'rejected', rejectionCode: 'INVALID_INPUT', dispositions: [] }, false);
  assert.equal(invalid.labelKey, 'projectAgent.chat.inputRejected');
  assert.equal(invalid.restoreInputId, 'i1');

  const zh = createI18n('zh-CN');
  const en = createI18n('en-US');
  for (const [code, expectedKey] of [
    ['CONVERSATION_RUNTIME_IMAGE_UNSUPPORTED', 'projectAgent.chat.inputRejectedImageUnsupported'],
    ['CONVERSATION_ATTACHMENT_MIME_UNSUPPORTED', 'projectAgent.chat.inputRejectedAttachmentMimeUnsupported'],
    ['CONVERSATION_ATTACHMENT_TOO_LARGE', 'projectAgent.chat.inputRejectedAttachmentTooLarge'],
    ['CONVERSATION_ATTACHMENT_UNSUPPORTED', 'projectAgent.chat.inputRejectedAttachmentUnsupported'],
    ['RUNTIME_ATTACHMENT_UNSUPPORTED', 'projectAgent.chat.inputRejectedAttachmentUnsupported'],
  ] as const) {
    const receipt = userReceipt({ inputId: `att-${code}`, pending: 'rejected', rejectionCode: code, dispositions: [] }, false);
    assert.equal(receipt.labelKey, expectedKey, code);
    assert.equal(receipt.restoreInputId, `att-${code}`, code);
    assert.equal(receipt.discardInputId, `att-${code}`, code);
    assert.equal(receipt.retryInputId, undefined, code);
    assert.notEqual(zh.t(receipt.labelKey!), zh.t('projectAgent.chat.inputRejected'), code);
    assert.notEqual(en.t(receipt.labelKey!), en.t('projectAgent.chat.inputRejected'), code);
  }
});

test('waiting receipt has localized copy without implying queued execution', () => {
  const base = { inputId: 'u', dispositions: [] };
  const receipt = userReceipt(base, false, 'waiting');
  assert.ok(receipt.labelKey);
  assert.equal(createI18n('zh-CN').t(receipt.labelKey), '已收到 · 等待处理');
  assert.equal(createI18n('en-US').t(receipt.labelKey), 'Received · waiting');
  assert.equal(receipt.retryInputId, undefined);
  assert.equal(userReceipt(base, false, 'deliveryIssue').labelKey, 'projectAgent.chat.reply.deliveryIssue');
  assert.equal(userReceipt({ ...base, pending: 'unknown' }, false, 'waiting').retryInputId, 'u');
});

test('all domain rejection codes map to clear bilingual copy without generic fallback', () => {
  const zh = createI18n('zh-CN');
  const en = createI18n('en-US');
  const cases = [
    ['RUNTIME_BINDING_REJECTED', 'projectAgent.chat.inputRejectedRuntimeUnavailable'],
    ['RUNTIME_ADMISSION_BLOCKED', 'projectAgent.chat.inputRejectedRuntimeUnavailable'],
    ['CONVERSATION_RUNTIME_UNAVAILABLE', 'projectAgent.chat.inputRejectedRuntimeUnavailable'],
    ['CONVERSATION_RUNTIME_REJECTED', 'projectAgent.chat.inputRejectedRuntimeUnavailable'],
    ['invalid_runtime_binding', 'projectAgent.chat.inputRejectedRuntimeUnavailable'],
    ['CONVERSATION_LEGACY_READONLY', 'projectAgent.chat.inputRejectedReadonly'],
    ['CONVERSATION_HANDED_OFF_READONLY', 'projectAgent.chat.inputRejectedReadonly'],
    ['CONVERSATION_RUNTIME_LOCKED', 'projectAgent.chat.inputRejectedConflict'],
    ['INPUT_THREAD_CONFLICT', 'projectAgent.chat.inputRejectedConflict'],
    ['input_runtime_conflict', 'projectAgent.chat.inputRejectedConflict'],
    ['runtime_scope_mismatch', 'projectAgent.chat.inputRejectedConflict'],
    ['INVALID_INPUT_ID', 'projectAgent.chat.inputRejectedConflict'],
    ['EMPTY_INPUT', 'projectAgent.chat.inputRejectedEmpty'],
    ['INPUT_TOO_LARGE', 'projectAgent.chat.inputRejectedTooLarge'],
    ['ATTACHMENT_LIMIT', 'projectAgent.chat.inputRejectedAttachmentInvalid'],
    ['INVALID_ATTACHMENT', 'projectAgent.chat.inputRejectedAttachmentInvalid'],
    ['MATTER_RUN_UNAVAILABLE', 'projectAgent.chat.inputRejectedMatterUnavailable'],
    ['MATTER_UNAVAILABLE', 'projectAgent.chat.inputRejectedMatterUnavailable'],
    ['MATTER_ERASURE_PENDING', 'projectAgent.chat.inputRejectedMatterUnavailable'],
    ['MATTER_SCHEMA_UNSUPPORTED', 'projectAgent.chat.inputRejectedMatterUnavailable'],
    ['MATTER_CLOSING_BLOCKED', 'projectAgent.chat.inputRejectedMatterUnavailable'],
    ['RESOURCE_FEEDBACK_SOURCE_CHANGED', 'projectAgent.chat.inputRejectedResourceFeedback'],
    ['BROWSER_SELECTION_REQUIRED', 'projectAgent.chat.inputRejectedBrowserSelection'],
    ['BROWSER_ATTACH_SCOPE_CHANGED', 'projectAgent.chat.inputRejectedBrowserSelection'],
    ['BROWSER_ATTACH_SELECTION_EXPIRED', 'projectAgent.chat.inputRejectedBrowserSelection'],
  ] as const;
  for (const [code, expectedKey] of cases) {
    const receipt = userReceipt({ inputId: `id-${code}`, pending: 'rejected', rejectionCode: code, dispositions: [] }, false);
    assert.equal(receipt.labelKey, expectedKey, code);
    assert.equal(receipt.restoreInputId, `id-${code}`, code);
    assert.notEqual(zh.t(receipt.labelKey!), zh.t('projectAgent.chat.inputRejected'), code);
    assert.notEqual(en.t(receipt.labelKey!), en.t('projectAgent.chat.inputRejected'), code);
    assert.doesNotMatch(zh.t(receipt.labelKey!), new RegExp(code), code);
  }
  const wsMissing = userReceipt({ inputId: 'w1', pending: 'rejected', rejectionCode: 'WORKSPACE_NOT_FOUND', dispositions: [] }, false);
  assert.equal(wsMissing.labelKey, 'projectAgent.chat.inputRejectedTargetUnavailable');
  assert.equal(wsMissing.restoreInputId, undefined);
});
