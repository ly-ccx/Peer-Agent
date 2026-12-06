import './settings-controls.css';
import '../../styles/settings-page.css';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { LocaleCode } from '@peer-agent/protocol';
import { useRef, useState } from 'react';
import { resolveSettingsSection, settingsNavigation, type SettingsSection } from './settings/settingsNavigation';
export type { SettingsSection } from './settings/settingsNavigation';
import { UnsavedChangesProvider, useGuardedNavigation } from '../../ui/forms/UnsavedChanges';
import { Overlay } from './Overlay';
import { deferPanel } from './deferPanel';
import { PeerIcon } from '../../ui/icons';
const AppearancePanel = deferPanel(() => import('../../appearance/AppearancePanel').then(module => ({ default: module.AppearancePanel })));
const ArchivesAndHistoryPanel = deferPanel(() => import('./settings/ArchivesAndHistoryPanel').then(module => ({ default: module.ArchivesAndHistoryPanel })));
const GeneralPanel = deferPanel(() => import('./GeneralPanel').then(module => ({ default: module.GeneralPanel })));
const LlmSettingsPanel = deferPanel(() => import('./LlmSettingsPanel').then(module => ({ default: module.LlmSettingsPanel })));
const SystemInstructionsPanel = deferPanel(() => import('./SystemInstructionsPanel').then(module => ({ default: module.SystemInstructionsPanel })));
const ShortcutsPanel = deferPanel(() => import('./ShortcutsPanel').then(module => ({ default: module.ShortcutsPanel })));
const UpdatesPanel = deferPanel(() => import('./UpdatesPanel').then(module => ({ default: module.UpdatesPanel })));
const SecuritySettings = deferPanel(() => import('./settings/SecuritySettings').then(module => ({ default: module.SecuritySettings })));
const MobileRemoteAccess = deferPanel(() => import('./settings/MobileRemoteAccess').then(module => ({ default: module.MobileRemoteAccess })));
const LegacyRemoteAccessPanel = deferPanel(() => import('./RemoteAccessPanel').then(module => ({ default: module.RemoteAccessPanel })));
const UsageStatsPanel = deferPanel(() => import('../../settings/UsageStatsPanel').then(module => ({ default: module.UsageStatsPanel })));
const ModelRoutingPanel = deferPanel(() => import('./settings/ModelRoutingPanel').then(module => ({ default: module.ModelRoutingPanel })));

const WorkspaceVault = deferPanel(() => import('../../project-agent/workspace/WorkspaceVault').then(module => ({ default: module.WorkspaceVault })));

const RuntimeEngines = deferPanel(() => import('../../settings/RuntimeEngines').then(module => ({ default: module.RuntimeEngines })));

