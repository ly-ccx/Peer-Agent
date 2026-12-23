export interface GroupChatMeta {
  readonly createdByBotId?: string | null;
  readonly createdByName?: string | null;
  readonly id: string;
  readonly title: string;
  readonly description: string;
  readonly memberBotIds: readonly string[];
  readonly coordinatorBotId: string;
  readonly pinnedPageIds: readonly string[];
  readonly createdAt: string;
  readonly updatedAt: string;
  readonly archived: boolean;
  readonly revision: number;
}

export interface GroupChatView {
  readonly meta: GroupChatMeta;
  readonly effectiveMembers: readonly {
    readonly botId: string;
    readonly name: string;
    readonly role: 'peer' | 'project_agent';
    readonly workspaceId: string | null;
  }[];
  readonly latestSeq: number;
  readonly turnId: string | null;
  readonly turnState: string | null;
  readonly queuedInputId: string | null;
}

export interface GroupChatEvent {
  readonly groupId: string;
  readonly seq: number;
  readonly eventId: string;
  readonly turnId?: string;
  readonly authorKind: 'user' | 'bot' | 'system';
  readonly authorBotId?: string;
  readonly messageId?: string;
  readonly at: string;
  readonly type: 'member_changed' | 'context_boundary' | 'user_input' | 'bot_message'
    | 'handoff' | 'approval_ref' | 'matter_ref' | 'page_ref' | 'turn_state';
  readonly payload: Readonly<Record<string, unknown>>;
}

export type GroupChatWindow = {
  readonly events: readonly GroupChatEvent[];
  readonly snapshotSeq: number;
  readonly latestSeq: number;
  readonly nextBeforeCursor: string | null;
};

export interface GroupChatMention {
  readonly botId: string;
  /** Half-open UTF-16 offsets into the submitted text. */
  readonly start: number;
  readonly end: number;
}

export interface GroupChatSend {
  readonly groupChatId: string;
  readonly inputId: string;
  readonly operationId: string;
  readonly text: string;
  readonly mentions?: readonly GroupChatMention[];
  readonly attachments?: readonly {
    readonly workspaceId: string;
    readonly messageId: string;
    readonly attachmentId: string;
  }[];
  readonly onBusy?: 'reject' | 'queue';
  readonly correction?: { readonly turnId: string; readonly approvalId: string; readonly cancelPending?: boolean };
  readonly answerTo?: { readonly turnId: string; readonly questionId: string };
}

export type GroupChatSendReceipt = {
  readonly seq: number;
  readonly inputId: string;
  readonly messageId: string;
} & ({ readonly status: 'accepted'; readonly turnId: string }
  | { readonly status: 'queued'; readonly turnId: null });

export type GroupChatChanged = {
  readonly groupChatId: string;
  readonly revision: number;
  readonly latestSeq: number;
};
