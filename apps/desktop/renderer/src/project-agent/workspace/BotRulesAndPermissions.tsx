import type { I18nRuntime } from '@peer-agent/i18n';
import { EmptyState } from '../../ui/EmptyState';
import { PeerIcon } from '../../ui/icons';
import { ApprovalRules } from './ApprovalRules';
import { BrowserControls } from './BrowserControls';

export function BotRulesAndPermissions({ workspaceId, conversationId, i18n, onOpenGlobal, onOpenChat }: {
  workspaceId: string;
  conversationId?: string | null;
  i18n: I18nRuntime;
  onOpenGlobal: () => void;
  onOpenChat: () => void;
}) {
  const zh = i18n.locale.startsWith('zh');
  return (
    <section className="ws-bot-rules">
      <ApprovalRules zh={zh} workspaceId={workspaceId} />
      {conversationId ? <BrowserControls workspaceId={workspaceId} conversationId={conversationId} zh={zh} onOpenChat={onOpenChat} />
        : <EmptyState kind="empty" zh={zh} message={zh ? '尚未与该机器人开启对话' : 'You haven’t started a conversation with this bot yet.'}>
          <button type="button" onClick={onOpenChat}>{zh ? '开启对话' : 'Start conversation'}</button>
        </EmptyState>}
      <button type="button" className="matter-text-button bot-permissions-global" onClick={onOpenGlobal}>
        {zh ? '查看全部长期授权' : 'View all standing approvals'}
        <PeerIcon name="arrowUpRight" size={14} />
      </button>
    </section>
  );
}
