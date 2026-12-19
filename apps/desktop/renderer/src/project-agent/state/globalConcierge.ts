import type { BotDirectStep, ProjectAgentActivity } from '@peer-agent/protocol';
import type { TranslationKey } from '@peer-agent/i18n';

export const PROJECT_CREATION_CAPABILITY = 'local.project.concierge.create';
export const EXTERNAL_PROJECT_CREATION_CAPABILITY = 'local.peer_control.global_bot_create';

export function isProjectCreationCapability(capabilityId: string | undefined): boolean {
  return capabilityId === PROJECT_CREATION_CAPABILITY
    || capabilityId === EXTERNAL_PROJECT_CREATION_CAPABILITY;
}

export type ConciergeStep = BotDirectStep & {
  readonly evidenceRef?: string;
  readonly destination?: {
    readonly workspaceId: string;
    readonly displayName: string;
    readonly alreadyBound: boolean;
  };
};

export const conciergeStepTitle: ReadonlyMap<string, TranslationKey> = new Map([
  ['list_project_bots', 'globalBot.step.list'],
  ['inspect_project_bot', 'globalBot.step.inspect'],
  ['create_project_bot', 'globalBot.step.create'],
  ['peer_control_global_bot_create', 'globalBot.step.create'],
]);

export function activeConciergeSteps(activity: ProjectAgentActivity | null | undefined): ConciergeStep[] {
  return (activity?.segments ?? []).flatMap(segment => {
    if (segment.kind !== 'tool' || !conciergeStepTitle.has(segment.name)
      || !['done', 'error', 'stopped'].includes(segment.status)) return [];
    const duration = Date.parse(segment.finishedAt ?? '') - Date.parse(segment.startedAt ?? '');
    return [{
      toolCallId: segment.id, tool: segment.name, action: 'run_tool',
      status: segment.status === 'done' ? 'succeeded' : segment.status === 'stopped' ? 'skipped' : 'failed',
      ...(Number.isSafeInteger(duration) && duration >= 0 ? { durationMs: duration } : {}),
    }];
  });
}
