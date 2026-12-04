import type { I18nRuntime } from '@peer-agent/i18n';
import { PeerIcon } from '../../ui/icons';
import { ApprovalRules } from './ApprovalRules';
import { BrowserControls } from './BrowserControls';

export function BotRulesAndPermissions({ workspaceId, conversationId, i18n, onOpenGlobal }: {
  workspaceId: string;
  conversationId?: string | null;
  i18n: I18nRuntime;
  onOpenGlobal: () => void;
}) {
  const zh = i18n.locale.startsWith('zh');
  return (
    <section className="ws-bot-rules">
      <h2>{i18n.t('workspace.vault')}</h2>
      <ApprovalRules zh={zh} workspaceId={workspaceId} />
      {conversationId && <BrowserControls workspaceId={workspaceId} conversationId={conversationId} zh={zh} />}
      <button type="button" className="matter-text-button" onClick={onOpenGlobal}>
        {zh ? '管理全局规则与全部授权' : 'Manage global rules and all permissions'}
        <PeerIcon name="arrowRight" size={14} />
      </button>
    </section>
  );
}
