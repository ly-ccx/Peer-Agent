import { clientApi } from '../../../clientApi';
import { useEditableResource } from '../../../ui/forms/useEditableResource';
import { FormFeedback } from '../../../ui/forms/FormFeedback';
import { projectAgentShellOf, publishProjectAgentShell } from '../../../project-agent/onboarding/botShell';
import { Dropdown } from '../Dropdown';
import { BotHostDeveloperControl } from '../../../project-agent/drawer/BotHostDeveloperControl';
import { ProjectDiagnosticsPanel } from '../../../project-agent/diagnostics/ProjectDiagnosticsPanel';
import type { I18nRuntime } from '@peer-agent/i18n';

export function DeveloperPanel({ i18n }: { readonly i18n: I18nRuntime }) {
  const form = useEditableResource('settings.shell', projectAgentShellOf(clientApi.initialSettings), {
    read: async () => projectAgentShellOf(await clientApi.getSettings()),
    write: async shell => {
      const actual = projectAgentShellOf(await clientApi.updateSettings({projectAgent:{shell}}));
      publishProjectAgentShell(actual);
      return actual;
    },
  });
  return (
    <div className="settings-panel">
      <header className="settings-panel__header">
        <h2>{i18n.t('developer.projectAgent.title')}</h2>
        <p>{i18n.t('developer.projectAgent.description')}</p>
      </header>
      <section className="settings-card">          <div className="general-setting-row">
            <div className="general-setting-copy">
              <h3>{i18n.t('settings.shell.title')}</h3>
              <p>{i18n.t('settings.shell.description')}</p>
            </div>
            <div className="general-language-select">
              <Dropdown
                value={form.draft}
                options={[
                  { value: 'bots', label: i18n.t('settings.shell.bots') },
                  { value: 'classic', label: i18n.t('settings.shell.classic') },
                ]}
                disabled={!form.loaded || form.saving}
                ariaLabel={i18n.t('settings.shell.title')}
                onChange={(value) => { form.edit(value === 'classic' ? 'classic' : 'bots'); void form.save(); }}
              />
            </div>
          </div>
        <FormFeedback i18n={i18n} {...form} onReload={form.reload} onRetry={form.save} />
      </section>
      <BotHostDeveloperControl i18n={i18n} />
      <ProjectDiagnosticsPanel i18n={i18n} />
    </div>
  );
}
