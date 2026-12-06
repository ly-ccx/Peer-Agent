import type { I18nRuntime } from '@peer-agent/i18n';
import { PeerIcon } from '../../ui/icons';
import { ApprovalRules } from './ApprovalRules';
import { useWorkspaceRead } from './workspaceRead';
import { readWorkspaceBotCatalog } from './workspaceBotCatalog';

export function WorkspaceVault({ i18n, ruleId, onOpenPersonalization }: {
  i18n: I18nRuntime;
  ruleId?: string;
  onOpenPersonalization: () => void;
}) {
  const bots = useWorkspaceRead('bots', readWorkspaceBotCatalog);
  const names = new Map(bots.data?.map(bot => [bot.workspaceId, bot.profile.displayName]));
  return (
    <article className="general-panel settings-flat-page settings-permissions">
      <header className="frost-page-heading">
        <h1>{i18n.t('settings.permissions')}</h1>
        <p>{i18n.t('settings.permissions.description')}</p>
      </header>
      <ApprovalRules zh={i18n.locale.startsWith('zh')} names={names} ruleId={ruleId} />
      {bots.error && <p role="alert">{i18n.t('forms.loadFailed')} <button type="button" className="ui-button" onClick={bots.refresh}>{i18n.t('resources.retryRead')}</button></p>}
      <div className="settings-flat-callout settings-permissions-guidance">
        <p>{i18n.t('settings.permissions.guidance')}</p>
        <button type="button" className="ui-button is-ghost" onClick={onOpenPersonalization}>
          {i18n.t('settings.permissions.personalize')} <PeerIcon name="arrowRight" size={14} />
        </button>
      </div>
    </article>
  );
}
