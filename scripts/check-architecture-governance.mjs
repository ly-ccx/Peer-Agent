import { execFileSync } from 'node:child_process';
import { existsSync, readdirSync, readFileSync, statSync } from 'node:fs';
import path from 'node:path';

const repoRoot = path.resolve(new URL('..', import.meta.url).pathname);

const failures = [];
const scope = process.argv[2] ?? 'all';

function fail(message) {
  failures.push(message);
}

function readText(relativePath) {
  return readFileSync(path.join(repoRoot, relativePath), 'utf8');
}

function collectFiles(rootRelativePath, extensions) {
  const rootPath = path.join(repoRoot, rootRelativePath);
  if (!existsSync(rootPath)) return [];
  const result = [];
  const stack = [rootPath];
  while (stack.length > 0) {
    const current = stack.pop();
    const stats = statSync(current);
    if (stats.isDirectory()) {
      const base = path.basename(current);
      if (base === 'node_modules' || base === 'target') continue;
      for (const entry of readdirSync(current)) {
        stack.push(path.join(current, entry));
      }
      continue;
    }
    if (extensions.some((ext) => current.endsWith(ext))) {
      result.push(current);
    }
  }
  return result;
}

function relative(filePath) {
  return path.relative(repoRoot, filePath);
}

// ADR 161 D2.1. A cumulative budget on a JSONL table blocks unrelated sessions.
for (const file of collectFiles('crates', ['.rs'])) {
  const source = readFileSync(file, 'utf8').replace(/\/\/[^\n]*/g, '');
  const names = new Set(['durable_jsonl']);
  for (const [, name] of source.matchAll(/\bdurable_jsonl\s+as\s+(\w+)/g)) names.add(name);
  const module = '(?:' + [...names].join('|') + ')';
  const obsolete = new RegExp(String.raw`\b${module}\s*::\s*(?:\{[^}]*?\b)?(?:read|encode)\b`);
  if (obsolete.test(source) || (path.basename(file) === 'durable_jsonl.rs' && /\bfn\s+(?:read|encode)\b/.test(source))) {
    fail(`${relative(file)}: ADR 161 requires per-record JSONL validation`);
  }
}

function assertAgentRules() {
  const agentPath = 'AGENTS.md';
  if (!existsSync(path.join(repoRoot, agentPath))) {
    fail('AGENTS.md is required at the repository root.');
    return;
  }

  const content = readText(agentPath);
  const requiredSnippets = [
    '端云能力代理设计原则',
    '模型负责认知',
    'Capability Provider',
    'Runtime Projection',
    'PermissionGrant',
    'Evidence',
    'System Context Rules',
    'Do not let renderer directly use `fs`, `child_process`',
  ];

  for (const snippet of requiredSnippets) {
    if (!content.includes(snippet)) {
      fail(`AGENTS.md is missing required governance text: ${snippet}`);
    }
  }
}

function assertArchitectureDocsStayLocal() {
  const gitignorePath = '.gitignore';
  if (!existsSync(path.join(repoRoot, gitignorePath))) {
    fail('.gitignore is missing.');
    return;
  }

  const gitignore = readText(gitignorePath);
  if (!/^\s*docs\/architecture\/\*\s*$/m.test(gitignore)) {
    fail('.gitignore must keep docs/architecture/* ignored because architecture docs are local-only.');
  }
  if (/^\s*!docs\/architecture\//m.test(gitignore)) {
    fail('.gitignore must not un-ignore individual docs/architecture files.');
  }

  const trackedArchitectureDocs = execFileSync('git', ['ls-files', 'docs/architecture'], {
    cwd: repoRoot,
    encoding: 'utf8',
  }).trim();
  if (trackedArchitectureDocs) {
    fail(`docs/architecture files must stay local-only, but git tracks:\n${trackedArchitectureDocs}`);
  }
}

