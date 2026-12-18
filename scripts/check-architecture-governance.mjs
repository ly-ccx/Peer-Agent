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
      if (path.basename(current) === 'node_modules') continue;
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

function assertRendererHasNoHighPrivilegeImports() {
  const files = collectFiles('apps/desktop/renderer/src', ['.ts', '.tsx', '.js', '.jsx'])
    .filter((filePath) => !/\.(?:test|spec)\.[jt]sx?$/.test(filePath));
  const forbiddenPatterns = [
    {
      label: 'fs import',
      pattern: /(?:from\s+['"](?:node:)?fs(?:\/promises)?['"]|require\(['"](?:node:)?fs(?:\/promises)?['"]\))/,
    },
    {
      label: 'child_process import',
      pattern: /(?:from\s+['"](?:node:)?child_process['"]|require\(['"](?:node:)?child_process['"]\))/,
    },
    {
      label: 'direct ipcRenderer usage',
      pattern: /\bipcRenderer\b/,
    },
  ];

  for (const filePath of files) {
    const content = readFileSync(filePath, 'utf8');
    for (const { label, pattern } of forbiddenPatterns) {
      if (pattern.test(content)) {
        fail(`Renderer file ${relative(filePath)} contains forbidden ${label}. Use preload typed APIs instead.`);
      }
    }
  }
}

function assertConversationStreamRouterIsAppSingleton() {
  const app = readText('apps/desktop/renderer/src/App.tsx');
  const readOnlyView = readText('apps/desktop/renderer/src/project-agent/drawer/ReadOnlyConversationView.tsx');
  const router = readText('apps/desktop/renderer/src/chat/hooks/useConversationStreamRouter.ts');

  if (!app.includes('useConversationStreamRouter(')) {
    fail('App.tsx must mount useConversationStreamRouter exactly once at the application root.');
  }
  if (readOnlyView.includes('useConversationStreamRouter(')) {
    fail('ReadOnlyConversationView.tsx must not subscribe to chatStream events; the App-level router is the only subscriber.');
  }
  for (const retiredPath of [
    'apps/desktop/renderer/src/chat/components/ChatSurface.tsx',
    'apps/desktop/renderer/src/chat/components/GoalPlanPanel.tsx',
  ]) {
    if (existsSync(path.join(repoRoot, retiredPath))) {
      fail(`Retired legacy Classic UI surface must stay deleted: ${retiredPath}`);
    }
  }
  if (!router.includes('acquireStreamRouterLease') || !router.includes('releaseStreamRouterLease')) {
    fail('useConversationStreamRouter must keep the module-level singleton lease so a second instance cannot subscribe.');
  }
}

function assertNoStreamReplaceChannel() {
  const forbiddenChannel = ['chat', 'stream', 'replace'].join(':');
  const files = [
    ...collectFiles('apps/desktop/electron', ['.mjs', '.cjs', '.js']),
    ...collectFiles('apps/desktop/renderer/src', ['.ts', '.tsx', '.js', '.jsx']),
    ...collectFiles('packages', ['.ts', '.tsx', '.js', '.jsx', '.mjs']),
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

  const preloadContract = readText('apps/desktop/renderer/src/preload/contracts/bootstrapPreloadApi.ts');
  if (!preloadContract.includes('ChatSendRequest')) {
    fail('BootstrapPreloadApi.chatSend must use protocol ChatSendRequest, not an ad hoc inline payload.');
  }

  const main = readText('apps/desktop/electron/main/main.mjs');
  if (!main.includes('configInstructions') || !main.includes('contextExtensions')) {
    fail('main.mjs chat:send must pass protocol configInstructions/contextExtensions into classicCoreBridge.');
  }

  // ADR 165 Wave 2B: System Context assembly lives in Rust `crates/peer-runtime/src/system_context/`.
  // Legacy `@peer-agent/system-context` package is retired.
  for (const rustSystemContextPath of [
    'crates/peer-runtime/src/system_context/instructions.rs',
    'crates/peer-runtime/src/system_context/ordinary.rs',
    'crates/peer-runtime/src/system_context/continuity.rs',
    'crates/peer-runtime/src/system_context/explorer.rs',
    'crates/peer-runtime/src/system_context/delegated.rs',
  ]) {
    if (!existsSync(path.join(repoRoot, rustSystemContextPath))) {
      fail(`Required Rust System Context module is missing: ${rustSystemContextPath}`);
    }
  }
  const desktopPromptAdapter = readText('apps/desktop/electron/main/prompt/index.mjs');
  if (/from\s+['"]@peer-agent\/system-context/.test(desktopPromptAdapter)) {
    fail('Desktop prompt adapter must not import retired @peer-agent/system-context.');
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
  // ADR 165 Wave 1A: LLM provider streaming, config CRUD, OAuth, model catalog, and quota
  // live 100% in Rust `peer-runtime` + `peer-core-rpc`. Legacy JS provider modules stay deleted.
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
  const projectionMaterializerPath = 'apps/desktop/electron/main/tools/runtime-projection-tool-materializer.mjs';
  if (!existsSync(path.join(repoRoot, projectionMaterializerPath))) {
    fail(`Runtime Projection tool materializer is missing: ${projectionMaterializerPath}`);
    return;
  }
  const projectionMaterializer = readText(projectionMaterializerPath);
  for (const snippet of [
    'createRuntimeProjectionFromToolRegistry',
    'buildOpenAIToolsFromRuntimeProjection',
    'buildAnthropicToolsFromRuntimeProjection',
  ]) {
    if (!projectionMaterializer.includes(snippet)) {
      fail(`${projectionMaterializerPath} is missing ${snippet}.`);
    }
  }

  const toolIndex = readText('apps/desktop/electron/main/tools/index.mjs');
  if (!toolIndex.includes('createRuntimeProjectionFromToolRegistry')) {
    fail('tools/index.mjs must create Runtime Projection before materializing provider tools.');
  }
  if (!toolIndex.includes('buildOpenAIToolsFromRuntimeProjection')) {
    fail('tools/index.mjs must materialize OpenAI tools from Runtime Projection.');
  }
  if (!toolIndex.includes('buildAnthropicToolsFromRuntimeProjection')) {
    fail('tools/index.mjs must materialize Anthropic tools from Runtime Projection.');
  }
}

function assertToolPromptsAreAssetBacked() {
  for (const filePath of [
    'apps/desktop/electron/main/tools/prompts/bash.txt',
    'apps/desktop/electron/main/tools/prompts/read_file.txt',
    'apps/desktop/electron/main/tools/prompts/edit_file.txt',
    'apps/desktop/electron/main/tools/prompts/write_file.txt',
  ]) {
    if (!existsSync(path.join(repoRoot, filePath))) {
      fail(`Tool prompt asset is missing: ${filePath}`);
    }
  }

  const legacyDefinitions = readText('apps/desktop/electron/main/tools/legacy-local-tool-definitions.mjs');
  for (const forbidden of [
    'function bashPrompt',
    'function readFilePrompt',
    'function editFilePrompt',
    'function writeFilePrompt',
    'bulletList',
    'joinPromptSections',
  ]) {
    if (legacyDefinitions.includes(forbidden)) {
      fail(`legacy-local-tool-definitions.mjs must not inline tool prompt text or rendering helpers (${forbidden}); use tools/prompts/*.txt.`);
    }
  }
  if (!legacyDefinitions.includes('readPromptAsset')) {
    fail('legacy-local-tool-definitions.mjs must load tool descriptions from tools/prompts/*.txt.');
  }
}

function assertDesktopConvergedOnRustCore() {
  for (const retiredPath of [
    'apps/desktop/electron/main/chat-runtime',
    'apps/desktop/electron/main/agent-host',
    'apps/desktop/electron/main/llm-chat-service.mjs',
    'apps/desktop/electron/main/goal-runner.mjs',
    'apps/desktop/electron/main/context-compactor.mjs',
    'apps/desktop/electron/main/runtime-gateway/local-file-provider.mjs',
    'apps/desktop/electron/main/runtime-gateway/local-shell-provider.mjs',
    'apps/desktop/electron/main/runtime-gateway/local-goal-provider.mjs',
    'apps/desktop/electron/main/runtime-gateway/local-search-aggregate-provider.mjs',
    'apps/desktop/electron/main/runtime-gateway/legacy-llm-local-tool-provider.mjs',
    'apps/desktop/electron/main/llm-config-store.mjs',
    'apps/desktop/electron/main/llm-oauth',
    'apps/desktop/electron/main/provider-credential-resolver.mjs',
    'apps/desktop/electron/main/provider-channels.mjs',
    'apps/desktop/electron/main/provider-connectivity.mjs',
    'apps/desktop/electron/main/account-usage.mjs',
    'apps/desktop/electron/main/subscription-quota.mjs',
    'apps/desktop/electron/main/provider-adapters',
    'apps/desktop/electron/main/provider-encoders',
    'apps/desktop/electron/main/provider-transports',
    'apps/desktop/electron/main/provider-diagnostics',
    'apps/desktop/electron/main/host-runtime/model-config-file.mjs',
    'apps/desktop/electron/main/host-runtime/shared-model-config.mjs',
    'apps/desktop/electron/main/mcp-credential-store.mjs',
    'apps/desktop/electron/main/mcp-oauth-callback.mjs',
    'apps/desktop/electron/main/mcp-client.mjs',
    'apps/desktop/electron/main/mcp-application-service.mjs',
    'apps/desktop/electron/main/password-vault-store.mjs',
    'apps/desktop/electron/main/password-vault-fill-application-service.mjs',
    'apps/desktop/electron/main/ipc/register-password-vault-ipc.mjs',
    'apps/desktop/electron/main/session-import',
    'apps/desktop/electron/main/browser-session-import-application-service.mjs',
    'apps/desktop/electron/main/model-credential-client.mjs',
    'apps/desktop/electron/main/signed-helper-worker.cjs',
    'packages/credential-helper',
    // ADR 165 Wave 2A: retired Electron main settings / workspace / routing / skills / input-prediction JS stores.
    'apps/desktop/electron/main/settings-store.mjs',
    'apps/desktop/electron/main/settings-application-service.mjs',
    'apps/desktop/electron/main/session-store.mjs',
    'apps/desktop/electron/main/capability-registry.mjs',
    'apps/desktop/electron/main/pending-task-store.mjs',
    'apps/desktop/electron/main/pending-task-application-service.mjs',
    'apps/desktop/electron/main/workspace-application-service.mjs',
    'apps/desktop/electron/main/project-index.mjs',
    'apps/desktop/electron/main/workspace-file-search.mjs',
    'apps/desktop/electron/main/routing-runtime-directory.mjs',
    'apps/desktop/electron/main/skill-store.mjs',
    'apps/desktop/electron/main/skill-install-target.mjs',
    'apps/desktop/electron/main/skill-marketplace-service.mjs',
    'apps/desktop/electron/main/skillhub-api-client.mjs',
    'apps/desktop/electron/main/skillhub-marketplace-service.mjs',
    'apps/desktop/electron/main/skillhub-verified-installer.mjs',
    'apps/desktop/electron/main/qoder-marketplace-service.mjs',
    'apps/desktop/electron/main/input-prediction',
    'apps/desktop/electron/main/host-runtime/settings-migrations.mjs',
    'apps/desktop/electron/main/host-runtime/project-registry.mjs',
    'apps/desktop/electron/main/host-runtime/skill-store.mjs',
    'apps/desktop/electron/main/host-runtime/input-prediction',
    // ADR 165 Wave 2B: retired host-runtime super-barrel, conversation/automation/usage/project-agent JS fallbacks,
    // dead JS kernel modules, and retired TS workspace packages (@peer-agent/runtime-sdk, @peer-agent/system-context).
    'apps/desktop/electron/main/host-runtime/index.mjs',
    'apps/desktop/electron/main/host-runtime/storage.mjs',
    'apps/desktop/electron/main/host-runtime/models.mjs',
    'apps/desktop/electron/main/host-runtime/providers.mjs',
    'apps/desktop/electron/main/host-runtime/project-agent.mjs',
    'apps/desktop/electron/main/host-runtime/automation-store.mjs',
    'apps/desktop/electron/main/host-runtime/tool-artifact-store.mjs',
    'apps/desktop/electron/main/host-runtime/model-router.mjs',
    'apps/desktop/electron/main/host-runtime/model-catalog.mjs',
    'apps/desktop/electron/main/host-runtime/model-channel-wire.mjs',
    'apps/desktop/electron/main/host-runtime/model-provider-contracts.mjs',
    'apps/desktop/electron/main/host-runtime/project-agent/obligation-log.mjs',
    'apps/desktop/electron/main/host-runtime/project-agent/execution-scheduler.mjs',
    'apps/desktop/electron/main/conversation-application-service.mjs',
    'apps/desktop/electron/main/conversation-load-handle.mjs',
    'apps/desktop/electron/main/conversation-model-binding.mjs',
    'apps/desktop/electron/main/conversation-read-projection.mjs',
    'apps/desktop/electron/main/conversation-store.mjs',
    'apps/desktop/electron/main/automation-runtime-owner.mjs',
    'apps/desktop/electron/main/automation-chat-proposal-service.mjs',
    'apps/desktop/electron/main/automation-store.mjs',
    'apps/desktop/electron/main/usage-stats.mjs',
    'apps/desktop/electron/main/usage-daily.mjs',
    'apps/desktop/electron/main/usage-day.mjs',
    'apps/desktop/electron/main/usage-pricing.mjs',
    'apps/desktop/electron/main/usage-request-log.mjs',
    'apps/desktop/electron/main/cache-hit-rate.mjs',
    'apps/desktop/electron/main/inline-canvas-file.mjs',
    'apps/desktop/electron/main/file-revision.mjs',
    'apps/desktop/electron/main/project-agent/attention-expiry.mjs',
    'apps/desktop/electron/main/project-agent/model-controls.mjs',
    'apps/desktop/electron/main/project-agent/profile-policy.mjs',
    'apps/desktop/electron/main/project-agent/bot-access-policy-service.mjs',
    'packages/runtime-sdk',
    'packages/system-context',
    // ADR 165 Wave 3A: retired Electron main FileAccess / DocumentPreview / Git / Project-Git /
    // ResourceEdit (and project-runtime SQLite) / InteractiveResults (OpenUI) JS services & stores.
    'apps/desktop/electron/main/file-access-application-service.mjs',
    'apps/desktop/electron/main/bot-document-reference.mjs',
    'apps/desktop/electron/main/bot-document-sources.mjs',
    'apps/desktop/electron/main/document-observation.mjs',
    'apps/desktop/electron/main/document-preview-access.mjs',
    'apps/desktop/electron/main/document-preview-diff.mjs',
    'apps/desktop/electron/main/document-preview-path.mjs',
    'apps/desktop/electron/main/document-preview-sources.mjs',
    'apps/desktop/electron/main/git-document-reader.mjs',
    'apps/desktop/electron/main/historical-document-path.mjs',
    'apps/desktop/electron/main/project-agent/bot-git-service.mjs',
    'apps/desktop/electron/main/project-agent/work-panel-git-status.mjs',
    'apps/desktop/electron/main/host-runtime/git-read.mjs',
    'apps/desktop/electron/main/resource-edit-application-service.mjs',
    'apps/desktop/electron/main/resource-edit-execution-journal.mjs',
    'apps/desktop/electron/main/resource-edit-execution-record.mjs',
    'apps/desktop/electron/main/resource-edit-permission-bridge.mjs',
    'apps/desktop/electron/main/resource-edit-runtime.mjs',
    'apps/desktop/electron/main/resource-edit-sources.mjs',
    'apps/desktop/electron/main/resource-edit-submission-host.mjs',
    'apps/desktop/electron/main/resource-edit-submission-service.mjs',
    'apps/desktop/electron/main/host-runtime/project-agent/resource-edit-storage.mjs',
    'apps/desktop/electron/main/host-runtime/project-agent/resource-edit-execution-storage.mjs',
    'apps/desktop/electron/main/host-runtime/project-agent/bot-access-policy.mjs',
    'apps/desktop/electron/main/host-runtime/project-agent/input-queue-lock.mjs',
    'apps/desktop/electron/main/host-runtime/sqlite',
    'apps/desktop/electron/main/local-conditional-file-provider.mjs',
    'apps/desktop/electron/main/resource-file-replace-projection.mjs',
    'apps/desktop/electron/main/file-mutation-lock.mjs',
    'apps/desktop/electron/main/versioned-file-diff.mjs',
    'apps/desktop/electron/main/interactive-results',
    'apps/desktop/electron/main/host-runtime/interactive-results.mjs',
    'apps/desktop/electron/main/host-runtime/interactive-results',
  ]) {
    if (existsSync(path.join(repoRoot, retiredPath))) {
      fail(`Retired Desktop TS agent engine artifact must stay deleted: ${retiredPath}`);
    }
  }

  // ADR 165 Wave 2A + 2B + 3A: required Rust RPC modules owning Settings, Workspace, ModelRouting,
  // Skills, InputPrediction, Project Attachments/InlineCanvas, Obligation Audit Log,
  // FileAccess/FS/Git, ResourceEdit, and InteractiveResults/OpenUI.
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
  ]) {
    if (!existsSync(path.join(repoRoot, rustRpcModule))) {
      fail(`Required Rust Peer Core Wave 2A/3A RPC module is missing: ${rustRpcModule}`);
    }
  }

  // ADR 165 Wave 1B + Wave 2A: Electron main production code must not use safeStorage, plaintext fallback,
  // legacy password-vault / Chrome Cookie session-import, JS MCP stores, @peer-agent/credential-helper,
  // or directly read/write/watch settings.json, pending-task.json, projects/registry.json, or input-prediction.jsonl.
  const desktopMainProdFiles = collectFiles('apps/desktop/electron/main', ['.mjs', '.cjs', '.js', '.ts'])
    .filter((filePath) => !/\.test\.[^/]+$/.test(filePath));
  const forbiddenMainTokens = [
    'safeStorage',
    'plaintext.local',
    'password-vault.json',
    'mcp-credentials.json',
    'mcp-registry.json',
    '@peer-agent/credential-helper',
    'chrome-keychain',
    'settings.json',
    'pending-task.json',
    'projects/registry.json',
    'input-prediction.jsonl',
  ];
  for (const filePath of desktopMainProdFiles) {
    const content = readFileSync(filePath, 'utf8');
    const rel = relative(filePath);
    for (const token of forbiddenMainTokens) {
      if (content.includes(token)) {
        fail(`${rel} must not contain retired Wave 1B/2A token (${token}).`);
      }
    }
  }

  const settingsIpc = readText('apps/desktop/electron/main/ipc/register-settings-ipc.mjs');
  if (settingsIpc.includes('usage-request-log.mjs')) {
    fail('register-settings-ipc.mjs must not directly import usage-request-log.mjs (ADR 165 Wave 2A).');
  }

  const desktopPkg = JSON.parse(readText('apps/desktop/package.json'));
  const desktopDeps = {
    ...(desktopPkg.dependencies || {}),
    ...(desktopPkg.devDependencies || {}),
    ...(desktopPkg.optionalDependencies || {}),
  };
  for (const retiredDep of [
    '@peer-agent/credential-helper',
    '@peer-agent/runtime-sdk',
    '@peer-agent/system-context',
  ]) {
    if (retiredDep in desktopDeps) {
      fail(`apps/desktop/package.json must not depend on retired ${retiredDep}.`);
    }
  }

  // ADR 165 Wave 2B: renderer must have zero imports from all 4 legacy TS packages.
  const rendererFiles = collectFiles('apps/desktop/renderer/src', ['.ts', '.tsx', '.js', '.jsx', '.mjs']);
  const legacyRendererPkgRe = /@peer-agent\/(?:conversation-store|runtime-core|runtime-sdk|system-context)(?:['"/]|$)/;
  for (const filePath of rendererFiles) {
    const content = readFileSync(filePath, 'utf8');
    if (legacyRendererPkgRe.test(content)) {
      fail(`Renderer file ${relative(filePath)} must not import retired/legacy TS packages (ADR 165 Wave 2B).`);
    }
  }

  // ADR 165 Wave 2B: zero fs.watch / watch( in Electron main project-agent production files,
  // and main.mjs must not directly watch ~/.peer-agent business directories/files.
  const projectAgentProdFiles = collectFiles('apps/desktop/electron/main/project-agent', ['.mjs', '.cjs', '.js'])
    .filter((filePath) => !/\.test\.[^/]+$/.test(filePath));
  for (const filePath of projectAgentProdFiles) {
    const content = readFileSync(filePath, 'utf8');
    if (/\b(?:fs\.watch|fsWatch|watch)\s*\(/.test(content)) {
      fail(`${relative(filePath)} must not call fs.watch/watch() (ADR 165 Wave 2B — Rust Core emits change notifications).`);
    }
  }
  const mainSourceForWatchCheck = readText('apps/desktop/electron/main/main.mjs');
  const mainWatchCalls = [...mainSourceForWatchCheck.matchAll(/\b(?:fs\.watch|fsWatch)\s*\(/g)];
  if (mainWatchCalls.length > 0) {
    fail(`apps/desktop/electron/main/main.mjs has ${mainWatchCalls.length} fs.watch calls; Wave 3A moved workspace watching to Rust notify (fs.watch_dirs).`);
  }

  // ADR 165 Wave 3A: zero host.interactive.validate reverse callback across Electron main and Rust crates.
  const rustProdFiles = collectFiles('crates', ['.rs'])
    .filter((filePath) => !/\/tests\//.test(filePath) && !/\.test\./.test(filePath));
  for (const filePath of [...desktopMainProdFiles, ...rustProdFiles]) {
    const content = readFileSync(filePath, 'utf8');
    if (content.includes('host.interactive.validate')) {
      fail(`${relative(filePath)} must not reference abolished reverse callback host.interactive.validate (ADR 165 Wave 3A).`);
    }
  }

  // ADR 165 Wave 3A: Electron main production code must not open SQLite directly (node:sqlite /
  // DatabaseSync / better-sqlite3). Exact 2-file allowlist for legacy Gateway remote-access:* stores,
  // scheduled for physical deletion together with this allowlist in Wave 3B.
  const wave3bLegacyGatewaySqliteAllowlist = new Set([
    'apps/desktop/electron/main/host-runtime/remote-binding-store.mjs',
    'apps/desktop/electron/main/host-runtime/remote-receipt-store.mjs',
  ]);
  const forbiddenSqliteRe = /\b(?:DatabaseSync|better-sqlite3)\b|node:sqlite/;
  for (const filePath of desktopMainProdFiles) {
    const rel = relative(filePath);
    if (wave3bLegacyGatewaySqliteAllowlist.has(rel)) continue;
    const content = readFileSync(filePath, 'utf8');
    if (forbiddenSqliteRe.test(content)) {
      fail(`${rel} must not directly open SQLite (ADR 165 Wave 3A — only Wave 3B legacy Gateway allowlist may remain temporarily).`);
    }
  }
  for (const forbiddenWave2bImport of [
    'host-runtime/index.mjs',
    'conversation-application-service.mjs',
    'automation-runtime-owner.mjs',
    'usage-stats.mjs',
    'inline-canvas-file.mjs',
    'obligation-log.mjs',
  ]) {
    for (const filePath of desktopMainProdFiles) {
      const content = readFileSync(filePath, 'utf8');
      if (content.includes(forbiddenWave2bImport)) {
        fail(`${relative(filePath)} must not reference retired Wave 2B module ${forbiddenWave2bImport}.`);
      }
    }
  }

  for (const helperPath of [
    'apps/desktop/electron/main/compaction-registry.mjs',
    'apps/desktop/electron/main/runtime-gateway/pending-permission-wait.mjs',
    'apps/desktop/electron/main/runtime-gateway/local-permission-gate.mjs',
    'apps/desktop/electron/main/runtime-gateway/objective-probe-gate.mjs',
    'apps/desktop/electron/main/runtime-gateway/visual-observation-projection.mjs',
    'apps/desktop/electron/main/runtime-gateway/visual-request-context.mjs',
  ]) {
    if (!existsSync(path.join(repoRoot, helperPath))) {
      fail(`Relocated Desktop host/transport helper is missing: ${helperPath}`);
    }
  }

  const main = readText('apps/desktop/electron/main/main.mjs');
  for (const required of [
    'createClassicCoreBridge',
    'createPeerCoreClient',
    'classicCoreBridge.send(',
    'classicCoreBridge.compact(',
  ]) {
    if (!main.includes(required)) {
      fail(`main.mjs must route classic execution through Rust Peer Core (${required}).`);
    }
  }
  for (const forbidden of [
    'llm-chat-service',
    'chat-runtime/',
    'agent-host/',
    'tsGoalRunner',
    'llm-config-store',
    'llm-providers.json',
    'withModelConfigLock',
    'refreshExpiredOAuthProviders',
  ]) {
    if (main.includes(forbidden)) {
      fail(`main.mjs must not retain retired TS engine dependency: ${forbidden}`);
    }
  }

  const peerCoreClient = readText('apps/desktop/electron/main/peer-core-client.mjs');
  for (const required of ['isPeerCoreDaemonEnabled', 'fallbackToStdio']) {
    if (!peerCoreClient.includes(required)) {
      fail(`peer-core-client.mjs must preserve daemon/stdio switch (${required}).`);
    }
  }
}

function assertPromptBaselineIsRecorded() {
  const snapshotStorePath = 'apps/desktop/electron/main/prompt/prompt-snapshot-store.mjs';
  if (!existsSync(path.join(repoRoot, snapshotStorePath))) {
    fail(`Prompt snapshot store is missing: ${snapshotStorePath}`);
    return;
  }
  const snapshotStore = readText(snapshotStorePath);
  for (const snippet of [
    'recordBaseline',
    'listBaselines',
    'getLatestBaseline',
    'listContextEpochs',
    'getLatestContextEpoch',
    'listContextEpochEvents',
    'getContextEpochChain',
    'latest-baselines.json',
    'context-epochs.jsonl',
    'latest-context-epochs.json',
    'context-epoch-events.jsonl',
    'epoch_created',
    'epoch_replaced',
    'snapshot_anchored',
  ]) {
    if (!snapshotStore.includes(snippet)) {
      fail(`${snapshotStorePath} must maintain lightweight Context Baseline records (${snippet}).`);
    }
  }

  const baselineRecorderPath = 'apps/desktop/electron/main/prompt/context-baseline-recorder.mjs';
  if (!existsSync(path.join(repoRoot, baselineRecorderPath))) {
    fail(`Context baseline recorder is missing: ${baselineRecorderPath}`);
  } else {
    const baselineRecorder = readText(baselineRecorderPath);
    for (const snippet of ['recordProviderBaseline', 'recordConfiguredInstructionsBaseline', 'buildSystemContext', 'recordBaseline']) {
      if (!baselineRecorder.includes(snippet)) {
        fail(`${baselineRecorderPath} must record provider/instruction context changes as System Context baselines (${snippet}).`);
      }
    }
  }

  const main = readText('apps/desktop/electron/main/main.mjs');
  const dataIpcRegistrar = readText('apps/desktop/electron/main/ipc/register-data-ipc.mjs');
  if (!main.includes('recordBaseline')) {
    fail('manual chat:compact must record a prompt baseline after successful compaction.');
  }
  if (
    !main.includes('createContextBaselineRecorder')
    || !baselineRecorderPath
    || !readText(baselineRecorderPath).includes('recordProviderBaseline')
  ) {
    fail('LLM provider default/model changes must record a Context Baseline through context-baseline-recorder.');
  }
  if (
    !main.includes('recordInstructionBaseline')
    || !readText(baselineRecorderPath).includes("'instruction_change'")
    || !readText(baselineRecorderPath).includes('systemInstructions')
  ) {
    fail('Configured instruction changes must record an instruction_change Context Baseline.');
  }
  if (!main.includes('getActiveContextEpochId')) {
    fail('Manual compaction prompt snapshots must be anchored to the active Context Epoch.');
  }
  if (
    !dataIpcRegistrar.includes('prompt-context-epochs:list')
    || !dataIpcRegistrar.includes('prompt-context-epochs:events')
    || !dataIpcRegistrar.includes('prompt-context-epochs:chain')
  ) {
    fail('Durable Context Epoch ledger must be queryable through typed IPC handlers.');
  }

  const preloadContract = readText('apps/desktop/renderer/src/preload/contracts/bootstrapPreloadApi.ts');
  for (const snippet of ['PromptContextEpochEventRecord', 'promptContextEpochEvents', 'promptContextEpochChain']) {
    if (!preloadContract.includes(snippet)) {
      fail(`Renderer preload contract must expose Context Epoch ledger query API (${snippet}).`);
    }
  }
}

function assertContextAccountingPolicyIsCentralized() {
  const protocol = readText('packages/protocol/src/context-accounting.ts');
  const pipeline = readText('packages/runtime-core/src/context-accounting-pipeline.ts');
  const classicHost = readText('crates/peer-cli/src/terminal/classic.rs');
  const nativeCognition = readText('crates/peer-runtime/src/cognition.rs');
  const rendererRouter = readText('apps/desktop/renderer/src/chat/hooks/useConversationStreamRouter.ts');
  const desktopMain = readText('apps/desktop/electron/main/main.mjs');
  const conversationStore = readText('packages/conversation-store/src/index.mjs');
  const nativeCapacity = readText('crates/peer-runtime/src/context_accounting.rs');
  const classicView = readText('crates/peer-tui/src/classic_view.rs');
  const preload = readText('apps/desktop/electron/preload/preload.cjs');
  const preloadContract = readText('apps/desktop/renderer/src/preload/contracts/bootstrapPreloadApi.ts');

  if (!protocol.includes('export interface ContextAccountingSnapshot')) {
    fail('Protocol must define ContextAccountingSnapshot as the cross-host context-capacity state.');
  }
  if (!protocol.includes('export function contextAccountingModelKey')) {
    fail('Protocol must own the canonical providerId::modelId context identity.');
  }
  for (const stage of ['buildRequest', 'countRequest', 'compact', 'send', 'getUsage']) {
    if (!pipeline.includes(stage)) {
      fail(`runtime-core context accounting pipeline is missing stage ${stage}.`);
    }
  }
  for (const legacy of ['requestProjection', 'nextRequestInputTokens', 'compactionPressureTokens']) {
    const rustName = legacy.replace(/[A-Z]/g, letter => '_' + letter.toLowerCase());
    if (classicHost.includes(legacy) || classicHost.includes(rustName)) {
      fail(`TUI controller must not retain legacy context state (${legacy}).`);
    }
  }
  if (!classicHost.includes('store.read_context_snapshot(') || /fn (?:estimate_context|estimate_pressure)/.test(classicHost)) {
    fail('TUI controller must consume ContextAccountingSnapshot instead of a host-local pressure estimator.');
  }
  for (const legacyPath of [
    'apps/desktop/renderer/src/chat/state/contextOccupancy.ts',
    'apps/desktop/renderer/src/chat/state/tokenEstimate.ts',
  ]) {
    if (existsSync(path.join(repoRoot, legacyPath))) {
      fail(`Renderer-local context estimator must remain deleted: ${legacyPath}.`);
    }
  }
  if (!rendererRouter.includes("event.type === 'context.accounting'")) {
    fail('Renderer stream router must consume Runtime context.accounting events.');
  }
  if (/chat:context:projection|onChatContextProjection/.test(preload)) {
    fail('Legacy chat:context:projection IPC must not return.');
  }
  for (const legacy of ['nextRequestInputTokens', 'compactionPressureTokens']) {
    if (preloadContract.includes(legacy)) {
      fail(`Compaction IPC must not publish a parallel context-capacity field (${legacy}).`);
    }
  }
  const doneHandler = rendererRouter.match(
    /const offDone = clientApi\.onChatStreamDone\(([\s\S]*?)const offUsage =/,
  )?.[1] ?? '';
  const normalCompletion = doneHandler.slice(
    doneHandler.indexOf("if (last?.role === 'assistant')"),
  );
  if (!normalCompletion || /persistMessages\(/.test(normalCompletion)) {
    fail('Renderer normal done handling must not replace messages after main persists context accounting.');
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
  if (!desktopMain.includes('classicCoreBridge.chatContextRestored')) {
    fail('Desktop main.mjs must route chat:context:restored directly through classicCoreBridge.chatContextRestored.');
  }
  for (const forbidden of [
    'latestObservedUsageFromMessages',
    'getLatestObservedUsage',
  ]) {
    const rustName = forbidden.replace(/[A-Z]/g, letter => '_' + letter.toLowerCase());
    if (desktopMain.includes(forbidden) || [nativeCognition, nativeCapacity, classicHost].some(source => source.includes(rustName))) {
      fail(`Context restore must never read billing/message usage: ${forbidden}.`);
    }
  }
  if (!conversationStore.includes('getLatestContextObservation')) {
    fail('Conversation store must expose the provider-request context observation sidecar.');
  }
  if (
    !conversationStore.includes("path.join(storeDir, '.context-snapshots')")
    || !conversationStore.includes('durableContextSnapshot(meta)')
  ) {
    fail('Shared context snapshots must survive legacy cross-process index rewrites via a sidecar.');
  }
  if (
    !nativeCognition.includes('store.read_context_snapshot(&history, &key)')
    || !/capacity\s*\.restore\(\s*saved\.as_ref\(\)/.test(nativeCognition)
    || !nativeCapacity.includes('let observed = &v["lastObserved"]')
    || !nativeCapacity.includes('observed["source"] == "provider_usage"')
  ) {
    fail('TUI restore must consume the shared context observation sidecar.');
  }
  if (
    !conversationStore.includes('recordRuntimeTurnUsage')
    || !readText('crates/peer-store/src/conversation_execution.rs').includes('.finish_runtime_usage(')
  ) {
    fail('Desktop/TUI must share the scoped runtime-turn persistence seam.');
  }
  if (!/None if view\.messages\.is_empty\(\)[\s\S]{0,180}Some\(0\)[\s\S]{0,60}None => None/.test(classicView)) {
    fail('A brand-new empty TUI conversation must display 0%, while restored unknown stays unknown.');
  }
}

function assertOverlayMotionAdmission() {
  // 设计语言：14-product-design-language.md §11.3「弹出层动效准入」。
  // 所有模态浮层必须经由统一基座 Overlay 挂载，从而默认获得 backdrop 淡入 +
  // 面板入场动效，避免每处手写 backdrop 而漏掉过渡（治理 "为什么每次都要提醒"）。
  const overlayComponent = 'apps/desktop/renderer/src/app/components/Overlay.tsx';
  const overlayStyles = 'apps/desktop/renderer/src/styles/overlay.css';
  if (!existsSync(path.join(repoRoot, overlayComponent))) {
    fail(`Overlay modal base is missing: ${overlayComponent}`);
    return;
  }
  if (!existsSync(path.join(repoRoot, overlayStyles))) {
    fail(`Overlay base styles are missing: ${overlayStyles}`);
  } else {
    const css = readText(overlayStyles);
    // 锚点校验真实动画基元（motion.css 语义基元），而非旧的散写 keyframe 名。
    // 历史教训：曾锚定 za-panel-in，实际动画早已迁到 motion-enter-rise，
    // 断言靠注释里的残留字符串蒙混通过 —— 锚点必须指向真实生效的基元。
    for (const token of ['.pa-overlay-backdrop', '.pa-overlay-panel', 'motion-enter-rise']) {
      if (!css.includes(token)) {
        fail(`${overlayStyles} must define ${token} so overlays inherit unified motion.`);
      }
    }
  }

  // overlay.css 必须经由 styles.css 注册，否则基座动效不会生效。
  const stylesEntry = readText('apps/desktop/renderer/src/styles.css');
  if (!stylesEntry.includes('styles/overlay.css')) {
    fail('apps/desktop/renderer/src/styles.css must @import "./styles/overlay.css" to register the overlay base.');
  }

  // 文档准入锚点校验。设计语言文档（14-product-design-language.md）已按 .gitignore
  // docs/architecture/* 规则设为 local-only，并迁移到 peer-knowledge 知识库统一维护，
  // 因此在全新 clone / CI 环境中代码仓内可能不存在该文件。此处用 existsSync 保护：
  // 存在时校验锚点内容；缺失时跳过（降级），避免整个治理脚本因 ENOENT 崩溃。
  const designDocPath = 'docs/architecture/14-product-design-language.md';
  if (existsSync(path.join(repoRoot, designDocPath))) {
    const designDoc = readText(designDocPath);
    if (!designDoc.includes('弹出层动效准入')) {
      fail(`${designDocPath} §11.3 must document the 弹出层动效准入 rule.`);
    }
  }

  // 防漏核心：renderer 中任何声明 aria-modal="true" 的模态，都必须经由 Overlay 基座。
  const overlayAbsolute = path.join(repoRoot, overlayComponent);
  const componentFiles = collectFiles('apps/desktop/renderer/src', ['.tsx']);
  for (const filePath of componentFiles) {
    if (filePath === overlayAbsolute) continue;
    const content = readFileSync(filePath, 'utf8');
    const declaresModal = content.includes('aria-modal="true"') || content.includes("aria-modal='true'");
    if (!declaresModal) continue;
    const usesOverlay = /from ['"]\.+\/(?:.*\/)?Overlay['"]/.test(content) || content.includes('<Overlay');
    if (!usesOverlay) {
      fail(`${relative(filePath)} declares a modal (aria-modal) but does not mount via the Overlay base. Route it through components/Overlay.tsx so it inherits §11.3 弹出层动效准入.`);
    }
  }
}

function assertMotionPrimitivesAreCentralized() {
  // 全局动效体系（design：全局动效体系治理）。动画的「单一真相」是 motion.css 的
  // 语义基元层（motion-* keyframes + utility class）。组件 CSS 一律引用基元，
  // 禁止各处散写 @keyframes —— 否则又回到 48 个重复 keyframe 散落 6 个文件的旧态。
  //
  // 允许定义 @keyframes 的文件（白名单）：
  //   - styles/motion.css：语义基元层，唯一的通用动画定义源。
  //   - styles/tokens.css：3 个受控例外（loading-skeleton / message-shimmer /
  //     content-shimmer），表达基元无法覆盖的机制（双背景层 / 一次性 opacity 淡出）。
  //   - styles/llm-settings.css：2 个受控例外（card-sheen / badge-sheen），
  //     品牌默认卡/徽章艺术高光，机制不可通用化。
  // 新增受控例外必须同时更新本白名单，确保「例外」是被治理登记的、而非随手散写。
  const motionCss = 'apps/desktop/renderer/src/styles/motion.css';
  if (!existsSync(path.join(repoRoot, motionCss))) {
    fail(`Motion primitive layer is missing: ${motionCss}`);
    return;
  }

  // motion.css 必须经由 styles.css 注册，否则基元不会生效。
  const stylesEntry = readText('apps/desktop/renderer/src/styles.css');
  if (!stylesEntry.includes('styles/motion.css')) {
    fail('apps/desktop/renderer/src/styles.css must @import "./styles/motion.css" to register the motion primitive layer.');
  }

  // motion.css 必须真正定义语义基元（防止空壳文件蒙混）。
  const motionContent = readText(motionCss);
  for (const primitive of ['@keyframes motion-enter-rise', '@keyframes motion-exit-sink']) {
    if (!motionContent.includes(primitive)) {
      fail(`${motionCss} must define ${primitive} as part of the semantic motion primitive layer.`);
    }
  }

  // 白名单：允许出现 @keyframes 的文件（相对 repoRoot）。
  const keyframeAllowlist = new Set([
    'apps/desktop/renderer/src/styles/motion.css',
    'apps/desktop/renderer/src/styles/tokens.css',
    'apps/desktop/renderer/src/styles/llm-settings.css',
    'apps/desktop/renderer/src/chat/styles/chat-surface.css',
  ]);

  const cssFiles = collectFiles('apps/desktop/renderer/src', ['.css']);
  for (const filePath of cssFiles) {
    const rel = relative(filePath);
    if (keyframeAllowlist.has(rel)) continue;
    const content = readFileSync(filePath, 'utf8');
    if (/@keyframes\s/.test(content)) {
      fail(
        `${rel} defines a local @keyframes. Animations must reuse motion.css semantic primitives (motion-*). ` +
          `If a genuinely new mechanism is needed, add the keyframe to styles/motion.css, or register a controlled ` +
          `exception in the keyframeAllowlist of assertMotionPrimitivesAreCentralized.`,
      );
    }
  }
}

function assertDesktopMainCompositionRootIsGoverned() {
  const mainPath = 'apps/desktop/electron/main/main.mjs';
  const rootPath = 'apps/desktop/electron/main/desktop-composition-root.mjs';
  const ipcCatalogPath = 'apps/desktop/electron/ipc/channels.mjs';
  const preloadSourcePath = 'apps/desktop/electron/preload/preload.source.cjs';

  for (const requiredPath of [rootPath, ipcCatalogPath, preloadSourcePath]) {
    if (!existsSync(path.join(repoRoot, requiredPath))) {
      fail(`Desktop governance module is missing: ${requiredPath}`);
    }
  }
  if (!existsSync(path.join(repoRoot, mainPath))) return;

  const main = readText(mainPath);
  for (const required of [
    'createDesktopCompositionRoot({',
    'bindDesktopAppLifecycle({',
    "name: 'local-runtime'",
    "name: 'desktop-ipc'",
    "name: 'first-main-window'",
    'unsubscribeRuntimeEvents',
    "nativeTheme.removeListener('updated'",
    'cancelMcpOAuth',
  ]) {
    if (!main.includes(required)) {
      fail(`${mainPath} must keep governed Desktop Composition Root ownership: ${required}`);
    }
  }

  const ownsReadyLifecycle = /app\.whenReady\s*\(/.test(main);
  const ownsExitLifecycle = /app\.(?:on|once)\s*\(\s*['"](?:activate|window-all-closed|before-quit|will-quit)['"]/.test(main);
  if (ownsReadyLifecycle || ownsExitLifecycle) {
    fail(`${mainPath} must delegate Electron lifecycle listeners to bindDesktopAppLifecycle.`);
  }
  if (/ipcMain\.(?:handle|on)\s*\(/.test(main)) {
    fail(`${mainPath} must not register IPC directly; use catalog-backed domain registrars.`);
  }
  if (main.includes('desktopIpcRegistrationHost')) {
    fail(`${mainPath} must not restore the legacy eager Desktop IPC host.`);
  }

  const localRuntimeIndex = main.indexOf("name: 'local-runtime'");
  const desktopIpcIndex = main.indexOf("name: 'desktop-ipc'");
  const firstWindowIndex = main.indexOf("name: 'first-main-window'");
  if (!(localRuntimeIndex < desktopIpcIndex && desktopIpcIndex < firstWindowIndex)) {
    fail(`${mainPath} startup order must remain local-runtime -> desktop-ipc -> first-main-window.`);
  }

  const tuiFiles = [...collectFiles('crates/peer-tui/src', ['.rs']), ...collectFiles('crates/peer-cli/src', ['.rs'])];
  for (const filePath of tuiFiles) {
    const content = readFileSync(filePath, 'utf8');
    if (/apps\/desktop|desktop\/electron\/main|@peer-agent\/desktop/.test(content)) {
      fail(`${relative(filePath)} must not import or reference Desktop production source.`);
    }
  }

  if (existsSync(path.join(repoRoot, 'packages/runtime-node'))) {
    fail('packages/runtime-node is retired per ADR 133 and must not be recreated.');
  }
  const hostRuntimeFiles = collectFiles('apps/desktop/electron/main/host-runtime', ['.ts', '.js', '.mjs']);
  for (const filePath of hostRuntimeFiles) {
    const content = readFileSync(filePath, 'utf8');
    if (/from\s+['"]electron['"]|require\(\s*['"]electron['"]\s*\)/.test(content)) {
      fail(`${relative(filePath)} must stay host-neutral and must not import Electron.`);
    }
  }
}

if (scope === 'desktop-main') {
  assertDesktopMainCompositionRootIsGoverned();
} else if (scope === 'all') {
  assertAgentRules();
  assertArchitectureDocsStayLocal();
  assertDesktopMainCompositionRootIsGoverned();
  assertOverlayMotionAdmission();
assertMotionPrimitivesAreCentralized();
assertRendererHasNoHighPrivilegeImports();
assertNoStreamReplaceChannel();
assertConversationStreamRouterIsAppSingleton();
assertSystemContextProtocolContracts();
assertProviderAdaptersOwnProviderStreaming();
assertToolSchemasMaterializeFromRuntimeProjection();
assertToolPromptsAreAssetBacked();
assertDesktopConvergedOnRustCore();
assertPromptBaselineIsRecorded();
assertContextAccountingPolicyIsCentralized();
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
