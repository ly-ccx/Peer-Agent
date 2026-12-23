import type { RoutingRuntimeModel } from './model-routing.ts';
import type { RuntimePoolReleaseInput, RuntimePoolReleaseResult, RuntimePoolStatus, RuntimeProbeResult } from './project.ts';

export type RuntimeCategory = 'builtin' | 'native_cli' | 'acp' | 'custom_acp';
export type RuntimeTransport = 'peer_native' | 'codex_app_server' | 'claude_stream_json' | 'acp_stdio';
export type RuntimeAuthMode = 'builtin_provider' | 'byos' | 'peer_gateway';
export type RuntimeConfigDirectoryVariable = 'CODEX_HOME' | 'CLAUDE_CONFIG_DIR' | 'OPENCODE_CONFIG_DIR';
export type RuntimeSettingKey = 'binaryPath' | 'configDir' | 'launchArgs' | 'idleReleaseMinutes';
export type RuntimeSettingType = 'path' | 'string' | 'stringArray' | 'number' | 'boolean' | 'select';
export type RuntimeSettingSection = 'overview' | 'permissions' | 'diagnostics';
export type RuntimeAcpMode = 'acp' | '--acp' | '--experimental-acp';

export interface RuntimeDiscoverySpec {
  readonly binaryNames: readonly string[];
  readonly staticDirsUnix: readonly string[];
  readonly staticDirsWin: readonly string[];
  readonly versionArgs: readonly [] | readonly ['--version'];
  readonly versionRegex?: string;
  readonly minVersion?: string;
  readonly installHint?: string;
  readonly loginHint?: string;
  readonly defaultAcpArgs: readonly string[];
  /** Arguments used only when the resolved executable name matches a key. */
  readonly binaryAcpArgs?: Readonly<Record<string, readonly string[]>>;
  readonly windowsNpmEntry?: string;
}

export interface RuntimeAuthModeSpec {
  readonly id: RuntimeAuthMode;
  readonly label: string;
  readonly configDirEnv?: RuntimeConfigDirectoryVariable;
  readonly defaultConfigDir?: string;
  readonly gatewayProtocol?: string;
}

export interface RuntimePermissionProjection {
  readonly readonly: string;
  readonly ask: string;
  readonly auto_workspace: string;
  readonly full_access: string;
  readonly legacy: {
    readonly approve_edits: 'ask';
    readonly workspace_write: 'auto_workspace';
  };
}

export interface RuntimeDeclaredCapabilities {
  readonly directChat: boolean;
  readonly workerEpisode: boolean;
  readonly persistentThread: boolean;
  readonly midTurnCancel: boolean;
  readonly approvalBridge: boolean;
  readonly modelCatalog: boolean;
  readonly usageAccounting: boolean;
  readonly mcpInjection: boolean;
  readonly managedCliControl?: boolean;
  readonly nativeBrowser: boolean;
}

export interface RuntimeSettingFieldSpec {
  readonly key: RuntimeSettingKey;
  readonly type: RuntimeSettingType;
  readonly section: RuntimeSettingSection;
  readonly envVar?: RuntimeConfigDirectoryVariable;
  readonly default?: string | readonly string[] | number | boolean;
  readonly hotReload: true;
  readonly sensitive: false;
}

export interface RuntimeManifest {
  readonly manifestVersion: 1;
  readonly id: string;
  readonly displayName: string;
  readonly shortDescription: string;
  readonly icon: string;
  readonly category: RuntimeCategory;
  readonly transport: RuntimeTransport;
  readonly discovery: RuntimeDiscoverySpec;
  readonly acpPolicy?: {
    readonly verifiedVersion: string;
    readonly environment: Readonly<Record<string, string>>;
  };
  readonly authActions?: {
    readonly loginCommand: readonly string[];
    readonly statusCommand: readonly string[];
    readonly configDirEnv: string | null;
    readonly officialDocsUrl: string;
    readonly interactiveHint: string | null;
  };
  readonly authModes: readonly RuntimeAuthModeSpec[];
  readonly permissionMapping: RuntimePermissionProjection;
  readonly capabilities: RuntimeDeclaredCapabilities;
  readonly settingsSchema: readonly RuntimeSettingFieldSpec[];
  readonly managedInstall?: ManagedInstallSummary;
}

export type ManagedInstallKind = 'binary' | 'npm' | 'uvx';

/** Desktop copy for a managed install. Core keeps download URLs. */
export interface ManagedInstallSummary {
  readonly supported: boolean;
  readonly kind: ManagedInstallKind;
  readonly version?: string;
  readonly label?: string;
  readonly website?: string;
  readonly loginHint?: string;
  readonly manualCommand?: string;
}

export interface RuntimeInstanceSettings {
  readonly instanceId: string;
  readonly manifestId: string;
  readonly displayName: string;
  readonly enabled: boolean;
  readonly authMode: RuntimeAuthMode;
  readonly binaryPath?: string | null;
  readonly configDir?: string | null;
  readonly launchArgs?: readonly string[];
  readonly idleReleaseMinutes?: number;
}

export interface RuntimeInstanceConfig extends RuntimeInstanceSettings {
  readonly builtin: boolean;
  readonly launchArgs: readonly string[];
  readonly idleReleaseMinutes: number;
  readonly createdAt: string;
  readonly updatedAt: string;
}

export interface RuntimeInstanceStoreSnapshot {
  readonly schemaVersion: 1;
  readonly revision: number;
  readonly defaultInstanceId: string;
  readonly instances: readonly RuntimeInstanceConfig[];
  readonly dismissedManifests?: readonly string[];
}