/**
 * ADR 166 Wave 7 permanent anti-backflow architecture gates:
 * 1. `apps/desktop/` must never return;
 * 2. Root `package.json` and `pnpm-lock.yaml` must never reintroduce Electron / Playwright;
 * 3. `apps/desktop-nsh/Cargo.lock` must never reintroduce QuickJS / `nsh-js`;
 * 4. `apps/desktop-nsh/build/entitlements.mac.plist` must never reintroduce JIT / unsigned-memory / DYLD exemptions.
 */
function assertElectronPermanentlyRetiredAndNshHardened() {
  // Gate 1: Retired Electron desktop directory and React UI package must stay deleted.
  if (existsSync(path.join(repoRoot, 'apps/desktop'))) {
    fail('Retired Electron shell directory must stay permanently deleted: apps/desktop');
  }
  if (existsSync(path.join(repoRoot, 'packages/ui'))) {
    fail('Retired React UI package must stay permanently deleted: packages/ui');
  }

  // Gate 2: Root package.json and pnpm-lock.yaml must never reintroduce Electron or Playwright.
  const forbiddenNpmPackages = ['electron', 'electron-builder', 'electron-updater', 'playwright-core'];
  const rootPkgText = readText('package.json');
  const rootPkg = JSON.parse(rootPkgText);
  const rootDepSections = [
    rootPkg.dependencies ?? {},
    rootPkg.devDependencies ?? {},
    rootPkg.optionalDependencies ?? {},
    rootPkg.peerDependencies ?? {},
    rootPkg.pnpm?.overrides ?? {},
  ];
  for (const pkgName of forbiddenNpmPackages) {
    if (rootDepSections.some((section) => Object.prototype.hasOwnProperty.call(section, pkgName))) {
      fail(`package.json must not reintroduce retired dependency: ${pkgName}`);
    }
    const builtLists = [
      ...(rootPkg.pnpm?.onlyBuiltDependencies ?? []),
      ...(rootPkg.pnpm?.ignoredBuiltDependencies ?? []),
    ];
    if (builtLists.includes(pkgName) || builtLists.includes('electron-winstaller')) {
      fail(`package.json pnpm build dependency lists must not reference retired Electron packages (${pkgName}).`);
    }
  }

  const lockfilePath = 'pnpm-lock.yaml';
  if (!existsSync(path.join(repoRoot, lockfilePath))) {
    fail('pnpm-lock.yaml is missing.');
  } else {
    const lockfile = readText(lockfilePath);
    for (const pkgName of forbiddenNpmPackages) {
      const escaped = pkgName.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
      const re = new RegExp(`(?:^|[\\s'"/])${escaped}(?:@|:|\\s|$)`, 'm');
      if (re.test(lockfile)) {
        fail(`pnpm-lock.yaml must not contain retired package: ${pkgName}`);
      }
    }
  }

  // Gate 3: apps/desktop-nsh/Cargo.lock must stay 100% pure Rust (zero QuickJS / nsh-js).
  const nshLockPath = 'apps/desktop-nsh/Cargo.lock';
  if (!existsSync(path.join(repoRoot, nshLockPath))) {
    fail(`Pure-Rust NSH lockfile is missing: ${nshLockPath}`);
  } else {
    const nshLock = readText(nshLockPath);
    for (const forbiddenCrate of ['quickjs', 'rquickjs', 'nsh-js']) {
      if (new RegExp(`\\b${forbiddenCrate}\\b`, 'i').test(nshLock)) {
        fail(`${nshLockPath} must not contain forbidden JS runtime crate: ${forbiddenCrate}`);
      }
    }
  }

  // Gate 4: macOS Hardened Runtime entitlements must keep zero JIT / unsigned-memory / DYLD exemptions.
  const entitlementsPath = 'apps/desktop-nsh/build/entitlements.mac.plist';
  if (!existsSync(path.join(repoRoot, entitlementsPath))) {
    fail(`macOS NSH entitlements plist is missing: ${entitlementsPath}`);
  } else {
    const plist = readText(entitlementsPath);
    for (const forbiddenKey of [
      'allow-jit',
      'allow-unsigned-executable-memory',
      'allow-dyld-environment-variables',
    ]) {
      if (plist.includes(forbiddenKey)) {
        fail(`${entitlementsPath} must not contain forbidden macOS entitlement: ${forbiddenKey}`);
      }
    }
  }

  // Pure-Rust NSH desktop entry & CLI/TUI isolation.
  if (!existsSync(path.join(repoRoot, 'apps/desktop-nsh/Cargo.toml'))) {
    fail('Pure-Rust desktop manifest is missing: apps/desktop-nsh/Cargo.toml');
  }
  const tuiFiles = [...collectFiles('crates/peer-tui/src', ['.rs']), ...collectFiles('crates/peer-cli/src', ['.rs'])];
  for (const filePath of tuiFiles) {
    const content = readFileSync(filePath, 'utf8');
    if (/apps\/desktop(?:\/|$)|desktop\/electron\/main|@peer-agent\/desktop/.test(content)) {
      fail(`${relative(filePath)} must not import or reference retired Electron Desktop production source.`);
    }
  }
}

