import { useId } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import { Switch } from '../ui/boolean-controls/Switch';
import { readGlobalBotPreferences, updateGlobalBotPreference, useGlobalBotPreferences } from './state/globalBotPreferences';

export function GlobalBotPreferenceRows({ i18n, drawer = false }: { i18n: I18nRuntime; drawer?: boolean }) {
  const { preferences, saving, error } = useGlobalBotPreferences();
  const id = useId();
  const controls = [
    {
      key: 'visible' as const,
      label: i18n.t(drawer ? 'globalBot.settings.hide' : 'globalBot.settings.show'),
      hint: i18n.t('globalBot.settings.visibilityHint'),
      checked: preferences ? (drawer ? !preferences.visible : preferences.visible) : false,
      disabled: !preferences || saving,
      update: (value: boolean) => updateGlobalBotPreference('visible', drawer ? !value : value),
    },
    {
      key: 'pinned' as const,
      label: i18n.t(drawer ? 'globalBot.settings.drawerPin' : 'globalBot.settings.pin'),
      hint: preferences?.visible ? undefined : i18n.t('globalBot.settings.pinDisabled'),
      checked: preferences?.pinned ?? false,
      disabled: !preferences?.visible || saving,
      update: (value: boolean) => updateGlobalBotPreference('pinned', value),
    },
  ];
  return <div aria-busy={saving} className="global-bot-preferences">
    {(drawer ? [...controls].reverse() : controls).map(control => {
      const controlId = `${id}-${control.key}`;
      const hintId = control.hint ? `${controlId}-hint` : undefined;
      return <div key={control.key} className={drawer ? 'bot-settings-row bot-settings-toggle-row' : 'general-setting-row'}>
        <div className={drawer ? 'bot-settings-preference-copy' : 'general-setting-copy'}>
          {drawer ? <label htmlFor={controlId}>{control.label}</label> : <h3><label htmlFor={controlId}>{control.label}</label></h3>}
          {control.hint ? <p id={hintId} className={drawer ? 'bot-drawer-note' : undefined}>{control.hint}</p> : null}
        </div>
        <Switch id={controlId} aria-describedby={hintId} checked={control.checked} disabled={control.disabled}
          onCheckedChange={value => { void control.update(value); }} />
      </div>;
    })}
    {saving || error ? <p role="status" className="bot-drawer-note">
      {i18n.t(saving ? 'forms.saving' : error === 'conflict' ? 'globalBot.settings.conflict' : 'globalBot.settings.unavailable')}
      {error === 'unavailable' && !saving ? <button type="button" className="ui-button" onClick={() => void readGlobalBotPreferences()}>
        {i18n.t('projectAgent.history.retry')}
      </button> : null}
    </p> : null}
  </div>;
}
