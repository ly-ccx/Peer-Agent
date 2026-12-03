export interface BotTeam {
  readonly id: string;
  readonly title: string;
  readonly collapsed: boolean;
  readonly memberBotIds: readonly string[];
}

export interface BotTeams {
  readonly revision: number;
  readonly groups: readonly BotTeam[];
}

export interface UpdateBotTeams {
  readonly expectedRevision: number;
  readonly operationId: string;
  readonly groups: readonly BotTeam[];
}

export type BotTeamsResult =
  | ({ readonly ok: true } & BotTeams)
  | { readonly ok: false; readonly code: string; readonly revision?: number | null };

export interface BotTeamsRpc {
  readonly 'workspace.botTeams.get': { readonly params: Record<string, never>; readonly result: BotTeamsResult };
  readonly 'workspace.botTeams.update': { readonly params: UpdateBotTeams; readonly result: BotTeamsResult };
}

export interface BotTeamsNotifications {
  readonly 'workspace.botTeams.changed': Pick<BotTeams, 'revision'>;
}