function assertNoStreamReplaceChannel() {
  const forbiddenChannel = ['chat', 'stream', 'replace'].join(':');
  const files = [
    ...collectFiles('packages', ['.ts', '.tsx', '.js', '.jsx', '.mjs']),
    ...collectFiles('apps/desktop-nsh/src', ['.rs']),
  ];

  for (const filePath of files) {
    const content = readFileSync(filePath, 'utf8');
    if (content.includes(forbiddenChannel)) {
      fail(`${relative(filePath)} references forbidden stream replacement channel ${forbiddenChannel}. Use append-only delta/done/error/tool events.`);
    }
  }
}

function assertSystemContextProtocolContracts() {
  const protocolPath = 'packages/protocol/src/system-context.ts';
  if (!existsSync(path.join(repoRoot, protocolPath))) {
    fail('System Context protocol contracts must live in packages/protocol/src/system-context.ts.');
    return;
  }
  const protocol = readText(protocolPath);
  for (const snippet of [
    'AttachmentContextItem',
    'ConfigInstructionContextItem',
    'ContextExtensionItem',
    'ContinuityContextItem',
    'ChatSendRequest',
    'PromptBaselineRecord',
    'PromptContextEpochRecord',
    'PromptSnapshotIndexEntry',
    'contextEpochId',
  ]) {
    if (!protocol.includes(snippet)) {
      fail(`${protocolPath} is missing required contract ${snippet}.`);
    }
  }

  for (const rustSystemContextPath of [
    'crates/peer-runtime/src/system_context/instructions.rs',
    'crates/peer-runtime/src/system_context/ordinary.rs',
    'crates/peer-runtime/src/system_context/continuity.rs',
    'crates/peer-runtime/src/system_context/explorer.rs',
    'crates/peer-runtime/src/system_context/delegated.rs',
    'crates/peer-core-rpc/src/diagnostics_rpc.rs',
  ]) {
    if (!existsSync(path.join(repoRoot, rustSystemContextPath))) {
      fail(`Required Rust System Context module is missing: ${rustSystemContextPath}`);
    }
  }

  const host = readText('crates/peer-runtime/src/conversation_host.rs');
  if (!host.includes('assemble_conversation_context(')) {
    fail('The native conversation host must assemble the canonical System Context.');
  }
  for (const file of collectFiles('crates/peer-cli/src', ['.rs']).concat(collectFiles('crates/peer-tui/src', ['.rs']))) {
    const source = readFileSync(file, 'utf8');
    if (/BASE_SYSTEM_PROMPT|PLAN_MODE_SYSTEM_PROMPT|GOAL_MODE_SYSTEM_PROMPT|formatSystemContextBlocks/.test(source)) {
      fail(`${relative(file)} must delegate prompt construction to the shared runtime.`);
    }
  }
}

