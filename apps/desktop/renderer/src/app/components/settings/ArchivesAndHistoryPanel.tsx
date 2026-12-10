import { useId, useState } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import { HistorySheet } from '../../../project-agent/HistorySheet';
import { readWorkspaceBotCatalog } from '../../../project-agent/workspace/workspaceBotCatalog';
import { useWorkspaceRead } from '../../../project-agent/workspace/workspaceRead';
import { ChoiceStrip } from '../../../ui/forms/ChoiceStrip';
import { ArchivedConversationsPanel } from '../ArchivedConversationsPanel';

type HistoryTab = 'archived' | 'history';

export function ArchivesAndHistoryPanel({ i18n, onConversationsChanged, onContinued }: {
  i18n: I18nRuntime;
  onConversationsChanged?: () => void | Promise<void>;
  onContinued: (workspaceId: string) => void;
}) {
  const id = useId();
  const [tab, setTab] = useState<HistoryTab>('archived');
  return (
    <article className="general-panel settings-flat-page settings-archives">
      <header className="frost-page-heading">
        <h1>{i18n.t('settings.archive')}</h1>
        <p>{i18n.t('settings.archive.description')}</p>
      </header>
      <ChoiceStrip className="settings-segmented" label={i18n.t('settings.archive')} idPrefix={id} panelId={id} value={tab} onChange={setTab}
        options={[
          { value: 'archived', label: i18n.t('settings.archive.saved') },
          { value: 'history', label: i18n.t('settings.archive.unscoped') },
        ]} />
      <div id={id} role="tabpanel" aria-labelledby={`${id}-tab-${tab}`}>
        <div hidden={tab !== 'archived'}>
          <ArchivedConversationsPanel i18n={i18n} onConversationsChanged={onConversationsChanged} />
        </div>
        {tab === 'history' && <UnassignedHistory i18n={i18n} onContinued={onContinued} />}
      </div>
    </article>
  );
}

function UnassignedHistory({ i18n, onContinued }: {
  i18n: I18nRuntime;
  onContinued: (workspaceId: string) => void;
}) {
  const bots = useWorkspaceRead('bots', readWorkspaceBotCatalog);
  return <>
    {bots.error && <p role="alert">{i18n.t('forms.loadFailed')} <button type="button" className="ui-button" onClick={bots.refresh}>{i18n.t('resources.retryRead')}</button></p>}
    <HistorySheet open unscoped embedded i18n={i18n} onContinued={onContinued}
      bots={bots.data?.map(bot => ({ workspaceId: bot.workspaceId, displayName: bot.profile.displayName }))} />
  </>;
}
