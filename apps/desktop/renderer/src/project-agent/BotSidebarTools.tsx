import type { Ref } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import { FIXED_SHORTCUTS } from '../../../electron/shared/desktop-shortcuts.mjs';
import { displayShortcut, useDesktopShortcuts } from '../app/state/desktopShortcuts';
import { PeerIcon } from '../ui/icons';

export function BotSidebarTools({ i18n, collapsed, toggleRef, searchRef, createRef, canGoBack, canGoForward, searchExpanded,
  onToggle, onSearch, onBack, onForward, onCreate }: {
  readonly i18n: I18nRuntime;
  readonly collapsed: boolean;
  readonly toggleRef: Ref<HTMLButtonElement>;
  readonly searchRef: Ref<HTMLButtonElement>;
  readonly createRef: Ref<HTMLButtonElement>;
  readonly canGoBack: boolean;
  readonly canGoForward: boolean;
  readonly searchExpanded?: boolean;
  readonly onToggle: () => void;
  readonly onSearch: () => void;
  readonly onBack: () => void;
  readonly onForward: () => void;
  readonly onCreate: () => void;
}) {
  const { bindings } = useDesktopShortcuts();
  const toggle = i18n.t(collapsed ? 'shortcuts.expandSidebar' : 'shortcuts.collapseSidebar');
  const search = i18n.t('shortcuts.globalSearch');
  const newBot = i18n.t('projectAgent.list.newBot');
  return <>
    <button type="button" ref={toggleRef} className="bot-util-btn" aria-label={toggle}
      title={`${toggle} (${displayShortcut(bindings.toggleSidebar.accelerator)})`} onClick={onToggle}>
      <PeerIcon name="panelLeft" size={15} />
    </button>
    <div className="bot-util-nav">
      <button type="button" ref={searchRef} className="bot-util-btn" aria-label={search}
        title={`${search} (${displayShortcut(bindings.globalSearch.accelerator)})`} aria-expanded={searchExpanded} onClick={onSearch}>
        <PeerIcon name="search" size={14} />
      </button>
      <button type="button" className="bot-util-btn" disabled={!canGoBack} aria-label={i18n.t('shortcuts.back')}
        title={`${i18n.t('shortcuts.back')} (${displayShortcut(FIXED_SHORTCUTS.back)})`} onClick={onBack}>
        <PeerIcon name="chevronLeft" size={14} />
      </button>
      <button type="button" className="bot-util-btn" disabled={!canGoForward} aria-label={i18n.t('shortcuts.forward')}
        title={`${i18n.t('shortcuts.forward')} (${displayShortcut(FIXED_SHORTCUTS.forward)})`} onClick={onForward}>
        <PeerIcon name="chevronRight" size={14} />
      </button>
      <button type="button" ref={createRef} className={collapsed ? 'bot-util-btn' : 'bot-util-btn bot-new'} aria-label={newBot}
        title={`${newBot} (${displayShortcut(bindings.newBot.accelerator)})`} onClick={onCreate}>
        <PeerIcon name="plus" size={collapsed ? 14 : undefined} className="bot-new-icon" />
      </button>
    </div>
  </>;
}
