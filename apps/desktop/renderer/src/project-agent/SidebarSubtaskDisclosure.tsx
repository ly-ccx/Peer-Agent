import type { I18nRuntime } from '@peer-agent/i18n';
import { PeerIcon } from '../ui/icons';
import { sidebarSubtaskLabel, sidebarSubtaskOwner } from './state/sidebarSubtasks';

export interface SidebarSubtaskActivity {
  readonly total: number;
  readonly running: number;
  readonly awaiting: number;
  readonly title: string;
}

export const sidebarSubtaskRegionId = (workspaceId: string) => `bot-subtasks-${workspaceId}`;
const disclosureId = (workspaceId: string) => `bot-subtask-disclosure-${workspaceId}`;

export function focusSidebarSubtaskDisclosure(workspaceId: string) {
  document.getElementById(disclosureId(workspaceId))?.focus({ preventScroll: true });
}

export function SubtaskChevron({ expanded }: { expanded: boolean }) {
  return <PeerIcon name="chevronDown" size={11} className={expanded ? 'bot-subtask-chevron is-open' : 'bot-subtask-chevron'} />;
}

export function SidebarSubtaskDisclosure({ workspaceId, name, activity, kind, expanded, i18n, onToggle }: {
  readonly workspaceId: string;
  readonly name: string;
  readonly activity: SidebarSubtaskActivity;
  readonly kind: 'hero' | 'corner' | 'row';
  readonly expanded: boolean;
  readonly i18n: I18nRuntime;
  readonly onToggle: () => void;
}) {
  const { total, running, awaiting, title } = activity;
  const warn = awaiting > 0;
  const status = sidebarSubtaskLabel(i18n, running, awaiting, total, title);
  const owner = sidebarSubtaskOwner(i18n, name, total);
  const action = i18n.t(expanded ? 'projectAgent.list.subtasks.collapse' : 'projectAgent.list.subtasks.expand');
  return (
    <button
      id={disclosureId(workspaceId)}
      type="button"
      className={`bot-subtask-toggle bot-subtask-toggle--${kind}`}
      data-tone={warn ? 'warn' : 'active'}
      aria-expanded={expanded}
      aria-controls={expanded ? sidebarSubtaskRegionId(workspaceId) : undefined}
      aria-label={`${action} · ${owner}${warn || kind === 'hero' ? ` · ${status}` : ''}`}
      onClick={event => { event.stopPropagation(); onToggle(); }}
    >
      {kind === 'hero' ? <>
        <span className="bot-subtask-glyph" aria-hidden="true" />
        <span className="bot-subtask-ellipsize">{status}</span>
      </> : (warn ? '!' : kind === 'corner' ? running || total : total)}
      {kind !== 'corner' && <SubtaskChevron expanded={expanded} />}
    </button>
  );
}
