import { useEffect, useState } from 'react';
import { clientApi } from '../../clientApi';

type ShortcutStatus = {
  configured: string;
  active: string | null;
  registered: boolean;
  error: string | null;
  isDefault: boolean;
};

const isMac = navigator.platform.toLowerCase().includes('mac');

const SYMBOL_MODIFIERS = new Set(['⌘', '⌥', '⇧']);

export function displayShortcut(value: string) {
  // Compact badge format for symbol modifiers (⌘K / ⌘N) so sidebar badges
  // match searchChats.shortcut; keep '+' only when text modifiers remain (Ctrl+N).
  const parts = value
    .replace('CommandOrControl', isMac ? '⌘' : 'Ctrl')
    .replace('Command', '⌘')
    .replace('Control', 'Ctrl')
    .replace('Option', '⌥')
    .replace('Alt', isMac ? '⌥' : 'Alt')
    .replace('Shift', '⇧')
    .split('+')
    .filter(Boolean);

  if (parts.length === 0) return '';
  const modifiers = parts.slice(0, -1);
  const key = parts[parts.length - 1] ?? '';
  if (modifiers.length > 0 && modifiers.every((part) => SYMBOL_MODIFIERS.has(part))) {
    return `${modifiers.join('')}${key}`;
  }
  return parts.join('+');
}

function acceleratorFromEvent(event: React.KeyboardEvent) {
  const key = event.key;
  if (['Meta', 'Control', 'Alt', 'Shift'].includes(key)) return '';
  const parts: string[] = [];
  if (event.metaKey) parts.push('Command');
  if (event.ctrlKey) parts.push('Control');
  if (event.altKey) parts.push('Alt');
  if (event.shiftKey) parts.push('Shift');
  if (parts.length === 0) return '';
  const normalizedKey = key.length === 1 ? key.toUpperCase() : key === ' ' ? 'Space' : key;
  parts.push(normalizedKey);
  return parts.join('+');
}

const ERROR_LABELS: Record<string, string> = {
  'modifier-required': '快捷键必须包含修饰键和一个普通按键。',
  'system-reserved': '此快捷键由系统保留，请选择其他组合。',
  empty: '请输入有效的快捷键组合。',
};

type ShortcutRowProps = {
  title: string;
  description: string;
  status: ShortcutStatus | null;
  recording: boolean;
  onStartRecording: () => void;
  onCancelRecording: () => void;
  onApply: (accelerator: string) => void;
  onReset: () => void;
};

function ShortcutRow({
  title,
  description,
  status,
  recording,
  onStartRecording,
  onCancelRecording,
  onApply,
  onReset,
}: ShortcutRowProps) {
  return (
    <div className="shortcut-row">
      <div className="shortcut-description">
        <strong>{title}</strong>
        <span>{description}</span>
      </div>
      <div className="shortcut-controls">
        <button
          type="button"
          className={`shortcut-recorder ${recording ? 'is-recording' : ''}`}
          disabled={!status}
          onClick={onStartRecording}
          onKeyDown={(event) => {
            if (!recording) return;
            event.preventDefault();
            event.stopPropagation();
            if (event.key === 'Escape') {
              onCancelRecording();
              return;
            }
            const accelerator = acceleratorFromEvent(event);
            if (accelerator) onApply(accelerator);
          }}
          aria-label={`录制${title}的快捷键`}
          data-action="newTask"
        >
          {recording ? (
            <span className="shortcut-recorder__prompt">按下快捷键…</span>
          ) : status ? (
            <kbd>{displayShortcut(status.configured)}</kbd>
          ) : (
            <span className="shortcut-recorder__prompt">加载中…</span>
          )}
        </button>
        <span className={`shortcut-state ${!status ? '' : status.registered ? 'is-ok' : 'is-error'}`}>
          <span className="shortcut-state__dot" aria-hidden="true" />
          {!status ? '读取中…' : status.registered ? '可用' : '冲突'}
        </span>
        <button
          type="button"
          className="shortcut-reset"
          disabled={!status || status.isDefault}
          onClick={onReset}
        >
          恢复默认
        </button>
      </div>
    </div>
  );
}

export function ShortcutsPanel() {
  const [status, setStatus] = useState<ShortcutStatus | null>(null);
  const [recording, setRecording] = useState(false);
  const [message, setMessage] = useState('');

  useEffect(() => {
    void clientApi.getShortcutStatus().then(result => setStatus(result.newTask)).catch(() => setMessage('暂时无法读取快捷键。'));
  }, []);

  const apply = async (accelerator: string) => {
    const result = await clientApi.updateShortcut('newTask', accelerator);
    setMessage(result.success === false
      ? ERROR_LABELS[result.error ?? ''] ?? '无法应用此快捷键。'
      : '新建任务快捷键已更新。');
    setStatus(result.newTask);
    setRecording(false);
  };

  const reset = async () => {
    const result = await clientApi.resetShortcut('newTask');
    setMessage(result.success === false ? '默认快捷键当前不可用。' : '已恢复新建任务默认快捷键。');
    setStatus(result.newTask);
  };

  return (
    <div className="general-panel shortcuts-panel">
      <header className="settings-panel__header shortcuts-panel__header">
        <div>
          <h2>快捷键</h2>
          <p>自定义应用内快捷键。</p>
        </div>
      </header>

      <section className="settings-card shortcut-group" aria-labelledby="app-shortcuts-title">
        <div className="shortcut-group-heading">
          <div>
            <h3 id="app-shortcuts-title">应用内快捷键</h3>
            <p>仅在 Peer Agent 窗口聚焦时生效。</p>
          </div>
        </div>

        <ShortcutRow
          title="新建任务"
          description="创建新的任务会话，与侧边栏按钮相同"
          status={status}
          recording={recording}
          onStartRecording={() => {
            setRecording(true);
            setMessage('请按下新的快捷键组合，Esc 取消。');
          }}
          onCancelRecording={() => {
            setRecording(false);
            setMessage('');
          }}
          onApply={(accelerator) => { void apply(accelerator); }}
          onReset={() => { void reset(); }}
        />
        <p className="shortcut-feedback" aria-live="polite">{message}</p>
      </section>
    </div>
  );
}
