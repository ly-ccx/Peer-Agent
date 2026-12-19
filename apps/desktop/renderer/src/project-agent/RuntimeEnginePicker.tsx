import type { ReactNode } from 'react';
import { Dropdown, type DropdownOption } from '../app/components/Dropdown';
import { engineDetails, engineStatus } from '../settings/runtimeCatalog';
import { runtimeDisplayName, runtimeSelectable, type RuntimeDirectoryEntry } from '../settings/runtimeDirectoryState';
import { probeAvailableRuntimes } from '../settings/useRuntimeDirectory';

export function RuntimeEnginePicker({ entries, selected, defaultId, zh, compact, pending, prefix, followDefault, onSelect, onManage }: {
  entries: readonly RuntimeDirectoryEntry[];
  selected?: RuntimeDirectoryEntry;
  defaultId?: string;
  zh: boolean;
  compact?: boolean;
  pending?: boolean;
  prefix?: ReactNode;
  followDefault?: { selected: boolean; select: () => void; builtin?: boolean };
  onSelect: (row: RuntimeDirectoryEntry) => void;
  onManage?: () => void;
}) {
  const inherited = ':default';
  const label = followDefault?.builtin ? (zh ? '跟随 Peer Core' : 'Follow Peer Core')
    : (zh ? '跟随全局默认' : 'Follow global default');
  const options: DropdownOption[] = entries
    .filter(row => row.source !== 'catalog' || row.manifest.category === 'native_cli')
    .map(row => {
      const ready = runtimeSelectable(row);
      const name = runtimeDisplayName(row, zh);
      return {
        value: row.instance.instanceId,
        label: name,
        hint: [
          row.instance.instanceId === defaultId ? (zh ? '默认' : 'Default') : undefined,
          engineStatus(row, zh),
          row.source === 'discovered' && ready ? (zh ? '启用' : 'Enable') : undefined,
        ].filter(Boolean).join(' · '),
        description: !ready ? engineDetails(row, zh) : undefined,
        disabled: !ready,
      };
    });
  if (followDefault) options.unshift({ value: inherited, label });
  return <Dropdown className="bot-composer-runtime-picker" menuPlacement={compact ? 'up' : 'down'}
    menuLabel={compact ? (zh ? '首发后锁定本对话引擎' : 'Sending the first message locks the engine') : undefined}
    ariaLabel={compact ? (zh ? '对话引擎' : 'Conversation engine') : (zh ? '新对话默认引擎' : 'Default engine for new chats')}
    prefix={prefix}
    triggerLabel={followDefault?.selected ? label : selected ? runtimeDisplayName(selected, zh) : (zh ? '执行引擎' : 'Execution engine')}
    value={followDefault?.selected ? inherited : selected?.instance.instanceId ?? ''}
    disabled={pending}
    options={options}
    onOpen={() => { if (entries.some(row => row.manifest.category !== 'builtin')) void probeAvailableRuntimes(); }}
    onChange={value => {
      if (value === inherited) { followDefault?.select(); return; }
      const row = entries.find(entry => entry.instance.instanceId === value);
      if (row && runtimeSelectable(row)) onSelect(row);
    }}
    footerAction={onManage ? { label: zh ? '管理执行引擎…' : 'Manage execution engines…', onSelect: onManage } : undefined}
  />;
}
