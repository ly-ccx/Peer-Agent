import type { BotDirectAction, BotDirectStep } from '@peer-agent/protocol';
import type { I18nRuntime, TranslationKey } from '@peer-agent/i18n';

const actionKeys = {
  read_file: 'projectAgent.direct.readFile',
  write_file: 'projectAgent.direct.writeFile',
  edit_file: 'projectAgent.direct.editFile',
  list_files: 'projectAgent.direct.listFiles',
  search_files: 'projectAgent.direct.searchFiles',
  read_result: 'projectAgent.direct.readResult',
  query_git: 'projectAgent.direct.queryGit',
  run_command: 'projectAgent.direct.runCommand',
  stop_command: 'projectAgent.direct.stopCommand',
  web_fetch: 'projectAgent.direct.webFetch',
  web_search: 'projectAgent.direct.webSearch',
  read_skill: 'projectAgent.direct.readSkill',
  run_tool: 'projectAgent.direct.runTool',
} as const satisfies Record<BotDirectAction, TranslationKey>;

const capabilityActions: ReadonlyMap<string, BotDirectAction> = new Map([
  ['local.file.read', 'read_file'], ['local.file.write', 'write_file'], ['local.file.edit', 'edit_file'],
  ['local.file.list', 'list_files'], ['local.file.search', 'search_files'], ['local.git.query', 'query_git'],
  ['local.search.aggregate', 'search_files'], ['local.tool-result.read', 'read_result'],
  ['local.shell.exec', 'run_command'], ['local.shell.stop', 'stop_command'],
  ['local.web.fetch', 'web_fetch'], ['local.web.search', 'web_search'],
]);

export function directActionForCapability(capability: string): BotDirectAction {
  return capabilityActions.get(capability) ?? (capability.startsWith('local.skill.') ? 'read_skill' : 'run_tool');
}

export function directActionTitle(action: BotDirectAction, i18n: I18nRuntime) {
  return i18n.t(actionKeys[action]);
}

export function readDirectSteps(value: unknown): BotDirectStep[] {
  const seen = new Set<string>();
  if (!Array.isArray(value)) return [];
  return value.flatMap(row => {
    if (!row || typeof row.toolCallId !== 'string' || !row.toolCallId || seen.has(row.toolCallId)
      || typeof row.tool !== 'string' || typeof row.action !== 'string' || !Object.hasOwn(actionKeys, row.action)
      || !['succeeded', 'failed', 'skipped'].includes(row.status)) return [];
    seen.add(row.toolCallId);
    return [{
      toolCallId: row.toolCallId,
      tool: row.tool,
      action: row.action as BotDirectAction,
      status: row.status as BotDirectStep['status'],
      ...(typeof row.target === 'string' ? { target: row.target } : {}),
      ...(Number.isSafeInteger(row.durationMs) && row.durationMs >= 0 ? { durationMs: row.durationMs } : {}),
      ...(typeof row.resultSummary === 'string' ? { resultSummary: row.resultSummary } : {}),
      ...(row.status === 'failed' && typeof row.blockedByLegacyClaim === 'string' && /^claim-[a-f0-9]{64}$/.test(row.blockedByLegacyClaim)
        ? { blockedByLegacyClaim: row.blockedByLegacyClaim } : {}),
    }];
  });
}
