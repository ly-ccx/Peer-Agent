import { displayShortcut, isMacShortcuts, useDesktopShortcuts, useStopReplyShortcut } from '../../app/state/desktopShortcuts';
import { FIXED_SHORTCUTS, SEND_SHORTCUTS, isComposerSendKey } from '../../../../electron/shared/desktop-shortcuts.mjs';
import { useInputPrediction } from '../../chat/hooks/useInputPrediction';
import { ComposerInputSuggestion } from '../../chat/components/ComposerInputSuggestion';
import { ResourceFeedbackCards } from './ResourceFeedbackCards';
import type { I18nRuntime } from '@peer-agent/i18n';
import { useCallback, useLayoutEffect, useId, useRef, useState, type ReactNode } from 'react';
import { QuoteChip } from './QuoteChip';
import { PeerIcon } from '../../ui/icons';
import type { InputDraftValue, ResourceFeedback } from '@peer-agent/protocol';
import { useCompositionGuard } from '../../app/hooks/useCompositionGuard';
import { getClipboardFiles } from '../../chat/state/quickChatAttachments';
import { useComposerAttachments } from './useComposerAttachments';
import { BotAttachments } from './BotAttachments';

const EMPTY_FEEDBACK: readonly ResourceFeedback[] = [];

export function BotComposer({
  i18n,
  botName,
  draft, onDraftChange, ready, waitingForModel,
  readOnly = false,
  sendLocked = false,
  unavailable = false,
  quote,
  quoteSource,
  onQuoteLocate,
  onQuoteRemove,
  onSend,
  generating = false,
  stopping = false,
  onStop,
  modelControls,
  imageUnsupportedHint = null,
  permissionControls,
  branchPill,
  modelUpdating = false,
  draftRequest = null,
  onDraftPrepared,
  resourceRecipientConversationId,
  predictionContext,
  onOpenTaskRef,
}: {
  readonly predictionContext?: { readonly workspaceId: string; readonly conversationId: string; readonly version: string; readonly eligible: boolean; readonly quoteMessageId?: string };
  readonly i18n: I18nRuntime;
  readonly botName: string;
  readonly resourceRecipientConversationId?: string;
  readonly draft: InputDraftValue;
  readonly onDraftChange: (patch: Partial<InputDraftValue>) => void;
  readonly ready: boolean;
  readonly waitingForModel?: boolean;
  /** Preserved history. Not a model-readiness wait. */
  readonly readOnly?: boolean;
  /** Legacy thread: a local draft is kept, and send stays closed. */
  readonly sendLocked?: boolean;
  /** Frozen runtime cannot take input. Not a model-readiness wait. */
  readonly unavailable?: boolean;
  readonly quote: string;
  readonly quoteSource?: string | null;
  readonly onQuoteLocate?: () => void;
  readonly onQuoteRemove: () => void;
  readonly onSend: () => void;
  readonly generating?: boolean;
  readonly stopping?: boolean;
  readonly onStop?: () => void;
  readonly modelControls?: ReactNode;
  readonly imageUnsupportedHint?: string | null;
  readonly branchPill?: ReactNode;
  readonly permissionControls?: (onSavingChange: (saving: boolean) => void) => ReactNode;
  readonly modelUpdating?: boolean;
  readonly draftRequest?: { readonly id: number; readonly text: string } | null;
  readonly onDraftPrepared?: (id: number) => void;
  readonly onOpenTaskRef?: (sessionId: string) => void;
}) {
  const text = draft.text;
  const setText = useCallback((text: string) => onDraftChange({ text }), [onDraftChange]);
  const composition = useCompositionGuard();
  const [dragging, setDragging] = useState(false);
  const [permissionSaving, setPermissionSaving] = useState(false);
  const uploads = useComposerAttachments(i18n.locale.startsWith('zh'), { attachments: draft.attachments, onChange: attachments => onDraftChange({ attachments }) });
  const resourceFeedback = draft.resourceFeedback ?? EMPTY_FEEDBACK;
  const removeFeedback = useCallback((id: string) => {
    onDraftChange({ resourceFeedback: resourceFeedback.filter(row => row.id !== id) });
  }, [onDraftChange, resourceFeedback]);
  const fileInput = useRef<HTMLInputElement>(null);
  const trimmed = text.trim();
  const taskRefs = draft.taskRefs ?? [];
  const resourceRecipientChanged = !!resourceRecipientConversationId && !!draft.resourceFeedback?.some(row => row.recipient.conversationId !== resourceRecipientConversationId);
  const hasContent = Boolean(trimmed) || uploads.attachments.length > 0 || taskRefs.length > 0 || !!draft.resourceFeedback?.some(row => row.resource.kind === 'interactive' || row.selection.kind === 'design');
  const tooLong = trimmed.length > 100_000;
  const inputLocked = readOnly || unavailable;
  const submissionLocked = inputLocked || sendLocked;
  const showModelWait = Boolean(waitingForModel) && !submissionLocked;
  const prompt = readOnly
    ? i18n.t('projectAgent.chat.readOnlyHistory')
    : i18n.t('projectAgent.chat.placeholder', { name: botName });
  const modelWaitId = useId();
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const { sendMessage } = useDesktopShortcuts();
  const sendHint = sendMessage === 'enter' && isMacShortcuts ? i18n.t('projectAgent.chat.hint') : i18n.t('shortcuts.composerHint', {
    send: displayShortcut(SEND_SHORTCUTS[sendMessage]),
    newline: displayShortcut(sendMessage === 'enter' ? 'Shift+Enter' : 'Enter'),
  });
  useStopReplyShortcut(onStop, generating && !stopping, textareaRef);
  const prediction = useInputPrediction({ textareaRef, text, setText, surface: 'desktop_bot',
    workspaceId: predictionContext?.workspaceId ?? '', conversationId: predictionContext?.conversationId ?? '',
    contextVersion: predictionContext?.version ?? '', quoteMessageId: predictionContext?.quoteMessageId,
    eligible: !!predictionContext?.eligible && ready && !showModelWait && !submissionLocked && !generating && !modelUpdating && !permissionSaving
      && !uploads.reading && !uploads.attachments.length && !draft.resourceFeedback?.length && !resourceRecipientChanged });
  useLayoutEffect(() => {
    if (!draftRequest || !ready || inputLocked) return;
    // Preparing a follow-up never sends it, discards attachments or replaces an existing draft.
    if (!text.trim() && uploads.attachments.length === 0) {
      setText(draftRequest.text);
      onDraftPrepared?.(draftRequest.id);
    }
    textareaRef.current?.focus();
  }, [draftRequest?.id, ready, inputLocked]);

  function send() {
    if (!ready || showModelWait || submissionLocked || resourceRecipientChanged || !hasContent || tooLong || uploads.isReading()
      || modelUpdating || permissionSaving || composition.active() || prediction.isEditingComposition()) return;
    prediction.invalidate();
    onSend();
  }

  const form = (
    <form
      className={`bot-composer${dragging ? ' is-file-drop' : ''}`}
      onDragOver={event => {
        if (submissionLocked || !event.dataTransfer.types.includes('Files')) return;
        event.preventDefault();
        event.dataTransfer.dropEffect = 'copy';
        setDragging(true);
      }}
      onDragLeave={event => {
        if (!event.currentTarget.contains(event.relatedTarget as Node | null)) setDragging(false);
      }}
      onDrop={event => {
        if (!event.dataTransfer.types.includes('Files')) return;
        event.preventDefault();
        setDragging(false);
        if (!ready || submissionLocked) return;
        uploads.add(Array.from(event.dataTransfer.files));
        textareaRef.current?.focus();
      }}
      onSubmit={(event) => {
        event.preventDefault();
        send();
      }}
    >
      <ResourceFeedbackCards rows={resourceFeedback} botName={botName} conversationId={resourceRecipientConversationId} isZh={i18n.locale.startsWith('zh')}
        onRemove={removeFeedback} />
      {taskRefs.length > 0 ? (
        <div className="bot-composer-task-refs" aria-label={i18n.locale.startsWith('zh') ? '已引用的任务' : 'Referenced tasks'}>
          {taskRefs.map((ref) => (
            <span key={ref.sessionId} className="bot-task-ref-chip">
              <button
                type="button"
                className="bot-task-ref-label"
                onClick={() => onOpenTaskRef?.(ref.sessionId)}
                title={ref.title}
              >
                @ {ref.title}
              </button>
              <button
                type="button"
                className="bot-task-ref-remove"
                aria-label={i18n.locale.startsWith('zh') ? `移除引用 ${ref.title}` : `Remove ${ref.title}`}
                onClick={() => {
                  onDraftChange({ taskRefs: taskRefs.filter((item) => item.sessionId !== ref.sessionId) });
                  textareaRef.current?.focus({ preventScroll: true });
                }}
              >
                <PeerIcon name="close" size={11} />
              </button>
            </span>
          ))}
        </div>
      ) : null}
      {quote ? (
        <QuoteChip
          text={quote}
          prefixLabel={i18n.t('projectAgent.chat.replyingTo')}
          source={quoteSource ?? ''}
          removeLabel={i18n.t('projectAgent.chat.quoteRemove')}
          onRemove={() => { onQuoteRemove(); textareaRef.current?.focus({ preventScroll: true }); }}
          locateLabel={i18n.t('resources.quoteSource')}
          onLocate={onQuoteLocate}
        />
      ) : null}
      <input ref={fileInput} type="file" multiple hidden onChange={event => {
        uploads.add(Array.from(event.target.files ?? []));
        event.target.value = '';
        textareaRef.current?.focus();
      }} />
      {uploads.attachments.length ? <BotAttachments attachments={uploads.attachments} i18n={i18n} onRemove={uploads.remove} /> : null}
      {imageUnsupportedHint && uploads.attachments.some((item) => item.kind === 'image') ? (
        <p className="bot-attachment-warning" role="status">{imageUnsupportedHint}</p>
      ) : null}
      {dragging ? <span className="bot-file-drop-hint" aria-hidden="true">{i18n.t('projectAgent.chat.dropAttachments')}</span> : null}
      <div className="composer-input-field">
        <textarea
          ref={textareaRef}
          value={prediction.editorText}
          disabled={!ready || inputLocked}
          readOnly={readOnly}
          rows={1}
          placeholder={prediction.isPresented && !readOnly ? '' : prompt}
          aria-label={prompt}
          title={sendHint}
          aria-invalid={tooLong}
          aria-describedby={tooLong ? 'bot-input-error' : undefined}
          onChange={prediction.onChange}
          onPaste={event => {
            const files = getClipboardFiles(event.clipboardData.items);
            if (!files.length) return;
            event.preventDefault();
            uploads.add(files);
          }}
          onCompositionStart={event => composition.start(event.currentTarget)}
          onCompositionEnd={event => composition.end(event.currentTarget)}
          onKeyUp={event => composition.keyUp(event.nativeEvent)}
          onBlur={() => composition.reset()}
          onKeyDown={(event) => {
            if (composition.keyDown(event.nativeEvent)) return;
            if (prediction.onKeyDown(event)) return;
            if (isComposerSendKey(event.nativeEvent, sendMessage, isMacShortcuts)) {
              event.preventDefault();
              if (!event.repeat) send();
            }
          }}
        />
        <ComposerInputSuggestion prediction={prediction} text={text} i18n={i18n} />
      </div>
      {tooLong ? <p id="bot-input-error" role="alert">{i18n.t('projectAgent.chat.inputTooLong')}</p> : null}
      {uploads.error ? <p className="bot-attachment-error" role="alert">{uploads.error}</p> : null}
      {uploads.reading ? <p className="bot-attachment-status" role="status">{i18n.t('projectAgent.chat.readingAttachments')}</p> : null}
      <div className="bot-composer-bar">
        <div className="bot-composer-leading">
          <button type="button" className="bot-attach-button" aria-label={i18n.t('projectAgent.chat.attach')}
            title={i18n.t('projectAgent.chat.attach')} disabled={!ready || submissionLocked} onClick={() => fileInput.current?.click()}><PeerIcon name="plus" size={18} /></button>
          {!modelControls ? <p>{sendHint}</p> : null}
          {permissionControls?.(setPermissionSaving)}
          {branchPill}
        </div>
        <div className="bot-composer-actions">
          {showModelWait ? <span className="bot-model-wait" id={modelWaitId} role="status">
            {i18n.t('globalBot.connect.waiting')}
          </span> : null}
          {modelControls}
          {generating ? <button type="button" className="bot-stop-response" disabled={stopping} title={`${i18n.t('projectAgent.chat.stopHint')} (${displayShortcut(FIXED_SHORTCUTS.stop)})`} aria-label={i18n.t(stopping ? 'projectAgent.chat.stopping' : 'projectAgent.chat.stop')} onClick={onStop}><PeerIcon name="stop" size={15} /></button> : null}
          {!generating || hasContent ? <button type="submit" disabled={!ready || showModelWait || submissionLocked || resourceRecipientChanged || !hasContent || tooLong || uploads.reading || modelUpdating || permissionSaving} aria-label={i18n.t('projectAgent.chat.send')} title={i18n.t(showModelWait ? 'globalBot.connect.waiting' : 'projectAgent.chat.send')} aria-describedby={showModelWait ? modelWaitId : undefined}><PeerIcon name="send" size={17} /></button> : null}
        </div>
      </div>
    </form>
  );

  return form;
}
