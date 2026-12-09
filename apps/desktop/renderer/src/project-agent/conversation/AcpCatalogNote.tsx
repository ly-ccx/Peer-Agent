import type { ReactNode } from 'react';
import { PeerIcon } from '../../ui/icons/PeerIcon';
import { acpCatalogNotice, acpCatalogNoticeCopy } from '../../settings/runtimeCatalog';
import type { RuntimeDirectoryEntry } from '../../settings/runtimeDirectoryState';

export function AcpCatalogNote({
  entry, zh, onProbe, onOpenSettings,
}: {
  readonly entry?: RuntimeDirectoryEntry;
  readonly zh: boolean;
  readonly onProbe: () => void;
  readonly onOpenSettings: () => void;
}) {
  const kind = acpCatalogNotice(entry);
  const copy = acpCatalogNoticeCopy(kind, zh);
  if (!copy) return null;
  return <div className="unified-runtime-catalog-note">
    <p>{copy}</p>
    <div className="unified-runtime-catalog-actions">
      <NoteButton icon="refresh" label={zh ? '重新探测' : 'Probe again'} onClick={onProbe} />
      {kind !== 'undeclared' ? <NoteButton icon="settings" label={zh ? '前往设置' : 'Open settings'} onClick={onOpenSettings} /> : null}
    </div>
  </div>;
}

function NoteButton({ icon, label, onClick }: {
  icon: 'refresh' | 'settings';
  label: string;
  onClick: () => void;
}): ReactNode {
  return <button type="button" className="unified-runtime-action" onClick={onClick}>
    <PeerIcon name={icon} size={14} />
    <span className="pa-dropdown-item-label">{label}</span>
  </button>;
}
