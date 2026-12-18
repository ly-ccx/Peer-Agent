import { createNodeRuntimeHostAdapter } from '../host-runtime/host-adapter.mjs';
import { createRuntimeSdk } from './local-runtime-sdk.mjs';
import { createCapabilityProviderRegistry } from './capability-provider-registry.mjs';
import { createLocalAutomationProposalProvider } from './local-automation-proposal-provider.mjs';
import { createDesktopLocalImageProvider } from './local-image-provider.mjs';
import { createLocalWebProvider } from './local-web-provider.mjs';
import { createConfiguredHookRunner } from './hook-config.mjs';
import { appendHookEvidence } from './hook-evidence.mjs';
import { createFailedClientToolResult, createPermissionGrant } from './tool-result-factory.mjs';
import { createDesktopInteractiveProvider } from '../interactive-results/runtime-port.mjs';

/**
 * Desktop Host Capability Gateway (ADR 133):
 * Hosts ONLY Electron-native reverse capabilities invoked by Rust Peer Core
 * (`local.web.control.*`, `local.desktop_preview.*`, `local.image.*`, `local.automation.propose`,
 * and desktop interactive results). File, shell, search, goal, delegation, memory, MCP and skill
 * execution are owned by Rust `crates/peer-runtime`.
 */
export function createLocalToolHost({
  workspaceRoot,
  userDataPath,
  sessionStore,
  imageProvider = createDesktopLocalImageProvider({ workspaceRoot }),
  webProvider = createLocalWebProvider({ userDataPath }),
  automationProposalService = null,
  automationProposalProvider = createLocalAutomationProposalProvider({
    proposalService: automationProposalService,
  }),
  providers,
  extraProviders = [],
  hookRunner = null,
  onRuntimeEvent = null,
  executionGate = null,
}) {
  const activeHookRunner = hookRunner ?? createConfiguredHookRunner({ userDataPath, workspaceRoot });
  const providerRegistry = createCapabilityProviderRegistry({
    providers: providers ?? [
      imageProvider,
      createDesktopInteractiveProvider(),
      automationProposalProvider,
      webProvider,
      ...extraProviders,
    ],
  });

  const hostAdapter = createNodeRuntimeHostAdapter({
    ...(executionGate ? { executionGate } : {}),
    workspaceRoot,
    providerExecutor: providerRegistry,
    sessionProvider: sessionStore,
    hookRunner: activeHookRunner,
    resultFactory: {
      createPermissionGrant,
      createFailedResult: createFailedClientToolResult,
    },
    appendHookEvidence,
  });
  const runtime = createRuntimeSdk({
    workspaceRoot,
    host: hostAdapter,
  });
  const unsubscribeRuntimeEvents = typeof onRuntimeEvent === 'function'
    ? runtime.subscribe(onRuntimeEvent)
    : () => {};

  async function execute(request, executionContext = {}) {
    return runtime.execute(request, { ...executionContext, workspaceRoot });
  }

  return {
    execute,
    runtime,
    unsubscribeRuntimeEvents,
    providerRegistry,
    listShellTasks: () => [],
    stopShellTask: () => ({ ok: false, code: 'OWNED_BY_RUST_CORE' }),
    stopActiveShellTask: () => ({ ok: false, code: 'OWNED_BY_RUST_CORE' }),
  };
}
