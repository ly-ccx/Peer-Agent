import { createDelegationProvider, createMemoryProvider, createWorkingContextProvider } from '@peer-agent/runtime-node/project-agent';
import { createNodeRuntimeHostAdapter } from '@peer-agent/runtime-node/providers';
import { createRuntimeSdk } from '@peer-agent/runtime-sdk';
import { createCapabilityProviderRegistry } from './capability-provider-registry.mjs';
import { createLocalAutomationProposalProvider } from './local-automation-proposal-provider.mjs';
import { createDesktopLocalImageProvider } from './local-image-provider.mjs';
import { createLocalWebProvider } from './local-web-provider.mjs';
import { createConfiguredHookRunner } from './hook-config.mjs';
import { appendHookEvidence } from './hook-evidence.mjs';
import { createFailedClientToolResult, createPermissionGrant } from './tool-result-factory.mjs';
import { createDesktopInteractiveProvider } from '../interactive-results/runtime-port.mjs';
import { delegationStoreDir, liveDelegationSupervisor, liveObjectiveService } from '../project-agent/delegation-port.mjs';

/**
 * Desktop Host Capability Gateway (ADR 133):
 * Hosts Electron-native reverse capabilities invoked by Rust Peer Core
 * (`local.web.control.*`, `local.desktop_preview.*`, `local.image.*`, `local.automation.propose`,
 * and desktop interactive results) plus lightweight descriptor bridges for delegation/memory
 * rehearsal seams. File, shell, search, goal, MCP and skill execution are owned by Rust `peer-runtime`.
 */
export function createLocalToolHost({
  workspaceRoot,
  userDataPath,
  sessionStore,
  imageProvider = createDesktopLocalImageProvider({ workspaceRoot }),
  delegationProvider = null,
  memoryProvider = null,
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
  const activeMemoryProvider = memoryProvider ?? createMemoryProvider({ enabled: () => false });
  const activeDelegationProvider = delegationProvider ?? createDelegationProvider({
    supervisor: liveDelegationSupervisor(),
    objectives: liveObjectiveService(),
    storeDir: delegationStoreDir,
  });
  const activeHookRunner = hookRunner ?? createConfiguredHookRunner({ userDataPath, workspaceRoot });
  const providerRegistry = createCapabilityProviderRegistry({
    providers: providers ?? [
      imageProvider,
      activeDelegationProvider,
      createDesktopInteractiveProvider(),
      activeMemoryProvider,
      createWorkingContextProvider({ supervisor: liveDelegationSupervisor() }),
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
