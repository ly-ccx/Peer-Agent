import { readdirSync, readFileSync } from 'node:fs';
import { Ajv2020 } from 'ajv/dist/2020.js';
import type { RuntimePoolReleaseInput, RuntimePoolReleaseResult, RuntimePoolStatus, RuntimeProbeResult } from '@peer-agent/protocol';
import schema from '../schema/runtime-manifest.schema.json' with { type: 'json' };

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
  readonly defaultAcpArgs: readonly RuntimeAcpMode[];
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
  readonly authModes: readonly RuntimeAuthModeSpec[];
  readonly permissionMapping: RuntimePermissionProjection;
  readonly capabilities: RuntimeDeclaredCapabilities;
  readonly settingsSchema: readonly RuntimeSettingFieldSpec[];
}

export const RUNTIME_INSTANCE_SCHEMA_VERSION = 1;
export const BUILTIN_RUNTIME_INSTANCE_ID = 'peer-builtin';
export const IDLE_RELEASE_MINUTES = 60;

export interface RuntimeInstanceSettings {
  readonly instanceId: string;
  readonly manifestId: string;
  readonly displayName: string;
  readonly enabled: boolean;
  readonly authMode: RuntimeAuthMode;
  readonly binaryPath?: string | null;
  readonly configDir?: string | null;
  readonly launchArgs?: readonly RuntimeAcpMode[];
  readonly idleReleaseMinutes?: number;
}

export interface RuntimeInstanceConfig extends RuntimeInstanceSettings {
  readonly builtin: boolean;
  readonly launchArgs: readonly RuntimeAcpMode[];
  readonly idleReleaseMinutes: number;
  readonly createdAt: string;
  readonly updatedAt: string;
}

export interface RuntimeInstanceStoreSnapshot {
  readonly schemaVersion: typeof RUNTIME_INSTANCE_SCHEMA_VERSION;
  readonly revision: number;
  readonly defaultInstanceId: string;
  readonly instances: readonly RuntimeInstanceConfig[];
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
  readonly admitted: boolean;
  readonly admissionCode: string | null;
}

export interface RuntimeInstancesProbeResult {
  readonly revision: number;
  readonly probes: readonly RuntimeInstanceProbeResult[];
}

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
}

const validateSchema = new Ajv2020().compile<RuntimeManifest>(schema);

/** Validate the wire object without coercion, defaults, or unknown-field stripping. */
export function validateManifest(raw: unknown): raw is RuntimeManifest {
  if (!validateSchema(raw)) return false;
  const authModes = new Set(raw.authModes.map(mode => mode.id));
  const settings = new Set(raw.settingsSchema.map(field => field.key));
  if (authModes.size !== raw.authModes.length || settings.size !== raw.settingsSchema.length) return false;
  if (raw.discovery.versionRegex) {
    try {
      new RegExp(raw.discovery.versionRegex);
    } catch {
      return false;
    }
  }
  return true;
}

/** Load the same JSON directory embedded in the Rust binary. */
export function loadManifestCatalog(): readonly RuntimeManifest[] {
  const directory = new URL('../manifests/', import.meta.url);
  const names = readdirSync(directory).filter(name => name.endsWith('.json')).sort();
  return names.map(name => {
    const raw: unknown = JSON.parse(readFileSync(new URL(name, directory), 'utf8'));
    if (!validateManifest(raw) || raw.id + '.json' !== name) {
      throw new Error(`Invalid runtime manifest: ${name}`);
    }
    return raw;
  });
}
