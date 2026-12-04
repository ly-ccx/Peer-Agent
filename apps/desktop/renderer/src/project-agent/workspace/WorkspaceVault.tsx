import { EmptyState } from '../../ui/EmptyState';
import { BrowserControls } from './BrowserControls';
import { isGlobalBotProfile } from '@peer-agent/protocol';
import type { I18nRuntime } from '@peer-agent/i18n';
import { useState } from 'react';
import { MotionDetails } from '../../app/components/MotionDetails';
import { clientApi } from '../../clientApi';
import { useUnsavedChanges } from '../../ui/forms/UnsavedChanges';
import { PeerIcon } from '../../ui/icons';
import { MemoryTab } from '../drawer/MemoryTab';
import { ApprovalRules } from './ApprovalRules';
import { collectPages, useWorkspaceRead } from './workspaceRead';

const globalRules = async () => {
  const result = await clientApi.projectAgentWorkspaceRequest('vault.global_rules.get', {});
  if (!result.ok) throw new Error(result.code);
  return result;
};
const templates = () =>
  collectPages(cursor => clientApi.projectAgentWorkspaceRequest('vault.templates.list', { cursor }));
const botCatalog = async () => {
  const result = await clientApi.projectAgentList();
  if (!result.ok) throw new Error(result.code);
  return result.items ?? [];
};

export function WorkspaceVault({ i18n, ruleId, onOpenBot }: { onOpenBot: (workspaceId: string) => void; i18n: I18nRuntime; ruleId?: string }) {
  const zh = i18n.locale.startsWith('zh');
  const [profileOwner, setProfileOwner] = useState('');
  const [memoryOpen, setMemoryOpen] = useState(false);
  const bots = useWorkspaceRead('bots', botCatalog);
  const profileBot = bots.data?.find(bot => bot.workspaceId === profileOwner);
  const globalBot = bots.data?.find(bot => isGlobalBotProfile(bot.profile));
  const names = new Map(bots.data?.map(bot => [bot.workspaceId, bot.profile.displayName]));
  const [draft, setDraft] = useState<{ content: string; revision: string }>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const global = useWorkspaceRead('global', globalRules, clientApi.onProjectAgentVaultChanged);
  const library = useWorkspaceRead('templates', templates, clientApi.onProjectAgentVaultChanged);
  async function saveRules() {
    if (!draft || busy) return false;
    setBusy(true);
    setError('');
    try {
      const result = await clientApi.projectAgentWorkspaceRequest('vault.global_rules.set', {
        content: draft.content,
        expectedRevision: draft.revision,
        operationId: crypto.randomUUID(),
      });
      if (!result.ok) throw new Error(result.code);
      setDraft(undefined);
      global.refresh();
      return true;
    } catch (e) {
      setError(String(e));
      return false;
    } finally {
      setBusy(false);
    }
  }
  useUnsavedChanges({ dirty: Boolean(draft), busy, save: saveRules, discard: () => setDraft(undefined) });
  return (
    <article className="ws-paper ws-settings-rules">
      <h2>{i18n.t('workspace.vault')}</h2>
      <section>
        <header className="ws-global-rule-heading"><h3>{zh ? '全局规则' : 'Global rules'}</h3>
          <small>{zh ? '适用于本机所有项目机器人' : 'Applies to every project bot on this device'}</small></header>
        {global.data && (
          <>
            <textarea
              aria-label={zh ? '全局规则' : 'Global rules'}
              rows={4}
              value={draft?.content ?? global.data.content}
              disabled={busy}
              onChange={e => setDraft({ revision: draft?.revision ?? global.data!.revision, content: e.target.value })}
            />
            <button type="button" disabled={!draft || busy} onClick={() => void saveRules()}>
              {zh ? '保存规则' : 'Save rules'}
            </button>
          </>
        )}
        {(error || global.error) && <p role="alert">{error || global.error}</p>}
        {global.error && <button type="button" onClick={global.refresh}>{i18n.t('resources.retryRead')}</button>}
      </section>
      <ApprovalRules zh={zh} names={names} ruleId={ruleId} />
      <section>
        <h3>{zh ? '浏览器' : 'Browser'}</h3>
        <label>{zh ? '所属机器人' : 'Profile owner'} <select value={profileOwner} onChange={e => setProfileOwner(e.target.value)}>
          <option value="">{zh ? '选择机器人' : 'Choose a Bot'}</option>
          {bots.data?.map(bot => <option value={bot.workspaceId} key={bot.workspaceId}>{bot.profile.displayName}</option>)}
        </select></label>
        {profileBot?.profile.agentConversationId && <BrowserControls key={profileOwner} workspaceId={profileOwner}
          conversationId={profileBot.profile.agentConversationId} zh={zh} onOpenChat={() => onOpenBot(profileOwner)} />}
        {profileBot && !profileBot.profile.agentConversationId && <EmptyState kind="empty" zh={zh}
          message={zh ? '尚未与该机器人开启对话' : 'You haven’t started a conversation with this bot yet.'}>
          <button type="button" onClick={() => onOpenBot(profileOwner)}>{zh ? '开启对话' : 'Start conversation'}</button>
        </EmptyState>}
        {bots.error && <p role="alert">{bots.error} <button type="button" onClick={bots.refresh}>{i18n.t('resources.retryRead')}</button></p>}
      </section>
      <section>
        <h3>{zh ? '共享模板' : 'Shared templates'}</h3>
        {library.data?.map(template => (
          <div className="ws-line" key={template.id}>
            {template.title}
            <small>{template.revision}</small>
          </div>
        ))}
        {library.data?.length === 0 && <p>{zh ? '暂无共享模板' : 'No shared templates'}</p>}
        {library.error && <p role="alert">{library.error} <button type="button" onClick={library.refresh}>{i18n.t('resources.retryRead')}</button></p>}
      </section>
      {globalBot && <MotionDetails open={memoryOpen} onToggle={event => setMemoryOpen(event.currentTarget.open)}>
        <summary><PeerIcon name="chevronRight" size={13} />{i18n.t('globalBot.memory.title')}</summary>
        {memoryOpen && <MemoryTab key={globalBot.workspaceId} workspaceId={globalBot.workspaceId} global i18n={i18n} controlsInitiallyOpen />}
      </MotionDetails>}
    </article>
  );
}
