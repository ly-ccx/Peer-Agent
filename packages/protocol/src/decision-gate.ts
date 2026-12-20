export type DecisionGateRef = { workspaceId: string; matterId: string; gateId: string };
export type GateQuestion = {
  questionId: string;
  prompt: string;
  options: readonly { id: string; label: string; recommended?: boolean }[];
  allowFreeText?: boolean;
};
export type GateAnswer = { questionId: string } & (
  { optionId: string; text?: never } | { text: string; optionId?: never }
);
export type DecisionGate = DecisionGateRef & {
  expectedMatterVersion: number;
  version: number;
  status: 'open' | 'answered' | 'superseded' | 'cancelled';
  contextMd: string;
  questions: readonly GateQuestion[];
  answers?: readonly GateAnswer[] | null;
  createdByRunId?: string | null;
  createdAt: string;
  updatedAt: string;
};
export type MatterAttention = {
  reason: 'orphan_unhandled' | 'worker_fenced' | 'unknown_stop' | 'facts_unavailable' | 'paused';
  needsAttention: boolean;
};
