import { useState } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import { PeerIcon } from '../../ui/icons';
import { ApprovalCardFooter, ApprovalCardHeading } from './ApprovalCardChrome';
import { clientApi } from '../../clientApi';
import '../styles/obligation-grant-card.css';

export interface ObligationGrantItem {
  readonly sessionId: string;
  readonly title?: string;
  readonly shortId?: string;
  readonly gaps?: readonly string[];
  readonly actions?: readonly string[];
  readonly resourceRef?: string;
  readonly unknownCallIds?: readonly string[];
  /** ADR 127: advisory host reconciliation facts, read fresh per list; never authorization. */
  readonly unknownOutcome?: {
    readonly policyTier: string;
    readonly reconciliation: { readonly eligible: boolean; readonly verdict?: string; readonly evidenceDigest?: string; readonly reason?: string };
  };
}

export interface ObligationGrantView {
  readonly grantId: string;
  readonly status: string;
  readonly items: readonly ObligationGrantItem[];
}

export interface ObligationWriterState {
  readonly ok: boolean;
  readonly code?: string | null;
  readonly check?: string | null;
  readonly seal?: string | null;
  readonly change?: string | null;
  readonly file?: string | null;
}

const GAP_LABELS: Record<string, 'projectAgent.workPanel.gapHostEpoch' | 'projectAgent.workPanel.gapOwnership' | 'projectAgent.workPanel.gapRegistration' | 'projectAgent.workPanel.gapRecorder' | 'projectAgent.workPanel.gapUnknownCalls' | 'projectAgent.workPanel.gapHandles'> = {
  host_epoch_mismatch: 'projectAgent.workPanel.gapHostEpoch',
  ownership_unknown: 'projectAgent.workPanel.gapOwnership',
  dispatch_registration_absent: 'projectAgent.workPanel.gapRegistration',
  no_recorder_tuple: 'projectAgent.workPanel.gapRecorder',
  unknown_calls: 'projectAgent.workPanel.gapUnknownCalls',
  open_handles: 'projectAgent.workPanel.gapHandles',
};

function gapLabel(gap: string, i18n: I18nRuntime) {
  const key = GAP_LABELS[gap];
  return key ? i18n.t(key) : gap;
}

function itemLabel(item: ObligationGrantItem, i18n: I18nRuntime) {
  if (item.title) return item.title;
  return i18n.t('projectAgent.workPanel.obligationShort', { id: item.shortId || item.sessionId.slice(0, 8) });
}

