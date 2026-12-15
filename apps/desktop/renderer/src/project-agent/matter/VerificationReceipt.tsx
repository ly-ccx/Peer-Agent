import type { I18nRuntime } from '@peer-agent/i18n';
import type { MatterVerificationReceipt } from '@peer-agent/protocol';
import { PeerIcon } from '../../ui/icons';
import type { MatterTarget } from '../state/botNavigationState';

export function VerificationReceipt({ receipt, label, i18n, onOpen }: {
  receipt: MatterVerificationReceipt;
  label: string;
  i18n: I18nRuntime;
  onOpen?: (target: MatterTarget) => void;
}) {
  const { matterId, number, title, noCodeChanges, replyMessageId, summary } = receipt;
  const zh = i18n.locale.startsWith('zh');
  const link = replyMessageId ? (zh ? '查看收尾回复' : 'View reply') : (zh ? '查看任务书' : 'View task');
  return <article className="verification-receipt" data-verification-receipt={matterId}>
    <header>
      <strong>#{number} · {i18n.t('projectAgent.chat.work.verificationFailed')}</strong>
      {onOpen && <button type="button" className="matter-text-button" onClick={() => onOpen({
        matterId, number, title, ...(replyMessageId ? { dossier: 'timeline', replyTarget: { id: replyMessageId } } : { dossier: 'report' }),
      })}>{link} <PeerIcon name="chevronRight" size={12} /></button>}
    </header>
    <p>{title}{noCodeChanges && (zh ? ' · 本轮没有产生代码改动' : ' · No code changes in this run')}</p>
    {replyMessageId && summary && <div><strong>{label}</strong>　{summary}</div>}
  </article>;
}
