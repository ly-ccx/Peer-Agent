import { useState } from 'react';
import { ManualModelConnection } from '../../app/components/ManualModelConnection';
import { FALLBACK_CHANNELS } from '../../app/components/modelConnectionDraft';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { OnboardingStep } from './onboardingStep';

export function BotOnboarding({
  step,
  i18n,
  onConnect,
  onCreate, onConnected,
}: {
  readonly step: OnboardingStep;
  readonly i18n: I18nRuntime;
  readonly onConnect: () => void;
  readonly onConnected?: () => Promise<void>;
  readonly onCreate: () => void;
}) {
  const connect = step === 'connect-model';
  const [adding, setAdding] = useState(false);
  const zh = i18n.locale.startsWith('zh');
  if (connect && adding) return <div className="bot-onboarding"><ManualModelConnection inline i18n={i18n} channels={FALLBACK_CHANNELS} onLogin={onConnect}
    onClose={() => setAdding(false)} onSaved={async () => { await onConnected?.(); setAdding(false); }} />
    <button onClick={onConnect}>{zh ? '选择其他服务商' : 'Choose another provider'}</button></div>;
  return (
    <div className="bot-main-empty bot-onboarding">
      <h1>{i18n.t(connect ? 'projectAgent.onboarding.connectTitle' : 'projectAgent.onboarding.createTitle')}</h1>
      <p>{i18n.t(connect ? 'projectAgent.onboarding.connectBody' : 'projectAgent.onboarding.createBody')}</p>
      <button
        type="button"
        className="bot-onboarding-action"
        onClick={connect ? () => setAdding(true) : onCreate}
      >
        {i18n.t(connect ? 'projectAgent.onboarding.connectAction' : 'projectAgent.onboarding.createAction')}
      </button>
    </div>
  );
}
