import type { I18nRuntime } from '@peer-agent/i18n';
import { memo } from 'react';
import type { ChatTranscriptContext } from '../../chat/state/types';
import { PeerIcon } from '../../ui/icons';
import { BotDocumentPreview } from '../conversation/BotDocumentPreview';
import { ReadOnlyConversationView } from '../../app/components/deferredPanels';

export const ConversationSceneDrawer = memo(function ConversationSceneDrawer({
  workspaceId,
  workspacePath,
  conversationId,
  conversationRevision,
  isLive = false,
  title,
  transcriptContext,
  i18n,
  isZh,
  onClose,
  seamless = false,
  active = true,
  task,
}: {
  readonly embedded?: boolean;
  readonly seamless?: boolean;
  readonly active?: boolean;
  readonly isLive?: boolean;
  readonly task?: { readonly sessionId: string; readonly planId: string };
  readonly workspaceId: string;
  readonly workspacePath: string;
  readonly conversationId: string;
  readonly conversationRevision?: string | null;
  readonly title: string;
  readonly transcriptContext?: ChatTranscriptContext;
  readonly i18n: I18nRuntime;
  readonly isZh: boolean;
  readonly onClose: () => void;
  readonly onOpenBot?: () => void;
}) {
  const content = (
    <div className="conversation-chat-drawer-shell" data-seam="user_intervened">
      <div className="conversation-chat-drawer__body">
        <ReadOnlyConversationView
          conversationId={conversationId}
          conversationRevision={conversationRevision}
          workspacePath={workspacePath}
          title={title}
          transcriptContext={transcriptContext}
          showHeader={!seamless}
          externalStreaming={isLive}
          reattachOnActivate={isLive || Boolean(task)}
          isActive={active}
          i18n={i18n}
          isZh={isZh}
          onClose={onClose}
        />
      </div>
    </div>
  );

  if (seamless) {
    return (
      <section className="bot-inline-scene bot-inline-scene--seamless" aria-label={i18n.t('projectAgent.drawer.scene')}>
        <BotDocumentPreview workspaceId={workspaceId} i18n={i18n} task={task}>{content}</BotDocumentPreview>
      </section>
    );
  }
  return (
    <section className="bot-inline-scene" aria-label={i18n.t('projectAgent.drawer.scene')}>
      <header className="bot-inline-scene-heading">
        <button type="button" className="ui-button" onClick={onClose}>
          <PeerIcon name="close" size={14} />{i18n.t('projectAgent.drawer.close')}
        </button>
        <span>{title}</span>
      </header>
      <BotDocumentPreview workspaceId={workspaceId} i18n={i18n} task={task}>{content}</BotDocumentPreview>
    </section>
  );
});
