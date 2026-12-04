import type { I18nRuntime } from '@peer-agent/i18n';
import { PeerIcon } from '../../ui/icons';

export interface BotProjectFolderBinding {
  readonly path: string;
  readonly pathExists?: boolean;
  readonly rebinding: boolean;
  readonly feedback: { readonly kind: 'error' | 'success'; readonly message: string } | null;
  readonly onReveal: () => void;
  readonly onRebind: () => void;
}

export function BotProjectFolder({ path, pathExists, rebinding, feedback: rebindFeedback, onReveal, onRebind, i18n }:
  BotProjectFolderBinding & { readonly i18n: I18nRuntime }) {
  const trimmedPath = path.replace(/[\\/]+$/, '');
  const separator = Math.max(trimmedPath.lastIndexOf('/'), trimmedPath.lastIndexOf('\\'));
  const folderName = trimmedPath.slice(separator + 1) || i18n.t('projectAgent.drawer.noPath');
  const folderMissing = Boolean(path) && pathExists === false;
  const needsBind = !path || folderMissing;

  return (
    <section className="bot-overview-section">
      <h2 className="bot-settings-heading">{i18n.t('projectAgent.drawer.folder')}</h2>
      <div className="bot-overview-folder" data-missing={folderMissing ? 'true' : undefined}>
        <div className="bot-overview-folder-main">
          <span className="bot-overview-folder-icon" aria-hidden="true">
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round">
              <path d="M3.5 7.5a2 2 0 0 1 2-2h4.1l2 2H18.5a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2h-13a2 2 0 0 1-2-2z" />
            </svg>
          </span>
          <div className="bot-overview-folder-copy">
            <strong>{folderName}</strong>
            {path && <p title={path}>{path}</p>}
          </div>
        </div>
        {folderMissing ? (
          <p className="bot-overview-folder-missing" role="status">
            <PeerIcon name="warning" size={14} />
            <span>{i18n.t('projectAgent.drawer.folderMissing')}</span>
          </p>
        ) : null}
        <div className="bot-overview-folder-actions">
          <button type="button" disabled={!path || folderMissing || rebinding} onClick={onReveal} aria-label={i18n.t('projectAgent.drawer.reveal')} title={i18n.t('projectAgent.drawer.reveal')}>
            <PeerIcon name="arrowUpRight" size={14} />
          </button>
          <button
            type="button"
            className={needsBind ? 'bot-overview-folder-rebind is-primary' : 'bot-overview-folder-rebind'}
            disabled={rebinding}
            onClick={onRebind}
          >
            {rebinding
              ? i18n.t('projectAgent.drawer.rebinding')
              : i18n.t(needsBind ? 'projectAgent.drawer.rebindFolder' : 'projectAgent.drawer.changeFolder')}
          </button>
        </div>
        {rebindFeedback ? (
          <p
            className={`bot-overview-folder-feedback is-${rebindFeedback.kind}`}
            role={rebindFeedback.kind === 'error' ? 'alert' : 'status'}
          >
            {rebindFeedback.message}
          </p>
        ) : null}
      </div>
    </section>
  );
}