function assertProviderAdaptersOwnProviderStreaming() {
  for (const rustPath of [
    'crates/peer-runtime/src/model.rs',
    'crates/peer-runtime/src/model_config/crud.rs',
    'crates/peer-runtime/src/model_config/models_catalog.rs',
    'crates/peer-runtime/src/model_config/account_usage.rs',
    'crates/peer-core-rpc/src/classic_llm.rs',
    'crates/peer-core-rpc/src/llm_coordinator.rs',
    'crates/peer-runtime/src/mcp_manage.rs',
    'crates/peer-core-rpc/src/classic_mcp.rs',
    'crates/peer-core-rpc/src/mcp_coordinator.rs',
  ]) {
    if (!existsSync(path.join(repoRoot, rustPath))) {
      fail(`Rust Core LLM/MCP module is missing: ${rustPath}`);
    }
  }
}

function assertToolSchemasMaterializeFromRuntimeProjection() {
  for (const rustPath of [
    'crates/peer-runtime/src/capability.rs',
    'crates/peer-runtime/src/providers.rs',
  ]) {
    if (!existsSync(path.join(repoRoot, rustPath))) {
      fail(`Rust Runtime Projection module is missing: ${rustPath}`);
    }
  }
}

function assertDesktopConvergedOnRustCore() {
  for (const retiredPath of [
    'packages/credential-helper',
    'packages/runtime-sdk',
    'packages/system-context',
    'packages/conversation-store',
    'packages/runtime-core',
    'packages/runtime-node',
    'packages/ui',
    'apps/desktop',
  ]) {
    if (existsSync(path.join(repoRoot, retiredPath))) {
      fail(`Retired legacy package/shell must stay deleted: ${retiredPath}`);
    }
  }

  for (const rustRpcModule of [
    'crates/peer-core-rpc/src/settings_rpc.rs',
    'crates/peer-core-rpc/src/workspace_rpc.rs',
    'crates/peer-core-rpc/src/model_routing_rpc.rs',
    'crates/peer-core-rpc/src/classic_skills.rs',
    'crates/peer-core-rpc/src/input_prediction_rpc.rs',
    'crates/peer-core-rpc/src/project_attachments_rpc.rs',
    'crates/peer-core-rpc/src/obligation_log.rs',
    'crates/peer-core-rpc/src/fs_rpc.rs',
    'crates/peer-core-rpc/src/resource_edit_rpc.rs',
    'crates/peer-core-rpc/src/interactive_rpc.rs',
    'crates/peer-core-rpc/src/task_overview_rpc.rs',
    'crates/peer-core-rpc/src/diagnostics_rpc.rs',
    'crates/peer-core-rpc/src/selection_rpc.rs',
    'crates/peer-core-rpc/src/notifications_rpc.rs',
    'crates/peer-core-rpc/src/local_client/mod.rs',
  ]) {
    if (!existsSync(path.join(repoRoot, rustRpcModule))) {
      fail(`Required Rust Peer Core RPC module is missing: ${rustRpcModule}`);
    }
  }

  const rustProdFiles = [
    ...collectFiles('crates', ['.rs']),
    ...collectFiles('apps/desktop-nsh/src', ['.rs']),
  ].filter((filePath) => !/\/tests\//.test(filePath) && !/\.test\./.test(filePath));
  const retiredIpcPatterns = [
    { label: 'goalPlans:', re: /\bgoalPlans:/ },
    { label: 'remote-access: (non-daemon)', re: /(?<![a-zA-Z0-9-])remote-access:/ },
    { label: 'client-tool:execute', re: /client-tool:execute/ },
    { label: 'shell:permissions:', re: /shell:permissions:/ },
    { label: 'shell:tasks:', re: /shell:tasks:/ },
    { label: 'host.goal.', re: /host\.goal\./ },
    { label: 'host.interactive.validate', re: /host\.interactive\.validate/ },
  ];
  for (const filePath of rustProdFiles) {
    const content = readFileSync(filePath, 'utf8');
    const rel = relative(filePath);
    for (const { label, re } of retiredIpcPatterns) {
      if (re.test(content)) {
        fail(`${rel} must not reference retired IPC / abolished reverse callback ${label}.`);
      }
    }
  }
}

function assertPromptBaselineIsRecorded() {
  const diagnosticsRpcPath = 'crates/peer-core-rpc/src/diagnostics_rpc.rs';
  if (!existsSync(path.join(repoRoot, diagnosticsRpcPath))) {
    fail(`Rust diagnostics prompt snapshot RPC module is missing: ${diagnosticsRpcPath}`);
    return;
  }
  const diagnosticsRpc = readText(diagnosticsRpcPath);
  for (const snippet of [
    'record_prompt_snapshot',
    'handle_snapshots_list',
    'handle_snapshots_get',
    'handle_context_epochs_list',
    'handle_context_epochs_events',
    'handle_context_epochs_chain',
    'context-epochs.jsonl',
    'context-epoch-events.jsonl',
  ]) {
    if (!diagnosticsRpc.includes(snippet)) {
      fail(`${diagnosticsRpcPath} must maintain durable prompt snapshot / Context Epoch records (${snippet}).`);
    }
  }
  const settingsRpc = readText('crates/peer-core-rpc/src/settings_rpc.rs');
  if (!settingsRpc.includes('record_prompt_snapshot')) {
    fail('settings_rpc.rs must record an instruction_change prompt baseline on systemInstructions updates.');
  }
  const classicLlm = readText('crates/peer-core-rpc/src/classic_llm.rs');
  if (!classicLlm.includes('record_prompt_snapshot')) {
    fail('classic_llm.rs must record a model_switch prompt baseline on default provider changes.');
  }
  const classicRpc = readText('crates/peer-core-rpc/src/classic.rs');
  if (!classicRpc.includes('record_prompt_snapshot')) {
    fail('classic.rs handle_compact must record a manual_compact prompt baseline.');
  }
}

function assertContextAccountingPolicyIsCentralized() {
  const protocol = readText('packages/protocol/src/context-accounting.ts');
  const classicHost = readText('crates/peer-cli/src/terminal/classic.rs');
  const nativeCognition = readText('crates/peer-runtime/src/cognition.rs');
  const nativeCapacity = readText('crates/peer-runtime/src/context_accounting.rs');
  const classicView = readText('crates/peer-tui/src/classic_view.rs');

  if (!protocol.includes('export interface ContextAccountingSnapshot')) {
    fail('Protocol must define ContextAccountingSnapshot as the cross-host context-capacity state.');
  }
  if (!protocol.includes('export function contextAccountingModelKey')) {
    fail('Protocol must own the canonical providerId::modelId context identity.');
  }
  for (const legacy of ['requestProjection', 'nextRequestInputTokens', 'compactionPressureTokens']) {
    const rustName = legacy.replace(/[A-Z]/g, (letter) => '_' + letter.toLowerCase());
    if (classicHost.includes(legacy) || classicHost.includes(rustName)) {
      fail(`TUI controller must not retain legacy context state (${legacy}).`);
    }
  }
  if (!classicHost.includes('store.read_context_snapshot(') || /fn (?:estimate_context|estimate_pressure)/.test(classicHost)) {
    fail('TUI controller must consume ContextAccountingSnapshot instead of a host-local pressure estimator.');
  }
  const classicConversationsRpc = readText('crates/peer-core-rpc/src/classic_conversations.rs');
  for (const required of [
    'handle_context_restored',
    'read_context_snapshot',
  ]) {
    if (!classicConversationsRpc.includes(required)) {
      fail(`Rust Core classic.chat.context_restored is missing durable provider evidence seam: ${required}.`);
    }
  }
  for (const forbidden of [
    'latestObservedUsageFromMessages',
    'getLatestObservedUsage',
  ]) {
    const rustName = forbidden.replace(/[A-Z]/g, (letter) => '_' + letter.toLowerCase());
    if ([nativeCognition, nativeCapacity, classicHost].some((source) => source.includes(rustName))) {
      fail(`Context restore must never read billing/message usage: ${forbidden}.`);
    }
  }
  if (
    !nativeCognition.includes('store.read_context_snapshot(&history, &key)')
    || !/capacity\s*\.restore\(\s*saved\.as_ref\(\)/.test(nativeCognition)
    || !nativeCapacity.includes('let observed = &v["lastObserved"]')
    || !nativeCapacity.includes('observed["source"] == "provider_usage"')
  ) {
    fail('TUI restore must consume the shared context observation sidecar.');
  }
  if (!readText('crates/peer-store/src/conversation_execution.rs').includes('.finish_runtime_usage(')) {
    fail('Rust peer-store must own the scoped runtime-turn persistence seam.');
  }
  if (!/None if view\.messages\.is_empty\(\)[\s\S]{0,180}Some\(0\)[\s\S]{0,60}None => None/.test(classicView)) {
    fail('A brand-new empty TUI conversation must display 0%, while restored unknown stays unknown.');
  }
}

function assertNoErrorSwallowingInAuthorityPaths() {
  // ADR 172 §2.2: authority, lease, fence, policy, and compat hot paths must
  // classify errors via explicit three-state verdicts instead of swallowing
  // them with `.ok()` or `.unwrap_or(false)`.
  const guardedFiles = [
    'crates/peer-runtime/src/harness/authority.rs',
    'crates/peer-store/src/authority_events.rs',
    'crates/peer-store/src/authority_events/macos.rs',
    'crates/peer-store/src/lease.rs',
    'crates/peer-store/src/matter/v10/compat.rs',
  ];
  for (const rel of guardedFiles) {
    const abs = path.join(repoRoot, rel);
    if (!existsSync(abs)) continue;
    const raw = readFileSync(abs, 'utf8');
    // Strip trailing `#[cfg(test)]` module and line comments so only production paths are checked.
    const testIdx = raw.indexOf('#[cfg(test)]');
    const prod = (testIdx >= 0 ? raw.slice(0, testIdx) : raw)
      .split('\n')
      .map((line) => line.replace(/\/\/.*$/, ''))
      .join('\n');
    const okMatch = prod.match(/\.ok\(\)/);
    if (okMatch) {
      fail(`${rel}: forbidden .ok() error swallow in authority/lease/compat hot path (ADR 172 §2.2).`);
    }
    const uwofMatch = prod.match(/\.unwrap_or\(false\)/);
    if (uwofMatch) {
      fail(`${rel}: forbidden .unwrap_or(false) error swallow in authority/lease/compat hot path (ADR 172 §2.2).`);
    }
  }
}

if (scope === 'desktop-main' || scope === 'nsh-desktop') {
  assertElectronPermanentlyRetiredAndNshHardened();
} else if (scope === 'all') {
  assertAgentRules();
  assertArchitectureDocsStayLocal();
  assertElectronPermanentlyRetiredAndNshHardened();
  assertNoStreamReplaceChannel();
  assertSystemContextProtocolContracts();
  assertProviderAdaptersOwnProviderStreaming();
  assertToolSchemasMaterializeFromRuntimeProjection();
  assertDesktopConvergedOnRustCore();
  assertPromptBaselineIsRecorded();
  assertContextAccountingPolicyIsCentralized();
  assertNoErrorSwallowingInAuthorityPaths();
} else {
  fail(`Unknown architecture governance scope: ${scope}`);
}

if (failures.length > 0) {
  console.error('Architecture governance check failed:');
  for (const failure of failures) {
    console.error(`- ${failure}`);
  }
  process.exit(1);
}

console.log('Architecture governance check passed.');
