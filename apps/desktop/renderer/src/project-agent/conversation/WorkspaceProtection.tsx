import { useState } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import { clientApi } from '../../clientApi';

function focusGrantCard(grantId: string) {
  const card = document.getElementById(`obligation-grant-${grantId}`);
  if (!card) return false;
  card.scrollIntoView({ block: 'nearest' });
  card.focus({ preventScroll: true });
  return true;
}

export function WorkspaceProtection({ workspaceId, claimId, i18n }: {
  readonly workspaceId: string;
  readonly claimId: string;
  readonly i18n: I18nRuntime;
}) {
  const [status, setStatus] = useState<'idle' | 'loading' | 'requested' | 'released' | 'failed'>('idle');

  async function review() {
    setStatus('loading');
    try {
      const result = await clientApi.projectAgentRequestClaimClosure({ workspaceId, claimId });
      if (result?.ok) {
        setStatus('requested');
        const grantId = typeof result.grantId === 'string' ? result.grantId : '';
        if (grantId) {
          // The dock card may arrive on the obligationGrants notification after this return.
          if (!focusGrantCard(grantId)) {
            window.setTimeout(() => { focusGrantCard(grantId); }, 50);
            window.setTimeout(() => { focusGrantCard(grantId); }, 250);
          }
        }
        return;
      }
      setStatus((result?.code || result?.error) === 'claim_already_released' ? 'released' : 'failed');
    } catch {
      setStatus('failed');
    }
  }

  return <div className="bot-task-claim-release">
    <p>{i18n.t('projectAgent.direct.legacyClaimBlocked')}</p>
    {status !== 'released' && <button type="button" className="ui-button is-compact" disabled={status === 'loading'} onClick={() => void review()}>
      {i18n.t('projectAgent.direct.legacyClaimReview')}
    </button>}
    {status === 'requested' && <p role="status">{i18n.t('projectAgent.direct.legacyClaimRequested')}</p>}
    {status === 'released' && <p role="status">{i18n.t('projectAgent.direct.legacyClaimReleased')}</p>}
    {status === 'failed' && <p role="alert">{i18n.t('projectAgent.direct.legacyClaimUnavailable')}</p>}
  </div>;
}
