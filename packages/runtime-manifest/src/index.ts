import { readdirSync, readFileSync } from 'node:fs';
import { Ajv2020 } from 'ajv/dist/2020.js';
import schema from '../schema/runtime-manifest.schema.json' with { type: 'json' };
import { mergeRegistryCatalog } from './acpRegistry.ts';

export type {
  RuntimeCategory,
  RuntimeTransport,
  RuntimeAuthMode,
  RuntimeConfigDirectoryVariable,
  RuntimeSettingKey,
  RuntimeSettingType,
  RuntimeSettingSection,
  RuntimeAcpMode,
  RuntimeDiscoverySpec,
  RuntimeAuthModeSpec,
  RuntimePermissionProjection,
  RuntimeDeclaredCapabilities,
  RuntimeSettingFieldSpec,
  RuntimeManifest,
  RuntimeInstanceSettings,
  RuntimeInstanceConfig,
  RuntimeInstanceStoreSnapshot,
  RuntimeInstanceList,
  RuntimeInstanceUpsertInput,
  RuntimeInstanceUpsertResult,
  RuntimeInstanceMutationInput,
  RuntimeInstanceMutationResult,
  RuntimeInstancesProbeInput,
  RuntimeInstanceProbeResult,
  RuntimeInstancesProbeResult,
  RuntimeInstanceWriteReceipt,
  RuntimeManifestRpc,
} from '@peer-agent/protocol';

export const RUNTIME_INSTANCE_SCHEMA_VERSION = 1;
export const BUILTIN_RUNTIME_INSTANCE_ID = 'peer-builtin';
export const IDLE_RELEASE_MINUTES = 60;
import type { RuntimeManifest } from '@peer-agent/protocol';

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

function loadHandwrittenManifests(): RuntimeManifest[] {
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

/** Handwritten manifests plus the vendored official ACP Registry, in display order. */
export function loadManifestCatalog(): readonly RuntimeManifest[] {
  const merged = mergeRegistryCatalog(loadHandwrittenManifests());
  for (const manifest of merged) {
    const { id } = manifest;
    if (!validateManifest(manifest)) throw new Error(`Invalid runtime manifest: ${id}`);
  }
  return merged;
}
