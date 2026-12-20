import type { ReactNode } from 'react';
import { BotSidebarTasks, type BotSidebarTasksProps } from '../BotSidebarTasks';
import { focusSidebarSubtaskDisclosure, sidebarSubtaskRegionId, SubtaskChevron, type SidebarSubtaskActivity } from '../SidebarSubtaskDisclosure';
import { sidebarSubtaskOwner } from '../state/sidebarSubtasks';

export type SidebarSubtaskGroup = BotSidebarTasksProps & SidebarSubtaskActivity;

export function PinnedSubtaskTray({ group, avatar, onClose }: {
  readonly group: SidebarSubtaskGroup;
  readonly avatar?: ReactNode;
  readonly onClose: () => void;
}) {
  const { i18n, workspaceId, botName, total } = group;
  const id = sidebarSubtaskRegionId(workspaceId);
  const title = avatar ? sidebarSubtaskOwner(i18n, botName, total) : i18n.t('projectAgent.list.subtasks.header', { count: total });
  return (
    <section className="pin-tray" id={id} aria-labelledby={`${id}-title`}>
      <div className="pin-tray-hdr">
        <span className="pin-tray-who">
          {avatar && <span className="pin-tray-avatar" aria-hidden="true">{avatar}</span>}
          <span id={`${id}-title`} className="bot-subtask-ellipsize">{title}</span>
        </span>
        <button type="button" className="pin-tray-close"
          aria-label={i18n.t('projectAgent.list.subtasks.collapse')} onClick={() => {
            focusSidebarSubtaskDisclosure(workspaceId);
            onClose();
          }}>
          {i18n.t('projectAgent.list.subtasks.close')} <SubtaskChevron expanded />
        </button>
      </div>
      <BotSidebarTasks {...group} />
    </section>
  );
}

export function PinnedSubtaskSummary({ groups, onOpen }: {
  readonly groups: readonly SidebarSubtaskGroup[];
  readonly onOpen: (workspaceId: string) => void;
}) {
  const lead = groups.find(group => group.running > 0);
  if (!lead) return null;
  const count = groups.reduce((sum, group) => sum + group.running, 0);
  return (
    <button type="button" className="pin-tray-summary" aria-expanded={false} onClick={() => {
      focusSidebarSubtaskDisclosure(lead.workspaceId);
      onOpen(lead.workspaceId);
    }}>
      <span className="bot-subtask-glyph" data-tone="active" aria-hidden="true" />
      <span className="bot-subtask-ellipsize">
        {lead.i18n.t(count === 1 ? 'projectAgent.list.subtasks.summaryOne' : 'projectAgent.list.subtasks.summary', { count })}
      </span>
      <SubtaskChevron expanded={false} />
    </button>
  );
}
