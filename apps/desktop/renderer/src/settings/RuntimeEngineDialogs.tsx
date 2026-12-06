import { useRef, useState, type FormEvent, type RefObject } from 'react';
import type { RuntimeInstanceSettings, RuntimeManifest } from '@peer-agent/protocol';
import { Overlay } from '../app/components/Overlay';
import { PeerIcon } from '../ui/icons';
import { RuntimeStatus, runtimeFieldLabels } from './RuntimeEngineDetail';
import { runtimeDisplayName, runtimeProtocol, type RuntimeDirectoryEntry } from './runtimeDirectoryState';

export function RuntimeCatalogDialog({ entries, zh, busy, trigger, onClose, select, error, onReload }: {
  entries: readonly RuntimeDirectoryEntry[]; zh: boolean; busy: boolean;
  trigger: RefObject<HTMLButtonElement | null>; onClose: () => void;
  select: (entry: RuntimeDirectoryEntry) => void; error?: string; onReload?: () => void;
}) {
  const label = zh ? 'ACP 扩展目录' : 'ACP extension catalog';
  return <Overlay ariaLabel={label} panelClassName="runtime-dialog runtime-catalog-dialog" onClose={onClose} restoreFocusRef={trigger}>
    {({ requestClose }) => <>
      <header className="runtime-dialog-header"><div><h2>{label}</h2>
        <p>{zh ? '接入本机已安装的引擎，沿用它自己的登录。' : 'Connect an installed engine using its own local sign-in.'}</p></div>
        <button className="ui-button is-ghost" type="button" aria-label={zh ? '关闭' : 'Close'} onClick={requestClose}><PeerIcon name="close" size={16} /></button>
      </header>
      {error && <div className="runtime-feedback" role="alert">{error}
        {onReload && <button type="button" className="ui-button is-ghost" onClick={onReload}>
          {zh ? '重载最新配置' : 'Reload latest configuration'}
        </button>}
      </div>}
      <ul className="runtime-catalog-list">
        {entries.map(entry => <li key={entry.manifest.id} data-manifest-id={entry.manifest.id}>
          <div><strong>{runtimeDisplayName(entry, zh)}</strong>
            <p>{runtimeProtocol[entry.manifest.transport]} · {entry.source === 'catalog' && !entry.probe
              ? (entry.manifest.discovery.binaryNames.length ? (zh ? '未自动发现' : 'Not auto-discovered') : (zh ? '手动配置' : 'Manual setup'))
              : <RuntimeStatus entry={entry} zh={zh} />}</p></div>
          <button type="button" className="ui-button is-ghost" disabled={busy} onClick={() => select(entry)}>
            {entry.source === 'configured' ? (zh ? '查看' : 'View')
              : entry.source === 'discovered' ? (zh ? '启用' : 'Enable') : (zh ? '接入' : 'Connect')}
          </button>
        </li>)}
      </ul>
    </>}
  </Overlay>;
}

export interface RuntimeEditor {
  readonly mode: 'edit' | 'clone' | 'connect';
  readonly manifest: RuntimeManifest;
  readonly initial: RuntimeInstanceSettings;
  readonly revision: number;
}

