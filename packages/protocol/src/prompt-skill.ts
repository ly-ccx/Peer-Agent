export type PromptSkillScope =
  | { readonly scope: 'global' }
  | { readonly scope: 'workspace'; readonly workspaceId: string };

export interface SavePromptSkill {
  readonly destination: PromptSkillScope;
  readonly operationId: string;
  readonly name: string;
  readonly description: string;
  readonly prompt: string;
  readonly source: {
    readonly messageId: string;
  } & ({ readonly conversationId: string; readonly groupChatId?: never }
    | { readonly conversationId?: never; readonly groupChatId: string });
}

export type SavePromptSkillResult =
  | { readonly ok: true; readonly skillId: string; readonly destination: PromptSkillScope }
  | {
      readonly ok: false;
      readonly code: 'INVALID_SKILL' | 'INVALID_SKILL_SOURCE' | 'SKILL_SECRET_REJECTED'
        | 'NOT_FOUND' | 'SKILL_ALREADY_EXISTS' | 'OPERATION_ID_CONFLICT';
      readonly field?: string;
    };
