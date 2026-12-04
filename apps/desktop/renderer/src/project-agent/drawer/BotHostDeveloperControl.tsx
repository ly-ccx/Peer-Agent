import { useEffect, useState } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { BotListItem } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { Dropdown } from '../../app/components/Dropdown';
import { BotHostControl } from './BotHostControl';

export function BotHostDeveloperControl({ i18n }: { i18n: I18nRuntime }) {
  const [bots, setBots] = useState<readonly BotListItem[]>([]);
  const [workspaceId, setWorkspaceId] = useState('');
  const [request, retry] = useState(0), [failed, setFailed] = useState(false);
  useEffect(() => {
    setFailed(false);
    let live = true;
    void clientApi.projectAgentList().then(result => {
      if (!result.ok) throw Error(result.code);
      if (live) { setBots(result.items ?? []); setWorkspaceId(result.items?.[0]?.workspaceId ?? ''); }
    }).catch(() => { if (live) setFailed(true); });
    return () => { live = false; };
  }, [request]);
  if (failed) return <section className="settings-card"><h3>{i18n.t('projectAgent.host.title')}</h3><p role="alert">{i18n.locale.startsWith('zh') ? '暂不可读' : 'Unavailable'}</p><button type="button" onClick={() => retry(n => n + 1)}>{i18n.t('resources.retryRead')}</button></section>;
  if (!bots.length) return null;
  return <section className="settings-card">
    <Dropdown value={workspaceId} onChange={setWorkspaceId} ariaLabel={i18n.t('projectAgent.host.title')}
      options={bots.map(bot => ({ value: bot.workspaceId, label: bot.profile.displayName }))} />
    <BotHostControl key={workspaceId} workspaceId={workspaceId} i18n={i18n} />
  </section>;
}
