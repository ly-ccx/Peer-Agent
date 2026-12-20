import { createContext, memo, useContext, useEffect, useMemo, type ReactNode } from 'react';
import type { LocalAccessLevel } from '@peer-agent/protocol';
import type { I18nRuntime } from '@peer-agent/i18n';
import { Dropdown } from '../app/components/Dropdown';
import { ACCESS_LEVELS, accessLevelLabel, accessLevelMenuDescription, accessLevelTitle, isLocalAccessLevel } from '../chat/state/preferences';
import { PeerIcon } from '../ui/icons';
import { useBotAccessPolicy } from './state/useBotAccessPolicy';
import './styles/bot-access-control.css';

const ACCESS_ICONS = { ask_before_local: 'hand', session_local: 'terminal', full_local: 'shieldAlert', restricted_local: 'hand' } as const;

type Access = ReturnType<typeof useBotAccessPolicy>;
const BotAccessContext = createContext<{ workspaceId?: string; access: Access } | null>(null);

export function BotAccessPolicyScope({ workspaceId, children }: { workspaceId?: string; children: ReactNode }) {
  const access = useBotAccessPolicy({ workspaceId });
  const value = useMemo(() => ({ workspaceId, access }), [workspaceId, access]);
  return <BotAccessContext.Provider value={value}>{children}</BotAccessContext.Provider>;
}

type AccessProps = {
  readonly workspaceId: string;
  readonly i18n: I18nRuntime;
  readonly onSavingChange?: (saving: boolean) => void;
  readonly variant?: 'segments';
};

export const BotAccessControl = memo(function BotAccessControl(props: AccessProps) {
  const shared = useContext(BotAccessContext);
  return shared && shared.workspaceId === props.workspaceId
    ? <AccessField {...props} access={shared.access} />
    : <StandaloneAccessField {...props} />;
});

function StandaloneAccessField(props: AccessProps) {
  const access = useBotAccessPolicy({ workspaceId: props.workspaceId });
  return <AccessField {...props} access={access} />;
}

function AccessField({ i18n, variant, onSavingChange, access }: AccessProps & { access: Access }) {
  useEffect(() => { onSavingChange?.(access.busy); }, [onSavingChange, access.busy]);
  const isZh = i18n.locale.startsWith('zh');
  const level = access.view?.policy?.accessLevel;
  const disabled = access.loading || access.error || access.busy || !level || access.view?.inherited;
  const retry = access.error ? <button type="button" className="bot-access-retry" role="alert" title={i18n.t('projectAgent.access.failed')}
    onClick={() => void access.refresh()}>{i18n.t('projectAgent.access.retry')}</button> : null;
  const change = (value: LocalAccessLevel) => {
    onSavingChange?.(true);
    void access.save(value);
  };

  if (variant === 'segments') return (
    <section className="bot-access-segments" aria-busy={access.busy || access.loading}>
      <h2 className="bot-settings-heading">{i18n.t('projectAgent.access.default')}</h2>
      <div className="bot-access-sheet">
        <fieldset className="bot-access-options" aria-label={i18n.t('projectAgent.access.label')} disabled={disabled}>
          {ACCESS_LEVELS.map(value => <label key={value}>
            <input type="radio" name="bot-drawer-access" value={value} checked={level === value} onChange={() => change(value)} />
            <span>{accessLevelLabel(value, isZh)}</span>
          </label>)}
        </fieldset>
        <p>{level ? accessLevelTitle(level, isZh) : i18n.t('projectAgent.access.loading')}</p>
        {retry}
      </div>
    </section>
  );

  return <div className="bot-access-control" aria-busy={access.busy}>
    <Dropdown className="composer-dropdown bot-access-picker" value={access.view?.policy?.accessLevel ?? ''}
      triggerLabel={access.view?.policy ? accessLevelLabel(access.view.policy.accessLevel, isZh) : undefined}
      prefix={access.view?.policy ? <PeerIcon name={ACCESS_ICONS[access.view.policy.accessLevel]} size={16} /> : undefined}
      menuLabel={i18n.t('projectAgent.access.label')}
      options={ACCESS_LEVELS.map(level => ({ value: level, label: accessLevelLabel(level, isZh),
        description: accessLevelMenuDescription(level, isZh), icon: <PeerIcon name={ACCESS_ICONS[level]} size={20} />,
        tone: level === 'full_local' ? 'danger' : undefined }))}
      placeholder={i18n.t('projectAgent.access.loading')}
      disabled={disabled}
      ariaLabel={i18n.t('projectAgent.access.label')} title={i18n.t('projectAgent.access.scope')} menuPlacement="up"
      onChange={value => { if (isLocalAccessLevel(value)) change(value); }} />
    {retry}
  </div>;
}
