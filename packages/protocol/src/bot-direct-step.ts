export type BotDirectAction = 'read_file' | 'write_file' | 'edit_file' | 'list_files' | 'search_files'
  | 'read_result' | 'query_git' | 'run_command' | 'stop_command' | 'web_fetch' | 'web_search'
  | 'read_skill' | 'run_tool';

/** Compact display facts for a settled tool call on a Bot reply. */
export interface BotDirectStep {
  readonly toolCallId: string;
  readonly tool: string;
  readonly action: BotDirectAction;
  readonly status: 'succeeded' | 'failed' | 'skipped';
  readonly target?: string;
  readonly durationMs?: number;
  readonly resultSummary?: string;
  readonly blockedByLegacyClaim?: string;
}
