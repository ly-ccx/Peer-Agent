import { PeerIcon } from '../../../ui/icons';
import { useCallback, useState } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';

export type MessageActionId = 'copy' | 'edit' | 'regenerate' | 'delete' | 'branch';

interface MessageActionBarProps {
  readonly role: 'user' | 'assistant' | 'system' | 'tool';
  readonly content: string;
  readonly canEdit: boolean;
  readonly isStreaming: boolean;
  readonly onAction: (action: MessageActionId) => void;
  readonly i18n: I18nRuntime;
}

export function MessageActionBar({
  role,
  content,
  canEdit,
  isStreaming,
  onAction,
  i18n,
}: MessageActionBarProps) {
  const [justCopied, setJustCopied] = useState(false);
  const [confirmingDelete, setConfirmingDelete] = useState(false);

  const handleCopy = useCallback(() => {
    void navigator.clipboard.writeText(content).then(() => {
      setJustCopied(true);
      setTimeout(() => setJustCopied(false), 1500);
    });
  }, [content]);

  // hover 离开操作条时重置确认态，避免确认态残留
  const handleMouseLeave = useCallback(() => {
    setConfirmingDelete(false);
  }, []);

  const handleConfirmDelete = useCallback(() => {
    setConfirmingDelete(false);
    onAction('delete');
  }, [onAction]);

  const copyLabel = justCopied ? i18n.t('chat.message.action.copied') : i18n.t('chat.message.action.copy');
  const hasContent = content.trim().length > 0;
  const canCopy = hasContent;
  const canEditMessage = role === 'user' && canEdit && !isStreaming;
  const canRegenerate = role === 'assistant' && canEdit && !isStreaming;
  const canDelete = canEdit && !isStreaming;
  const canBranch = hasContent && !isStreaming;

  if (!canCopy && !canEditMessage && !canRegenerate && !canDelete && !canBranch) return null;

  return (
    <div className="message-action-bar" onMouseLeave={handleMouseLeave}>
      {canCopy ? (
        <button type="button" onClick={handleCopy} title={copyLabel} aria-label={copyLabel}>
          {justCopied ? (
            <PeerIcon name="check" size={14} />
          ) : (
            <PeerIcon name="copy" size={14} />
          )}
        </button>
      ) : null}
      {canEditMessage ? (
        <button type="button" onClick={() => onAction('edit')} title={i18n.locale.startsWith('zh') ? '编辑消息' : 'Edit message'} aria-label={i18n.locale.startsWith('zh') ? '编辑消息' : 'Edit message'}>
          <PeerIcon name="pencil" size={14} />
        </button>
      ) : null}
      {canRegenerate ? (
        <button type="button" onClick={() => onAction('regenerate')} title={i18n.t('chat.message.action.regenerate')} aria-label={i18n.t('chat.message.action.regenerate')}>
          <PeerIcon name="refresh" size={14} />
        </button>
      ) : null}
      {canBranch ? (
        <button type="button" onClick={() => onAction('branch')} title={i18n.t('chat.message.action.branch')} aria-label={i18n.t('chat.message.action.branch')}>
          <PeerIcon name="gitBranch" size={14} />
        </button>
      ) : null}
      {canDelete ? (
        confirmingDelete ? (
          <span className="message-action-confirm" title={i18n.t('chat.message.confirmDelete')}>
            <button type="button" className="confirm-yes" onClick={handleConfirmDelete}>
              {i18n.t('chat.message.action.delete')}
            </button>
            <button type="button" className="confirm-no" onClick={() => setConfirmingDelete(false)}>
              {i18n.t('share.cancel')}
            </button>
          </span>
        ) : (
          <button type="button" className="danger" onClick={() => setConfirmingDelete(true)} title={i18n.t('chat.message.action.delete')} aria-label={i18n.t('chat.message.action.delete')}>
            <PeerIcon name="trash" size={14} />
          </button>
        )
      ) : null}
    </div>
  );
}
