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
    <Overlay ariaLabel="编辑连接" panelClassName="mcp-modal-card" onClose={onClose} onRequestClose={guard}>
      {({ requestClose }) => (
        <>
          <header className="mcp-modal-header">
            <h3>编辑连接</h3>
          </header>
          <fieldset className="ui-form-fields mcp-modal-body" disabled={busy}>
            <label>
              名称
              <input className="ui-input" value={title} onChange={(e) => setTitle(e.target.value)} />
            </label>
            {transport === 'stdio' ? (
              <label>
                替换启动命令
                <input
                  className="ui-input"
                  value={command}
                  placeholder="留空保留原命令与参数"
                  onChange={(e) => setCommand(e.target.value)}
                />
              </label>
            ) : (
              <label>
                服务地址
                <input
                  className="ui-input"
                  value={address}
                  onChange={(e) => setAddress(e.target.value)}
                  placeholder="https://…"
                />
              </label>
            )}
            <p>已保存的凭证由本机保管。修改地址时请填写完整的新地址。</p>
            {error && <p role="alert">{error}</p>}
          </fieldset>
          <footer className="mcp-modal-footer">
            <button className="ui-button" disabled={busy} onClick={requestClose}>
              取消
            </button>
            <button
              className="ui-button is-primary"
              disabled={busy || !title.trim() || (address !== endpoint && !address.trim())}
              onClick={() => void save()}
            >
              保存连接
            </button>
          </footer>
        </>
      )}
    </Overlay>
  );
}
