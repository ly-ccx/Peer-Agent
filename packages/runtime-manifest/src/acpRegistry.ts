import registryFile from '../registry/acp-registry.json' with { type: 'json' };
import type { RuntimeManifest } from '@peer-agent/protocol';

/**
 * Official ACP Registry entries become ordinary manifests.
 * Rust `acp_registry.rs` must keep this projection identical; the runtime test
 * compares the two catalogs field by field.
 */

const DEDUPED_REGISTRY_IDS = new Set([
  'codex-acp',
  'claude-acp',
  'opencode',
  'opencode-v2',
  'gemini',
  'cursor',
  'kimi',
  'kiro',
  'pi-acp',
  'qwen-code',
]);

/**
 * Local executable and the ACP arguments that belong only to that executable.
 * `undefined` means the manifest default applies. Bare TUI binaries (`amp`, `vibe`)
 * are omitted so discovery starts the registry adapter instead of an interactive CLI.
 */
const NATIVE_CLI: Readonly<Record<string, readonly (readonly [string, readonly string[] | undefined])[]>> = {
  'antigravity-acp': [['agy', ['acp']]],
  'github-copilot-cli': [['copilot', undefined]],
  'gitlab-duo': [['duo', undefined]],
  poolside: [['pool', undefined]],
  'codebuddy-code': [['codebuddy', undefined]],
  dirac: [['dirac', undefined]],
  'grok-build': [['grok', undefined]],
  'factory-droid': [['droid', undefined]],
  qoder: [['qodercli', undefined]],
  cline: [['cline', undefined]],
  goose: [['goose', undefined]],
  kilo: [['kilo', undefined]],
  junie: [['junie', undefined]],
  'minimax-code': [['minimax-code', undefined], ['code-acp', undefined]],
};

const GENERIC_BINARY_NAMES = new Set([
  'cli', 'agent', 'code', 'mcp', 'acp', 'app', 'bin', 'run', 'tool', 'ai',
  'node', 'python', 'python3', 'npx', 'uvx',
]);

const FEATURED = [
  'codex', 'claude_code', 'opencode', 'cursor_agent', 'gemini_cli',
  'github_copilot_cli', 'cline', 'amp_acp', 'factory_droid', 'goose',
  'kilo', 'kimi_code', 'qwen_code', 'glm_acp_agent', 'minimax_code',
  'codebuddy_code', 'mistral_vibe', 'junie', 'devin', 'grok_build',
  'antigravity_acp', 'kiro', 'pi',
] as const;

const FEATURED_RANK = new Map<string, number>(FEATURED.map((id, index) => [id, index]));
const COMMAND_TOKEN = /^[A-Za-z0-9@._+:/=,-]+$/;
const VERSION_REGEX = String.raw`(?:^|\s)v?([0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?)(?:\s|$)`;
const PLATFORM_PREFERENCE = [
  'darwin-aarch64', 'darwin-x86_64', 'linux-aarch64', 'linux-x86_64', 'windows-x86_64', 'windows-aarch64',
];

interface RegistryDistribution {
  readonly package?: string;
  readonly args?: readonly string[];
  readonly cmd?: string;
}

interface RegistryAgent {
  readonly id: string;
  readonly name: string;
  readonly description?: string;
  readonly distribution?: {
    readonly npx?: RegistryDistribution;
    readonly uvx?: RegistryDistribution;
    readonly binary?: Readonly<Record<string, RegistryDistribution>>;
  };
}

interface RegistryFile {
  readonly version: string;
  readonly agents: readonly RegistryAgent[];
}

const PERMISSIONS = {
  readonly: 'Verified read-only tool set and write denial.',
  ask: 'Core approval via ACP permission callbacks.',
  auto_workspace: 'ACP callback checks current workspace grants.',
  full_access: 'Core approval bridge with Vault exclusions and high-risk gates.',
  legacy: { approve_edits: 'ask' as const, workspace_write: 'auto_workspace' as const },
};

const CAPABILITIES = {
  directChat: true,
  workerEpisode: true,
  persistentThread: true,
  midTurnCancel: true,
  approvalBridge: true,
  modelCatalog: true,
  usageAccounting: true,
  mcpInjection: true,
  managedCliControl: false,
  nativeBrowser: false,
};