function SettingsPageContent({
  availableLocales,
  i18n,
  initialSection = 'general',
  ruleId,
  modelCount,
  onBack,
  onOpenBot,
  onLocaleChanged,
  onReplyLanguageChanged,
  onSystemInstructionsChanged,
  onGitBranchPrefixChanged,
  onArchivedConversationsChanged,
}: {
  readonly availableLocales: readonly LocaleCode[];
  readonly i18n: I18nRuntime;
  /** 打开设置页时落到的分区；首启连接服务应传 `providers`。 */
  readonly initialSection?: SettingsSection | null;
  readonly ruleId?: string;
  readonly modelCount: number;
  readonly onOpenBot: (workspaceId: string) => void;
  readonly onBack: () => void;
  readonly onLocaleChanged: () => Promise<void> | void;
  readonly onReplyLanguageChanged?: (replyLanguage: string) => void;
  readonly onSystemInstructionsChanged?: (value: string) => void;
  readonly onGitBranchPrefixChanged?: (value: string) => void;
  readonly onArchivedConversationsChanged?: () => Promise<void> | void;
}) {
  const navigate = useGuardedNavigation();
  const [section, setSection] = useState(() => resolveSettingsSection(initialSection));
  const [locateGit, setLocateGit] = useState(initialSection === 'git');
  const [query, setQuery] = useState('');
  const [scrolled, setScrolled] = useState(false);
  const searchInput = useRef<HTMLInputElement>(null);
  const visibleGroups = settingsNavigation(i18n, query);
  const navList = useRef<HTMLElement>(null);

  function selectSection(target: typeof section, moveFocus = false) {
    if (target === section) return;
    navigate(() => {
      if (moveFocus) {
        setQuery('');
        const button = navList.current?.querySelector<HTMLButtonElement>(`[data-settings-section="${target}"]`);
        const scrollport = navList.current?.getBoundingClientRect();
        const bounds = button?.getBoundingClientRect();
        const visible = bounds && scrollport && bounds.top >= scrollport.top && bounds.bottom <= scrollport.bottom;
        (visible ? button : searchInput.current)?.focus({ preventScroll: true });
      }
      setLocateGit(false);
      setSection(target);
    });
  }

  return (
    <div className="settings-page">
      <aside className="settings-nav" aria-label={i18n.t('app.settings')}>
        <div className="settings-nav-safe-area" aria-hidden="true" />
        <div className="settings-nav-fixed" data-scrolled={scrolled}>
          <header className="settings-nav-header">
            <button type="button" onClick={() => navigate(onBack)} aria-label={i18n.t('app.settings')} data-overlay-autofocus>
              <PeerIcon name="back" size={18} />
              <strong>{i18n.t('app.settings')}</strong>
            </button>
          </header>
          <div className="settings-nav-search">
            <PeerIcon name="search" size={15} />
            <input
              type="search"
              ref={searchInput}
              autoComplete="off"
              value={query}
              onChange={(event) => setQuery(event.target.value)}
              placeholder={i18n.t('settings.search')}
              aria-label={i18n.t('settings.search')}
            />
            {query && <button type="button" className="settings-nav-search-clear"
              aria-label={i18n.t('settings.clearSearch')}
              onClick={() => { setQuery(''); searchInput.current?.focus({ preventScroll: true }); }}>
              <PeerIcon name="close" size={12} />
            </button>}
          </div>
        </div>
        <nav ref={navList} className="settings-nav-list" aria-label={i18n.t('settings.nav')}
          onScroll={event => setScrolled(event.currentTarget.scrollTop > 4)}>
          {visibleGroups.length === 0 ? (
            <p className="settings-nav-empty">{i18n.t('settings.searchEmpty')}</p>
          ) : (
            visibleGroups.map((group) => (
              <section className="settings-nav-group" key={group.label} aria-label={group.label}>
                <h2>{group.label}</h2>
                {group.items.map((item) => (
                  <button
                    key={item.id}
                    type="button"
                    className={`settings-nav-item ${section === item.id ? 'active' : ''}`}
                    aria-current={section === item.id ? 'page' : undefined}
                    data-settings-section={item.id}
                    onClick={() => selectSection(item.id)}
                  >
                    {item.label}
                  </button>
                ))}
              </section>
            ))
          )}
        </nav>
      </aside>

      {/* Draft ownership is explicit; remounting a section is not a save or discard. */}
      <section className="settings-content" aria-live="polite" key={section}>
        {section === 'general' ? (
          <GeneralPanel
            availableLocales={availableLocales}
            i18n={i18n}
            onLocaleChanged={onLocaleChanged}
            onReplyLanguageChanged={onReplyLanguageChanged}
            onGitBranchPrefixChanged={onGitBranchPrefixChanged}
            locateGit={locateGit}
          />
        ) : section === 'providers' ? (
          <div className="settings-provider-page settings-flat-page">
            <LlmSettingsPanel i18n={i18n} />
          </div>
        ) : section === 'instructions' ? (
          <SystemInstructionsPanel
            i18n={i18n}
            onSystemInstructionsChanged={onSystemInstructionsChanged}
          />
        ) : section === 'runtimes' ? (
          <RuntimeEngines i18n={i18n} modelCount={modelCount} onOpenProviders={() => selectSection('providers', true)} />
        ) : section === 'shortcuts' ? (
          <ShortcutsPanel i18n={i18n} />
        ) : section === 'updates' ? (
          <UpdatesPanel i18n={i18n} />
        ) : section === 'archived' ? (
          <ArchivesAndHistoryPanel
            i18n={i18n}
            onConversationsChanged={onArchivedConversationsChanged}
            onContinued={id => navigate(() => onOpenBot(id))}
          />
        ) : section === 'routing' ? (
          <ModelRoutingPanel i18n={i18n} />
        ) : section === 'usage' ? (
          <UsageStatsPanel i18n={i18n} />
        ) : section === 'rules' ? (
          <SecuritySettings i18n={i18n}>
            <WorkspaceVault onOpenPersonalization={() => selectSection('instructions', true)} i18n={i18n} ruleId={ruleId} />
          </SecuritySettings>
        ) : section === 'remote' ? (
          <MobileRemoteAccess i18n={i18n}>
            <LegacyRemoteAccessPanel i18n={i18n} />
          </MobileRemoteAccess>
        ) : (
          <AppearancePanel i18n={i18n} />
        )}
      </section>
    </div>
  );
}

type SettingsPageProps = Parameters<typeof SettingsPageContent>[0];

function SettingsDialog(props: SettingsPageProps) {
  const navigate = useGuardedNavigation();
  return (
    <Overlay
      ariaLabel={props.i18n.t('app.settings')}
      panelClassName="app-settings-page"
      backdropClassName="settings-backdrop"
      closeOnBackdrop={false}
      onClose={props.onBack}
      onEscape={requestClose => {
        navigate(requestClose);
        return true;
      }}
    >
      {({ requestClose }) => <SettingsPageContent {...props} onBack={requestClose} />}
    </Overlay>
  );
}

export function SettingsPage(props: SettingsPageProps) {
  return <UnsavedChangesProvider i18n={props.i18n}><SettingsDialog {...props} /></UnsavedChangesProvider>;
}