export function RuntimeEditorDialog({ editor, zh, saving, error, onSave, onClose, onReload }: {
  editor: RuntimeEditor; zh: boolean; saving: boolean; error: string;
  onSave: (value: RuntimeInstanceSettings) => void; onClose: () => void; onReload?: (draft: RuntimeInstanceSettings) => void;
}) {
  const { manifest, initial, mode } = editor;
  const [draft, setDraft] = useState(initial);
  const argsRef = useRef<HTMLTextAreaElement>(null);
  const title = mode === 'clone' ? (zh ? '克隆账号实例' : 'Clone account instance')
    : mode === 'edit' ? (zh ? '编辑实例' : 'Edit instance') : (zh ? '接入引擎' : 'Connect engine');
  const auth = manifest.authModes.find(option => option.id === draft.authMode);
  function readDraft(): RuntimeInstanceSettings {
    const args = argsRef.current?.value.split('\n').map(arg => arg.trim()).filter(Boolean);
    return {
      ...draft, displayName: draft.displayName.trim(),
      binaryPath: draft.binaryPath?.trim() || undefined,
      configDir: auth?.configDirEnv ? draft.configDir?.trim() || undefined : undefined,
      launchArgs: args ?? draft.launchArgs,
    };
  }
  return <Overlay ariaLabel={title} panelClassName="runtime-dialog runtime-editor-dialog" onClose={onClose} onRequestClose={() => !saving}>
    {({ requestClose }) => <form className="runtime-editor-form" onSubmit={(event: FormEvent) => { event.preventDefault(); onSave(readDraft()); }}>
      <header className="runtime-dialog-header">
        <div><h2>{title}</h2><p>{manifest.displayName} · {runtimeProtocol[manifest.transport]}</p></div>
        <button className="ui-button is-ghost" type="button" aria-label={zh ? '关闭' : 'Close'} onClick={requestClose}><PeerIcon name="close" size={16} /></button>
      </header>
      <label><span>{zh ? '实例名称' : 'Instance name'}</span>
        <input required maxLength={160} value={draft.displayName} onChange={event => setDraft({ ...draft, displayName: event.target.value })} /></label>
      <label><span>{zh ? '认证方式' : 'Authentication'}</span>
        {manifest.authModes.length === 1 ? <span>{auth?.label}</span> : <select value={draft.authMode}
          onChange={event => {
            const selected = manifest.authModes.find(option => option.id === event.target.value);
            if (selected) setDraft({ ...draft, authMode: selected.id });
          }}>
          {manifest.authModes.map(option => <option key={option.id} value={option.id}>{option.label}</option>)}
        </select>}
      </label>
      {manifest.settingsSchema.map(field => {
        const label = runtimeFieldLabels[field.key][zh ? 0 : 1];
        const value = draft[field.key] ?? field.default;
        if (field.key === 'configDir' && !auth?.configDirEnv) return null;
        const input = field.type === 'stringArray'
          ? <textarea rows={2} ref={argsRef} defaultValue={Array.isArray(value) ? value.join('\n') : ''} placeholder={zh ? '每行一个参数' : 'One argument per line'} />
          : field.type === 'number'
            ? <input type="number" required min={5} max={1440} value={String(value ?? '')}
              onChange={event => setDraft({ ...draft, [field.key]: event.target.valueAsNumber })} />
            : <input value={typeof value === 'string' ? value : ''} placeholder={field.envVar ?? (field.type === 'path' ? (zh ? '绝对路径' : 'Absolute path') : undefined)}
              required={field.key === 'binaryPath' && !manifest.discovery.binaryNames.length
                || field.key === 'configDir' && mode === 'clone'}
              onChange={event => setDraft({ ...draft, [field.key]: event.target.value })} />;
        return <label key={field.key}><span>{label}{field.envVar && <small>{field.envVar}</small>}</span>{input}</label>;
      })}
      {mode === 'clone' && !auth?.configDirEnv && <p>{zh ? '此引擎共享本机登录。它未声明独立的配置目录。'
        : 'This engine shares the local sign-in. Its manifest does not declare an isolated configuration directory.'}</p>}
      {mode === 'edit' && <label className="runtime-editor-enabled">
        <input type="checkbox" checked={draft.enabled} onChange={event => setDraft({ ...draft, enabled: event.target.checked })} />
        <span>{zh ? '启用此实例' : 'Enable this instance'}</span>
      </label>}
      <p>{zh ? '修改在下一回合生效，正在运行的回合会继续执行。' : 'Changes take effect on the next turn. Running turns continue.'}</p>
      {error && <p role="alert">{error}</p>}
      <footer className="runtime-actions">
        {onReload && <button type="button" className="ui-button is-ghost" onClick={() => onReload(readDraft())}>{zh ? '重载最新配置' : 'Reload latest configuration'}</button>}
        <button type="button" className="ui-button is-ghost" disabled={saving} onClick={requestClose}>{zh ? '取消' : 'Cancel'}</button>
        <button type="submit" className="ui-button is-primary" disabled={saving || !!onReload}>
          {saving ? (zh ? '正在保存…' : 'Saving…') : (zh ? '保存并检测' : 'Save and probe')}
        </button>
      </footer>
    </form>}
  </Overlay>;
}
