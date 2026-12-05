export type RoutineTrigger =
  | { readonly kind: 'manual' }
  | { readonly kind: 'cron'; readonly expression: string; readonly timezone: string }
  | { readonly kind: 'interval_secs'; readonly seconds: number; readonly anchorAt?: string | null }
  | { readonly kind: 'once'; readonly at: string }
  | { readonly kind: 'event' };
export type RoutineTargetKind = 'bot' | 'group_chat';
export type RoutineRunStatus = 'queued' | 'preparing' | 'running' | 'waiting_permission'
  | 'waiting_user' | 'succeeded' | 'failed' | 'skipped' | 'cancelled' | 'timed_out' | 'blocked';

export interface RoutineDefinition {
  readonly name: string;
  readonly prompt: string;
  readonly trigger: RoutineTrigger;
  readonly targetKind: RoutineTargetKind;
  readonly targetId: string;
  readonly outputMode: 'chat_only' | 'update_page' | 'silent_on_no_reply';
  readonly targetPageId?: string | null;
  readonly enabled: boolean;
  readonly misfirePolicy: 'skip_to_next' | 'run_once_coalesced';
}

export interface Routine extends RoutineDefinition {
  readonly id: string;
  readonly revision: number;
  readonly nextRunAt: string | null;
  readonly lastRunStatus: RoutineRunStatus | null;
  readonly lastRunSummary: string | null;
  readonly consecutiveFailures: number;
  readonly archived: boolean;
}

export type RoutineListItem = (Routine & {
  readonly sourceKind: 'routine' | 'legacy_automation';
  readonly latestRun?: RoutineRun;
  readonly activeRun?: RoutineRun;
  readonly diagnostic?: string;
}) | {
  readonly id: string;
  readonly name: string;
  readonly sourceKind: 'project_watch';
  readonly readOnly: true;
  readonly enabled: boolean;
  readonly targetKind: 'bot';
  readonly targetId: string;
  readonly managementRef: { readonly workspaceId: string; readonly objectiveId: string; readonly watchId: string };
} | {
  readonly id: string;
  readonly name: string;
  readonly sourceKind: 'legacy_automation';
  readonly enabled: false;
  readonly revision: number;
  readonly archived: boolean;
  readonly diagnostic: 'LEGACY_WRITER_CUTOVER_REQUIRED';
};

export interface RoutineRun {
  readonly id: string;
  readonly routineId: string;
  readonly definitionRevision: number;
  readonly snapshot?: Readonly<Record<string, unknown>>;
  readonly scheduledFor: string;
  readonly status: RoutineRunStatus;
  readonly reason: string | null;
  readonly summary: string | null;
  readonly approvalId: string | null;
  readonly conversationId: string | null;
  readonly messageId: string | null;
  readonly pageId: string | null;
  readonly pageRevision: number | null;
  readonly retryOf: string | null;
}

export type RoutineChanged = { readonly routineId: string; readonly revision: number };