function collapse(value: string) {
  return value.trim().split(/\s+/).filter(Boolean).join(' ');
}

function manifestId(registryId: string) {
  const id = registryId.replaceAll('-', '_');
  if (!/^[a-z][a-z0-9_]{0,63}$/.test(id)) throw new Error(`Invalid ACP registry id: ${registryId}`);
  return id;
}

function binaryToken(name: string) {
  if (name === 'npx' || name === 'uvx') return false;
  if (!/^[a-zA-Z0-9][a-zA-Z0-9_.-]*$/.test(name)) return false;
  if (/(darwin|linux|windows|aarch64|x86_64|arm64|musl)/i.test(name)) return false;
  return !/\d+\.\d+/.test(name);
}

function commandBasename(cmd: string) {
  const base = cmd.replaceAll('\\', '/').split('/').filter(Boolean).pop() ?? '';
  const name = base.replace(/\.exe$/i, '');
  return binaryToken(name) ? name : undefined;
}

function readArgs(value: readonly string[] | undefined) {
  return (value ?? []).filter(arg => typeof arg === 'string');
}

function commandArgs(args: readonly string[]) {
  const kept = args.filter(arg => !arg.startsWith('--uid='));
  return kept.every(arg => COMMAND_TOKEN.test(arg)) ? kept : [];
}

function acpLaunchArgs(args: readonly string[]) {
  const kept = commandArgs(args);
  return kept.length >= 1 && kept.length <= 8 ? kept : [];
}

function packageBaseName(packageName: string) {
  let rest = packageName;
  if (packageName.startsWith('@')) {
    const slash = packageName.indexOf('/');
    if (slash < 0) return undefined;
    rest = packageName.slice(slash + 1);
  }
  const name = rest.split(/[@=><~^]/, 1)[0] ?? '';
  return name || undefined;
}

function packageCliName(packageName: string, reserved: ReadonlySet<string>) {
  if (!COMMAND_TOKEN.test(packageName)) return undefined;
  const name = packageBaseName(packageName);
  if (!name || !binaryToken(name) || reserved.has(name) || GENERIC_BINARY_NAMES.has(name)) return undefined;
  return name;
}

function acceptBinary(names: string[], name: string, reserved: ReadonlySet<string>) {
  if (!binaryToken(name) || reserved.has(name) || names.includes(name)) return false;
  names.push(name);
  return true;
}

function runner(kind: 'npx' | 'uvx', spec: RegistryDistribution | undefined): { command?: string; acp: readonly string[] } {
  if (!spec?.package || !COMMAND_TOKEN.test(spec.package)) return { acp: [] };
  const args = readArgs(spec.args);
  const hinted = commandArgs(args);
  const head = kind === 'npx' ? ['npx', '-y', spec.package] : ['uvx', spec.package];
  return {
    command: [...head, ...hinted].join(' '),
    acp: acpLaunchArgs(args),
  };
}

function preferredBinary(binary: Readonly<Record<string, RegistryDistribution>> | undefined) {
  if (!binary) return undefined;
  const key = PLATFORM_PREFERENCE.find(item => Object.hasOwn(binary, item)) ?? Object.keys(binary).sort()[0];
  return key ? binary[key] : undefined;
}

function rank(id: string) {
  return FEATURED_RANK.get(id) ?? (id === 'peer' ? 9000 : id === 'custom_acp' ? 10000 : 1000);
}

function compareManifests(left: RuntimeManifest, right: RuntimeManifest) {
  const delta = rank(left.id) - rank(right.id);
  if (delta) return delta;
  if (left.displayName < right.displayName) return -1;
  if (left.displayName > right.displayName) return 1;
  if (left.id < right.id) return -1;
  if (left.id > right.id) return 1;
  return 0;
}

