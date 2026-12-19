export type EventWaitKind = 'pr' | 'workflow_run' | 'webhook' | 'process_exit' | 'timer_once';
export type EventWaitStatus = 'armed' | 'fired' | 'expired' | 'cancelled' | 'failed';
export type PullRequestWaitEvent = 'ci_completed' | 'merged' | 'closed' | 'conflict' | 'review' | 'comment';

export type EventWait = {
  waitId: string;
  botId: string;
  matterId?: string;
  conversationId?: string;
  once: true;
  deadlineAt?: string;
  status: EventWaitStatus;
  outcomeJson?: { reason: string; [key: string]: unknown };
  createdAt: string;
  updatedAt: string;
  version: number;
} & (
  | { kind: 'pr'; filterJson: { repositoryId: number; prId: number; number: number; headSha: string; events: PullRequestWaitEvent[] } }
  | { kind: 'workflow_run'; filterJson: { repositoryId: number; runId: number; runAttempt: number; workflowId: number; headSha: string } }
  | { kind: 'webhook'; filterJson: { sourceId: string; eventType: string; subjectId: string } }
  | { kind: 'process_exit'; filterJson: { processRef: string; runId: string; attemptId: string } }
  | { kind: 'timer_once'; filterJson: Record<string, never>; deadlineAt: string }
);

export type MatterWaitLink = {
  waitId: string;
  label: string;
  state: EventWaitStatus;
  deadlineAt?: string;
  version: number;
} & (
  | { kind: 'pr' | 'workflow_run'; url?: string }
  | { kind: 'timer_once' | 'process_exit' | 'webhook'; url?: never }
);
