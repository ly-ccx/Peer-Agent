import type { TranslationKey } from '@peer-agent/i18n';
import type { BotChatMessage, BotDispositionMark } from './botConversationState.ts';

export type UserReplyWait = 'waiting' | 'deliveryIssue';

export interface UserReceipt {
  readonly labelKey: TranslationKey | null;
  readonly retryInputId?: string;
  readonly restoreInputId?: string;
  readonly discardInputId?: string;
  readonly requiresDiscardConfirm?: boolean;
  readonly taskMarks: readonly BotDispositionMark[];
}

export function rejectionLabelKey(code?: string): TranslationKey {
  if (code === 'QUESTION_CLOSED') return 'projectAgent.chat.inputRejectedQuestionClosed';
  if (code === 'RESOURCE_FEEDBACK_RECIPIENT_CHANGED'
    || code === 'INVALID_RESOURCE_FEEDBACK'
    || code === 'RESOURCE_FEEDBACK_ATTACHMENT_LIMIT'
    || code === 'RESOURCE_FEEDBACK_SOURCE_CHANGED'
    || code === 'INTERACTIVE_FEEDBACK_UNAVAILABLE') {
    return 'projectAgent.chat.inputRejectedResourceFeedback';
  }
  if (code === 'NOT_FOUND' || code === 'WORKSPACE_NOT_FOUND') return 'projectAgent.chat.inputRejectedTargetUnavailable';
  if (code === 'CONVERSATION_RUNTIME_IMAGE_UNSUPPORTED') return 'projectAgent.chat.inputRejectedImageUnsupported';
  if (code === 'CONVERSATION_ATTACHMENT_MIME_UNSUPPORTED') return 'projectAgent.chat.inputRejectedAttachmentMimeUnsupported';
  if (code === 'CONVERSATION_ATTACHMENT_TOO_LARGE') return 'projectAgent.chat.inputRejectedAttachmentTooLarge';
  if (code === 'CONVERSATION_ATTACHMENT_UNSUPPORTED' || code === 'RUNTIME_ATTACHMENT_UNSUPPORTED') {
    return 'projectAgent.chat.inputRejectedAttachmentUnsupported';
  }
  if (code === 'RUNTIME_BINDING_REJECTED'
    || code === 'RUNTIME_ADMISSION_BLOCKED'
    || code === 'CONVERSATION_RUNTIME_UNAVAILABLE'
    || code === 'CONVERSATION_RUNTIME_REJECTED'
    || code === 'invalid_runtime_binding') {
    return 'projectAgent.chat.inputRejectedRuntimeUnavailable';
  }
  if (code === 'CONVERSATION_LEGACY_READONLY' || code === 'CONVERSATION_HANDED_OFF_READONLY') {
    return 'projectAgent.chat.inputRejectedReadonly';
  }
  if (code === 'CONVERSATION_RUNTIME_LOCKED'
    || code === 'INPUT_THREAD_CONFLICT'
    || code === 'input_runtime_conflict'
    || code === 'runtime_scope_mismatch'
    || code === 'INVALID_INPUT_ID') {
    return 'projectAgent.chat.inputRejectedConflict';
  }
  if (code === 'EMPTY_INPUT') return 'projectAgent.chat.inputRejectedEmpty';
  if (code === 'INPUT_TOO_LARGE') return 'projectAgent.chat.inputRejectedTooLarge';
  if (code === 'ATTACHMENT_LIMIT' || code === 'INVALID_ATTACHMENT') {
    return 'projectAgent.chat.inputRejectedAttachmentInvalid';
  }
  if (code === 'MATTER_RUN_UNAVAILABLE'
    || code === 'MATTER_UNAVAILABLE'
    || code === 'MATTER_NOT_AVAILABLE'
    || code === 'MATTER_ERASURE_PENDING'
    || code === 'MATTER_SCHEMA_UNSUPPORTED'
    || code === 'MATTER_CLOSING_BLOCKED'
    || code === 'MATTER_THREAD_CONFLICT') {
    return 'projectAgent.chat.inputRejectedMatterUnavailable';
  }
  if (code === 'BROWSER_SELECTION_REQUIRED'
    || code === 'BROWSER_ATTACH_SCOPE_CHANGED'
    || code === 'BROWSER_ATTACH_SELECTION_EXPIRED') {
    return 'projectAgent.chat.inputRejectedBrowserSelection';
  }
  return 'projectAgent.chat.inputRejected';
}

export function canRestoreRejectedInput(code?: string): boolean {
  return code !== 'NOT_FOUND' && code !== 'WORKSPACE_NOT_FOUND';
}

/** A reply acknowledges one input; its source tasks are not separate acknowledgements. */
export function userReceipt(
  message: Pick<BotChatMessage, 'pending' | 'rejectionCode' | 'inputId' | 'dispositions'>,
  replied: boolean,
  replyWait?: UserReplyWait,
): UserReceipt {
  const taskMarks = message.dispositions.filter(item => item.kind !== 'answered');
  const responded = replied || message.dispositions.some(item => item.kind === 'answered');
  if (message.pending === 'sending') return { labelKey: 'projectAgent.chat.sending', taskMarks };
  if (message.pending === 'unknown') {
    return {
      labelKey: 'projectAgent.chat.inputUnconfirmed',
      retryInputId: message.inputId,
      restoreInputId: message.inputId,
      discardInputId: message.inputId,
      requiresDiscardConfirm: true,
      taskMarks,
    };
  }
  if (message.pending === 'rejected') {
    return {
      labelKey: rejectionLabelKey(message.rejectionCode),
      ...(canRestoreRejectedInput(message.rejectionCode) ? { restoreInputId: message.inputId } : {}),
      discardInputId: message.inputId,
      requiresDiscardConfirm: false,
      taskMarks,
    };
  }
  if (message.pending === 'failed') return { labelKey: 'projectAgent.chat.failed', retryInputId: message.inputId, taskMarks };
  if (responded) return { labelKey: 'projectAgent.chat.replied', taskMarks };
  if (replyWait === 'deliveryIssue') return { labelKey: 'projectAgent.chat.reply.deliveryIssue', taskMarks };
  if (replyWait === 'waiting') return { labelKey: 'projectAgent.chat.receivedWaiting', taskMarks };
  if (message.pending === 'received') return { labelKey: 'projectAgent.chat.receivedWaiting', taskMarks };
  return { labelKey: message.inputId && !taskMarks.length ? 'projectAgent.chat.received' : null, taskMarks };
}
