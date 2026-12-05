export const L2_SHARDS = [
  ['catalog-scale', 'durable-sends', 'diagnostics'],
  ['composer-layouts', 'quick-chat-retirement', 'archive-paging', 'reply-and-streaming', 'native-work-panel'],
  ['task-surfaces', 'history-motion', 'user-receipt', 'attention'],
  ['updater', 'shell-settings'],
];

// Focused checks with their own fixtures use an additional isolated Electron
// launch. Legacy-only duplicates and retired native-migration cases stay out.
export const L2_FOCUSED_SCENARIOS = [
  [['--startup-only'], ['--recovery-only']],
  [['--interrupted-queue-only'], ['--long-history-render-only', '--streaming']],
  [['--selection-quote-only'], ['--verification-only'], ['--agent-activity-only']],
  [['--shared-ui-only'], ['--chat-details-only', '--streaming'],
    ['--model-switch-only', '--effort-stability'], ['--surface-motion-only', '--effort-stability']],
];

export const L2_SHARD_COUNT = L2_SHARDS.length;

const l2Flags = ['--accessibility', '--diagnostics', '--streaming', '--effort-stability', '--work-surfaces'];

export function parseSmokeMode(argv, enforceCatalogPerfEnv) {
  // pnpm forwards its optional separator to the package script.
  const forwarded = argv[0] === '--' ? argv.slice(1) : argv;
  const perfFlags = forwarded.filter(arg => arg === '--enforce-catalog-perf' || arg === '--no-enforce-catalog-perf');
  if (perfFlags.length > 1) throw Error('Specify only one catalog performance flag');
  if (!perfFlags.length && enforceCatalogPerfEnv !== undefined && !['0', '1'].includes(enforceCatalogPerfEnv)) {
    throw Error('PEER_ENFORCE_CATALOG_PERF expects 0 or 1');
  }
  const catalogPerfEnforced = perfFlags.length ? perfFlags[0] === '--enforce-catalog-perf' : enforceCatalogPerfEnv !== '0';
  const args = perfFlags.length ? forwarded.filter(arg => arg !== perfFlags[0]) : [...forwarded];
  const modes = args.filter(arg => arg === '--l1-smoke' || arg === '--l2-shard');
  if (modes.length === 0) return { kind: 'legacy', args, catalogPerfEnforced };
  if (modes.length > 1) throw Error('Choose exactly one of --l1-smoke or --l2-shard');
  const mode = modes[0];
  const modeIndex = args.indexOf(mode);
  const [, value] = args.splice(modeIndex, mode === '--l1-smoke' ? 1 : 2);
  if (!(args.length === 0 || args.length === 2 && args[0] === '--output' && args[1] && !args[1].startsWith('--'))) {
    throw Error(`${mode} only accepts --output <path> and an optional catalog performance flag`);
  }
  if (mode === '--l1-smoke') return { kind: 'l1', args, catalogPerfEnforced };
  const match = /^([1-9]\d*)\/([1-9]\d*)$/.exec(value ?? '');
  if (!match || Number(match[2]) !== L2_SHARD_COUNT || Number(match[1]) > L2_SHARD_COUNT) {
    throw Error(`--l2-shard expects <index>/${L2_SHARD_COUNT}, with index between 1 and ${L2_SHARD_COUNT}`);
  }
  const index = Number(match[1]);
  return { kind: 'l2', index, suites: L2_SHARDS[index - 1], focused: L2_FOCUSED_SCENARIOS[index - 1], args: [...args, ...l2Flags], catalogPerfEnforced };
}
