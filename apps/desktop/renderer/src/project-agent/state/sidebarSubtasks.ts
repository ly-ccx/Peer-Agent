import type { I18nRuntime } from '@peer-agent/i18n';
import type { SidebarTaskEntry } from './botNavigationState.ts';
import { workerStatus } from './workerStatus.ts';

export function sidebarSubtaskActivity(
  tasks: readonly SidebarTaskEntry[],
  pendingDecisions: number,
  i18n: I18nRuntime,
) {
  let running = 0;
  let waiting = 0;
  for (const task of tasks) {
    const { tone } = workerStatus(task, i18n);
    if (tone === 'active') running += 1;
    if (tone === 'warn') waiting += 1;
  }
  return { running, awaiting: Math.max(waiting, pendingDecisions) };
}

export function sidebarSubtaskOwner(i18n: I18nRuntime, name: string, count: number) {
  return i18n.t(count === 1 ? 'projectAgent.list.subtasks.ownerOne' : 'projectAgent.list.subtasks.owner', { name, count });
}

export function sidebarSubtaskLabel(i18n: I18nRuntime, running: number, awaiting: number, total: number, title: string) {
  if (awaiting > 0) return i18n.t('projectAgent.list.subtasks.awaiting', { count: awaiting });
  if (running === total) return i18n.t(running === 1 ? 'projectAgent.list.subtasks.activeOne' : 'projectAgent.list.subtasks.active', { count: running });
  if (total === 1) return title;
  return i18n.t('projectAgent.list.subtasks.header', { count: total });
}