function normalizeAgent(
  agent: RegistryAgent,
  dirs: { unix: readonly string[]; win: readonly string[] },
  reserved: ReadonlySet<string>,
): RuntimeManifest {
  const id = manifestId(agent.id);
  const displayName = collapse(agent.name);
  if (!displayName) throw new Error(`ACP registry agent ${agent.id} has no name`);
  const description = collapse(agent.description ?? '');
  const npx = runner('npx', agent.distribution?.npx);
  const uvx = runner('uvx', agent.distribution?.uvx);
  const binary = preferredBinary(agent.distribution?.binary);
  const binaryArgs = readArgs(binary?.args);
  const extracted = typeof binary?.cmd === 'string' ? commandBasename(binary.cmd) : undefined;
  const binaryNames: string[] = [];
  const binaryAcpArgs: Record<string, readonly string[]> = {};
  for (const [name, perBinary] of NATIVE_CLI[agent.id] ?? []) {
    if (!acceptBinary(binaryNames, name, reserved)) continue;
    const owned = perBinary ? acpLaunchArgs(perBinary) : [];
    if (owned.length) binaryAcpArgs[name] = owned;
  }
  if (extracted) acceptBinary(binaryNames, extracted, reserved);
  for (const spec of [agent.distribution?.npx, agent.distribution?.uvx]) {
    const derived = spec?.package ? packageCliName(spec.package, reserved) : undefined;
    if (derived) acceptBinary(binaryNames, derived, reserved);
  }
  const hintedArgs = commandArgs(binaryArgs);
  const binaryCommand = extracted ? [extracted, ...hintedArgs].join(' ') : '';
  const installHint = npx.command
    ?? uvx.command
    ?? (binaryCommand ? `Install ${displayName}. Command: ${binaryCommand}` : `Install ${displayName} from its official distribution.`);
  const defaultAcpArgs = npx.acp.length ? npx.acp : uvx.acp.length ? uvx.acp : acpLaunchArgs(binaryArgs);
  return {
    manifestVersion: 1,
    id,
    displayName,
    shortDescription: description || `${displayName} ACP agent`,
    icon: id,
    category: 'acp',
    transport: 'acp_stdio',
    discovery: {
      binaryNames,
      staticDirsUnix: binaryNames.length ? [...dirs.unix] : [],
      staticDirsWin: binaryNames.length ? [...dirs.win] : [],
      versionArgs: ['--version'],
      versionRegex: VERSION_REGEX,
      installHint,
      loginHint: "Use the agent's native sign-in flow.",
      defaultAcpArgs,
      ...(Object.keys(binaryAcpArgs).length ? { binaryAcpArgs } : {}),
    },
    ...(agent.id === 'antigravity-acp' ? { authActions: {"loginCommand": ["agy", "login"], "statusCommand": ["agy", "login", "--status"], "configDirEnv": null, "officialDocsUrl": "https://antigravity.google/docs/cli", "interactiveHint": null} } : {}),
    authModes: [{ id: 'byos', label: 'Native account' }],
    permissionMapping: PERMISSIONS,
    capabilities: CAPABILITIES,
    settingsSchema: [
      { key: 'binaryPath', type: 'path', section: 'overview', hotReload: true, sensitive: false },
      {
        key: 'idleReleaseMinutes', type: 'number', section: 'diagnostics',
        hotReload: true, sensitive: false, default: 60,
      },
    ],
  };
}

export function mergeRegistryCatalog(handwritten: readonly RuntimeManifest[]): RuntimeManifest[] {
  const registry = registryFile as RegistryFile;
  if (!registry.version || !Array.isArray(registry.agents) || registry.agents.length < 47) {
    throw new Error('ACP registry snapshot is incomplete');
  }
  const opencode = handwritten.find(manifest => manifest.id === 'opencode');
  if (!opencode) throw new Error('OpenCode manifest is required to share discovery directories');
  const dirs = {
    unix: opencode.discovery.staticDirsUnix.filter(dir => dir !== '~/.opencode/bin'),
    win: opencode.discovery.staticDirsWin,
  };
  const reserved = new Set(handwritten.flatMap(manifest => manifest.discovery.binaryNames));
  const seen = new Set(handwritten.map(manifest => manifest.id));
  const extras: RuntimeManifest[] = [];
  for (const agent of registry.agents) {
    if (DEDUPED_REGISTRY_IDS.has(agent.id)) continue;
    const manifest = normalizeAgent(agent, dirs, reserved);
    if (seen.has(manifest.id)) throw new Error(`Duplicate runtime manifest id: ${manifest.id}`);
    seen.add(manifest.id);
    extras.push(manifest);
  }
  return [...handwritten, ...extras].sort(compareManifests);
}
