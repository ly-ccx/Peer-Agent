import { useEffect, useState } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import { engineLabel } from '../../../settings/runtimeCatalog';
import { clientApi } from '../../../clientApi';
import type { SandboxHooks, SandboxStatus, SandboxHookPhase } from '../../../preload/contracts/bootstrapPreloadApi';
import { SecurityReadFailure, SecurityRow, SecuritySection, SecurityStatus } from './SecurityRows';

const phases = [
  ['pre_dispatch', 'sandbox.preDispatch'],
  ['pre_tool_use', 'sandbox.preToolUse'],
  ['post_tool_use', 'sandbox.postToolUse'],
  ['pre_commit', 'sandbox.preCommit'],
  ['pre_handoff', 'sandbox.preHandoff'],
] as const satisfies readonly [SandboxHookPhase, string][];

const sources = {
  global_read_only: 'sandbox.global',
  workspace_reviewed: 'sandbox.workspace',
  bot_policy: 'sandbox.bot',
} as const;

export function SandboxDiagnostics({ i18n }: { i18n: I18nRuntime }) {
  const { t } = i18n;
  const [probe, setProbe] = useState<SandboxStatus | 'failed'>();
  const [hooks, setHooks] = useState<SandboxHooks | 'failed'>();
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    let mounted = true;
    void Promise.resolve().then(() => clientApi.sandboxStatus()).then(
      value => { if (mounted) setProbe(value); },
      () => { if (mounted) setProbe('failed'); },
    );
    void Promise.resolve().then(() => clientApi.sandboxHooksList()).then(
      value => { if (mounted) setHooks(value); },
      () => { if (mounted) setHooks('failed'); },
    );
    return () => { mounted = false; };
  }, [attempt]);

  function retry() {
    if (probe === 'failed') setProbe(undefined);
    if (hooks === 'failed') setHooks(undefined);
    setAttempt(value => value + 1);
  }

  const availability = probe && probe !== 'failed' ? probe.probe.availability : undefined;
  const kernel = !availability ? undefined
    : availability === 'verified_full' ? 'sandbox.full'
    : 'unavailable' in availability ? 'sandbox.unavailable'
    : availability.partial_or_unavailable.reason === 'seatbelt_single_process_only' ? 'sandbox.seatbelt'
    : 'sandbox.partial';

  return <SecuritySection title={t('sandbox.title')}>
    {(probe === 'failed' || hooks === 'failed') && <SecurityReadFailure i18n={i18n} onRetry={retry} />}
    {(!probe || !hooks) && <p className="security-feedback" role="status">{t('security.loading')}</p>}
    {probe && probe !== 'failed' && kernel && <>
      <SecurityRow title={t('sandbox.kernel')} description={t('sandbox.kernelHint')}
        action={<SecurityStatus tone={availability === 'verified_full' ? 'ok' : 'warn'}>{t(kernel)}</SecurityStatus>} />
      <SecurityRow title={t('sandbox.shell', { engine: engineLabel('claude_code', i18n.locale.startsWith('zh')) })} description={t('sandbox.shellHint')}
        action={<SecurityStatus tone={probe.claudeShell.enabled ? 'ok' : 'muted'}>
          {t(probe.claudeShell.enabled ? 'sandbox.shellOn' : 'sandbox.shellOff')}
        </SecurityStatus>} />
      <SecurityRow title={t('sandbox.egress')} description={t('sandbox.egressHint')}
        action={<SecurityStatus tone={probe.claudeShell.checks.egress.verified ? 'ok' : 'warn'}>
          {t(probe.claudeShell.checks.egress.verified ? 'sandbox.egressVerified' : 'sandbox.egressUnverified')}
        </SecurityStatus>} />
    </>}
    {hooks && hooks !== 'failed' && <SecurityRow title={t('sandbox.hooks')} description={t('sandbox.priorities')}>
      <ul className="security-list">
        {phases.map(([phase, label]) => {
          const active = hooks.layers.filter(layer => sources[layer.source] && layer.rules.some(rule => rule.phase === phase));
          return <li key={phase}>
            <SecurityStatus tone={active.length ? 'ok' : 'muted'}>{t(label)}</SecurityStatus>
            <span className="security-secondary">{active.length
              ? `${active.map(layer => t(sources[layer.source])).join(' · ')} · ${t('sandbox.hookEnabled')}`
              : t('sandbox.hookMissing')}</span>
          </li>;
        })}
      </ul>
    </SecurityRow>}
  </SecuritySection>;
}
