import { useId, useState } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import { Switch } from '../../ui/boolean-controls/Switch';
import { busError } from './presentation';
import { useBotBusState } from './useBotBusState';
import '../styles/bot-bus.css';

export function BusMuteSetting({ i18n, workspaceId, variant }: {
  readonly i18n: I18nRuntime;
  readonly workspaceId?: string;
  readonly variant: 'general' | 'drawer' | 'popover';
}) {
  const id = useId();
  const { snapshot, error, savingMute, reload, setMute } = useBotBusState();
  const [failed, setFailed] = useState<string | null>(null);
  const globalMuted = snapshot?.mutes.includes('*') ?? false;
  const checked = workspaceId ? !snapshot?.mutes.includes(workspaceId) : globalMuted;
  const title = i18n.t(workspaceId ? 'projectAgent.bus.allow'
    : variant === 'popover' ? 'projectAgent.bus.popoverMute' : 'projectAgent.bus.globalMute');
  const feedback = failed ?? (variant === 'popover' ? null : error);
  const className = variant === 'general' ? 'general-setting-row'
    : variant === 'drawer' ? 'bot-settings-row bot-settings-toggle-row' : 'bot-bus-popover-mute';

  return (
    <div className={className}>
      <div className={variant === 'general' ? 'general-setting-copy' : undefined}>
        {variant === 'general' ? <h3><label htmlFor={id}>{title}</label></h3> : <label htmlFor={id}>{title}</label>}
        {variant !== 'popover' && <p id={id + '-hint'}>{i18n.t(workspaceId ? 'projectAgent.bus.allowHint' : 'projectAgent.bus.globalMuteHint')}</p>}
        {workspaceId && globalMuted && <p>{i18n.t('projectAgent.bus.globalPaused')}</p>}
        {savingMute && <p role="status">{i18n.t('projectAgent.bus.saving')}</p>}
        {feedback && <p id={id + '-status'} role="status" className="bot-bus-status">
          {busError(feedback, i18n)}{' '}
          <button type="button" className="bot-bus-action" onClick={() => { setFailed(null); void reload(); }}>
            {i18n.t('projectAgent.bus.retry')}
          </button>
        </p>}
      </div>
      <Switch id={id} checked={checked} disabled={!snapshot || Boolean(error) || savingMute}
        aria-describedby={[variant !== 'popover' && id + '-hint', feedback && id + '-status'].filter(Boolean).join(' ') || undefined}
        onCheckedChange={async next => {
          setFailed(null);
          const result = await setMute(workspaceId, workspaceId ? !next : next);
          if (!result.ok) setFailed(result.code);
        }}
      />
    </div>
  );
}
