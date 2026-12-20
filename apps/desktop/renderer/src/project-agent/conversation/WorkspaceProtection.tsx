import { useEffect, useRef, useState } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import { clientApi } from '../../clientApi';

function focusGrantCard(grantId: string) {
  const card = document.getElementById(`obligation-grant-${grantId}`);
  if (!card) return false;
  card.scrollIntoView({ block: 'nearest' });
  card.focus({ preventScroll: true });
  return true;
}

function isReleased(result: { status?: unknown; releasedCount?: unknown; items?: unknown } | null | undefined) {
  if (!result) return false;
  if (result.status === 'released') return true;
  if (typeof result.releasedCount === 'number' && result.releasedCount > 0) return true;
  return Array.isArray(result.items) && result.items.some((row) => row && typeof row === 'object' && (row as { result?: unknown }).result === 'applied');
}

export function WorkspaceProtection({ workspaceId, claimId, i18n }: {
  readonly workspaceId: string;
  readonly claimId: string;
  readonly i18n: I18nRuntime;
}) {
  const [status, setStatus] = useState<'idle' | 'loading' | 'requested' | 'released' | 'failed'>('idle');
  const started = useRef(false);

  async function review() {
    setStatus('loading');
    try {
      const result = await clientApi.projectAgentRequestClaimClosure({ workspaceId, claimId });
      if (result?.ok) {
        if (isReleased(result)) {
          setStatus('released');
          return;
        }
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

  useEffect(() => {
    if (started.current) return;
    started.current = true;
    void review();
  }, [workspaceId, claimId]);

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
