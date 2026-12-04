import { CopyButton } from '../../ui/CopyButton';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { Status } from './remoteAccessPresentation';

export function RemoteAccessPairing({ pairing, i18n }: {
  pairing: NonNullable<Status['pairing']>; i18n: I18nRuntime;
}) {
  const t = i18n.t, zh = i18n.locale.startsWith('zh');
  const remaining = pairing.expiresAt - Date.now();
  return <section className="remote-access-card remote-access-pairing">
    <h3>{t('remoteAccess.pairTitle')}</h3><p>{zh ? '复制配对信息，粘贴到设备页面完成配对。' : 'Paste the pairing information on the devices page.'}</p>
    {remaining > 0 && <CopyButton zh={zh} text={JSON.stringify({challengeId:pairing.challengeId, pairingKey:pairing.pairingKey})}
      label={zh ? '复制配对信息' : 'Copy pairing information'} showLabel />}
    <p role="status">{remaining <= 0 ? t('remoteAccess.expired') : t('remoteAccess.remaining', { minutes: Math.max(1, Math.ceil(remaining / 60000)) })}</p>
  </section>;
}