export function ObligationGrantCard({ grant, submitting, blocked, i18n, onConfirm, onReject, workspaceId }: {
  readonly grant: ObligationGrantView;
  readonly submitting: boolean;
  readonly blocked: ObligationWriterState | null;
  readonly i18n: I18nRuntime;
  readonly onConfirm: (grantId: string) => void;
  readonly onReject: (grantId: string) => void;
  readonly workspaceId?: string;
}) {
  const [collapsed, setCollapsed] = useState(false);
  const [delegation, setDelegation] = useState<'idle' | 'pending' | 'done' | { error: string }>('idle');
  const gaps = grant.items.flatMap(item => (item.gaps || []).map(gap => ({ sessionId: item.sessionId, gap })));
  const releases = grant.items.some(item => (item.actions || []).includes('close_claim'));
  const disabled = submitting || blocked != null;
  const zh = i18n.locale.startsWith('zh');
  const title = i18n.t('projectAgent.workPanel.obligationTitle', { count: grant.items.length });
  const consequence = i18n.t(releases ? 'projectAgent.workPanel.obligationConsequenceRelease'
    : 'projectAgent.workPanel.obligationConsequence');
  const tone = releases ? 'danger' : 'warning';
  // ADR 127 §5.4: the in-card delegation entry appears only where host evidence is complete.
  const reconciled = grant.items.find(item => (item.actions || []).includes('close_claim')
    && item.unknownOutcome?.reconciliation?.eligible === true) || null;
  const delegated = delegation === 'done' || grant.items.some(item => item.unknownOutcome?.policyTier === 'bot_verified');
  async function delegate() {
    if (!workspaceId || delegation === 'pending') return;
    setDelegation('pending');
    try {
      const result = await clientApi.projectAgentSetUnknownOutcomePolicy({ workspaceId, tier: 'bot_verified' });
      if (!result?.ok) { setDelegation({ error: result?.code || 'UNAVAILABLE' }); return; }
      setDelegation('done');
    } catch { setDelegation({ error: 'UNAVAILABLE' }); }
  }
  return <article id={`obligation-grant-${grant.grantId}`} tabIndex={-1} className="approval-card obligation-grant-card"
    data-grant-id={grant.grantId} data-blocked={blocked ? 'true' : 'false'} data-tone={tone} aria-busy={submitting} aria-label={title}>
    <div className="approval-card-main">
      <ApprovalCardHeading title={title} icon="listPanel" tone={tone} subtitle={consequence}
        control={<button type="button" className="approval-card-disclosure" aria-expanded={!collapsed}
          onClick={() => setCollapsed(value => !value)}>
          {i18n.t(collapsed ? 'projectAgent.workPanel.obligationExpand' : 'projectAgent.workPanel.obligationCollapse')}
          <PeerIcon name={collapsed ? 'chevronDown' : 'chevronUp'} size={12} />
        </button>} />
      {!collapsed && <ul className="approval-card-target">{grant.items.map(item => <li key={item.sessionId}>{itemLabel(item, i18n)}
        {(item.actions || []).includes('close_claim') ? <span className="obligation-grant-release">{i18n.t('projectAgent.workPanel.obligationReleaseItem')}</span> : null}
        {item.resourceRef && <div><code>{item.resourceRef.replace(/^(directory|file):/, '')}</code></div>}
        {item.unknownCallIds?.length ? <div>{i18n.t('projectAgent.drawer.claimClosedUnknown', { calls: item.unknownCallIds.join(', ') })}</div> : null}
      </li>)}</ul>}
      {reconciled ? <p className="obligation-grant-reconciliation" role="status">{i18n.t(reconciled.unknownOutcome!.reconciliation!.verdict === 'no_effect_observed'
        ? 'projectAgent.workPanel.obligationVerdictNoEffect'
        : 'projectAgent.workPanel.obligationVerdictObserved')}</p> : null}
      {delegated ? <p className="obligation-grant-delegated" role="status">{i18n.t('projectAgent.workPanel.obligationDelegationDone')}</p>
        : reconciled && workspaceId ? <div className="obligation-grant-delegation">
          <button type="button" className="ui-button is-compact" disabled={delegation === 'pending'} onClick={() => { void delegate(); }}>
            {i18n.t('projectAgent.workPanel.obligationDelegationAction')}
          </button>
          {typeof delegation === 'object' ? <p role="alert">{i18n.t('projectAgent.workPanel.obligationDelegationFailed')}<span className="obligation-grant-code">{delegation.error}</span></p> : null}
        </div> : null}
      {gaps.length ? <details className="obligation-grant-details">
        <summary><PeerIcon name="chevronRight" size={12} />{i18n.t('projectAgent.workPanel.obligationDetails')}</summary>
        <ul>{gaps.map(item => <li key={`${item.sessionId}:${item.gap}`}>{gapLabel(item.gap, i18n)}</li>)}</ul>
      </details> : null}
      {blocked ? <p className="obligation-grant-blocked" role="status">{i18n.t('projectAgent.workPanel.obligationBlocked')}<span className="obligation-grant-code">{blocked.code}</span></p> : null}
    </div>
    <ApprovalCardFooter scope={zh ? '仅对这批任务生效' : 'Applies only to these tasks'}>
      <button type="button" data-variant="deny" disabled={disabled} onClick={() => onReject(grant.grantId)}>
        {i18n.t('projectAgent.workPanel.obligationReject')}
      </button>
      <button type="button" data-variant="primary" disabled={disabled} onClick={() => onConfirm(grant.grantId)}>
        {i18n.t(releases ? 'projectAgent.workPanel.obligationConfirmRelease' : 'projectAgent.workPanel.obligationConfirm')}
      </button>
    </ApprovalCardFooter>
  </article>;
}

export function ObligationGrantList({ grants, error, writer = null, submittingId, i18n, onConfirm, onReject, onRetry, variant = 'chat', workspaceId }: {
  readonly grants: readonly ObligationGrantView[];
  readonly error: string | null;
  readonly writer?: ObligationWriterState | null;
  readonly submittingId: string | null;
  readonly i18n: I18nRuntime;
  readonly onConfirm: (grantId: string) => void;
  readonly onReject: (grantId: string) => void;
  readonly onRetry: () => void;
  readonly variant?: 'chat' | 'panel';
  readonly workspaceId?: string;
}) {
  if (!grants.length && !error) return null;
  const blocked = writer && writer.ok === false ? writer : null;
  if (variant === 'panel') {
    return <div className="obligation-grant-entries" data-obligation-count={grants.length}>
      {grants.map(grant => <button key={grant.grantId} type="button" className="obligation-grant-entry" onClick={() => {
        const card = document.getElementById(`obligation-grant-${grant.grantId}`);
        card?.scrollIntoView({ block: 'nearest' });
        if (card instanceof HTMLElement) card.focus();
      }}>{i18n.t('projectAgent.workPanel.obligationEntry', { count: grant.items.length })}</button>)}
      {blocked ? <p className="obligation-grant-blocked" role="status">{blocked.code}</p> : null}
    </div>;
  }
  return <div className="obligation-grant-dock" data-obligation-count={grants.length}>
    {error ? <div className="obligation-grant-error" role="alert">
      <p>{i18n.t('projectAgent.workPanel.obligationError')}</p>
      <p className="obligation-grant-code">{error}</p>
      <button type="button" className="ui-button is-compact" onClick={onRetry}>{i18n.t('projectAgent.workPanel.obligationRetry')}</button>
    </div> : null}
    {grants.map(grant => <ObligationGrantCard key={grant.grantId} grant={grant} submitting={submittingId === grant.grantId} blocked={blocked}
      i18n={i18n} onConfirm={onConfirm} onReject={onReject} workspaceId={workspaceId} />)}
  </div>;
}
