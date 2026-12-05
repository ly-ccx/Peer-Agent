import { useDesktopI18n } from '../I18nContext';
import { useState } from 'react';
import type { LocalMcpServerUpsertRequest } from '@peer-agent/protocol';
import { Overlay } from './Overlay';
import { clientApi } from '../../clientApi';
import { useProviderFormGuard } from '../hooks/useProviderFormGuard';

export function publicEndpoint(raw?: string) {
  if (!raw) return '';
  try {
    const endpoint = new URL(raw);
    endpoint.username = '';
    endpoint.password = '';
    endpoint.search = '';
    endpoint.hash = '';
    return endpoint.toString();
  } catch {
    return '';
  }
}

export function McpConnectionEditor({
  id,
  name,
  endpoint,
  transport,
  onClose,
  onSaved,
}: {
  id: string;
  name: string;
  endpoint: string;
  transport: LocalMcpServerUpsertRequest['transport'];
  onClose: () => void;
  onSaved: () => void;
}) {
  const i18n = useDesktopI18n();
  const [title, setTitle] = useState(name),
    [address, setAddress] = useState(endpoint);
  const [command, setCommand] = useState('');
  const [busy, setBusy] = useState(false),
    [error, setError] = useState('');
  const guard = useProviderFormGuard({ title, address, command }, true, busy, onClose);
  async function save() {
    setBusy(true);
    setError('');
    try {
      await clientApi.mcpUpsertServer({
        id,
        displayName: title.trim(),
        transport,
        ...(transport !== 'stdio' && address !== endpoint
          ? { url: address.trim(), serverUrl: address.trim() }
          : {}),
        ...(transport === 'stdio' && command.trim() ? { command: command.trim() } : {}),
      });
      onSaved();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }
  return (
    <Overlay ariaLabel={i18n.t('mcp.edit')} panelClassName="mcp-modal-card" onClose={onClose} onRequestClose={guard}>
      {({ requestClose }) => (
        <>
          <header className="mcp-modal-header">
            <h3>{i18n.t('mcp.edit')}</h3>
          </header>
          <fieldset className="ui-form-fields mcp-modal-body" disabled={busy}>
            <label>
              {i18n.t('mcp.name')}
              <input className="ui-input" value={title} onChange={(e) => setTitle(e.target.value)} />
            </label>
            {transport === 'stdio' ? (
              <label>
                {i18n.t('mcp.replaceCommand')}
                <input
                  className="ui-input"
                  value={command}
                  placeholder={i18n.t('mcp.keepCommand')}
                  onChange={(e) => setCommand(e.target.value)}
                />
              </label>
            ) : (
              <label>
                {i18n.t('mcp.address')}
                <input
                  className="ui-input"
                  value={address}
                  onChange={(e) => setAddress(e.target.value)}
                  placeholder="https://…"
                />
              </label>
            )}
            <p>{i18n.t('mcp.editHint')}</p>
            {error && <p role="alert">{error}</p>}
          </fieldset>
          <footer className="mcp-modal-footer">
            <button className="ui-button" disabled={busy} onClick={requestClose}>
              {i18n.t('mcp.cancel')}
            </button>
            <button
              className="ui-button is-primary"
              disabled={busy || !title.trim() || (address !== endpoint && !address.trim())}
              onClick={() => void save()}
            >
              {i18n.t('mcp.save')}
            </button>
          </footer>
        </>
      )}
    </Overlay>
  );
}