export interface RuntimeInstanceList extends RuntimeInstanceStoreSnapshot {
  readonly discoveredInstances: readonly RuntimeInstanceConfig[];
}

export interface RuntimeInstanceUpsertInput {
  readonly expectedRevision?: number;
  readonly instance: RuntimeInstanceSettings;
}

export interface RuntimeInstanceUpsertResult {
  readonly revision: number;
  readonly defaultInstanceId: string;
  readonly instance: RuntimeInstanceConfig;
}

export interface RuntimeInstanceMutationInput {
  readonly instanceId: string;
  readonly expectedRevision?: number;
}

export interface RuntimeInstanceMutationResult {
  readonly revision: number;
  readonly defaultInstanceId: string;
  readonly defaultChanged: boolean;
}

export type RuntimeInstancesProbeInput = { readonly instanceId: string } | { readonly all: true };

export interface RuntimeInstanceProbeResult extends Omit<RuntimeProbeResult, 'admissionCode'> {
  readonly manifestId: string;
  readonly transport: RuntimeTransport;
  readonly installationPath: string | null;
  readonly displayPath?: string | null;
  readonly effectiveConfigDir?: string | null;
  readonly configDirSource?: 'instance' | 'environment' | 'default' | null;
  readonly resolvedPath?: string | null;
  readonly installState?: 'uninstalled' | 'installed' | 'broken';
  readonly protocolState?: 'unprobed' | 'passed' | 'failed';
  readonly authState?: 'authenticated' | 'auth_required' | 'unknown' | 'anonymous_allowed' | 'not_applicable';
  readonly catalogSource?: 'live_verified' | 'cli_reported_unverified' | 'empty';
  readonly state?: 'uninstalled' | 'unconfigured' | 'auth_required' | 'error' | 'ready' | 'connected';
  readonly configured?: boolean;
  readonly statusDiagnostic?: string;
  readonly failureStage?: string;
  readonly stageElapsedMs?: Readonly<Record<string, number>>;
  readonly stageExitCodes?: Readonly<Record<string, number>>;
  readonly companionVersion?: string;
  readonly rawModelCount?: number;
  readonly visibleModelCount?: number;
  readonly elapsedMs?: number;
  readonly admitted: boolean;
  readonly admissionCode: string | null;
  readonly routingModels?: readonly (Omit<RoutingRuntimeModel, 'reasoningEffortLevels' | 'defaultReasoningEffort'> & {
    readonly reasoningEffortLevels: readonly string[];
    readonly defaultReasoningEffort?: string;
  })[];
}

export interface RuntimeInstancesProbeResult {
  readonly revision: number;
  readonly probes: readonly RuntimeInstanceProbeResult[];
}

/** Electron preserves structured mutation conflicts across its error serialization boundary. */
export type RuntimeInstanceWriteReceipt<T> =
  | { readonly ok: true; readonly value: T }
  | { readonly ok: false; readonly code: string; readonly currentRevision?: number; readonly admissionCode?: string };

export interface RuntimeManifestRpc {
  'runtime.pool.status': {
    params: Record<string, never>;
    result: RuntimePoolStatus;
  };
  'runtime.pool.release': {
    params: RuntimePoolReleaseInput;
    result: RuntimePoolReleaseResult;
  };
  'runtime.manifests.list': {
    params: Record<string, never>;
    result: { schemaVersion: 1; manifests: readonly RuntimeManifest[] };
  };
  'runtime.instances.list': {
    params: Record<string, never>;
    result: RuntimeInstanceList;
  };
  'runtime.instances.upsert': {
    params: RuntimeInstanceUpsertInput;
    result: RuntimeInstanceUpsertResult;
  };
  'runtime.instances.delete': {
    params: RuntimeInstanceMutationInput;
    result: RuntimeInstanceMutationResult;
  };
  'runtime.instances.setDefault': {
    params: RuntimeInstanceMutationInput;
    result: RuntimeInstanceMutationResult;
  };
  'runtime.instances.probe': {
    params: RuntimeInstancesProbeInput;
    result: RuntimeInstancesProbeResult;
  };
  'runtime.openLoginTerminal': {
    params: { readonly instanceId: string; readonly expectedRevision: number };
    result: { readonly revision: number; readonly opened: boolean; readonly requiresReprobe: true };
  };
  'runtime.install': {
    params: RuntimeInstallInput;
    result: RuntimeInstallResult;
  };
}

export interface RuntimeInstallInput {
  readonly manifestId: string;
  readonly operationId?: string;
  readonly forceReinstall?: boolean;
}

export type RuntimeInstallPhase =
  | 'preparing'
  | 'downloading'
  | 'verifying'
  | 'installing'
  | 'saving'
  | 'probing'
  | 'extracting'
  | 'installing_package'
  | 'done'
  | 'failed';

export interface RuntimeInstallProgress {
  readonly operationId: string;
  readonly manifestId: string;
  readonly phase: RuntimeInstallPhase;
  readonly downloadedBytes?: number;
  readonly totalBytes?: number;
  readonly percent?: number;
  readonly detail?: string;
}

export type RuntimeInstallResult =
  | {
    readonly ok: true;
    readonly manifestId: string;
    readonly installKind: ManagedInstallKind;
    readonly installedVersion: string;
    readonly binaryPath: string;
    readonly displayPath?: string;
    readonly resolvedPath?: string | null;
    readonly launchArgs: readonly string[];
    readonly env?: Readonly<Record<string, string>>;
    readonly managedDir: string;
    readonly alreadyInstalled: boolean;
  }
  | {
    readonly ok: false;
    readonly code: string;
    readonly message: string;
    readonly missingTool?: 'npm' | 'uv';
    readonly detail?: string;
  };
