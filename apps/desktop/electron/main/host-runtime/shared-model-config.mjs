import { existsSync, readFileSync } from 'node:fs';
import { readModelConfigFile, replaceModelConfigFile, withModelConfigLock, modelConfigBinding, retiredModelConfigCode } from './model-config-file.mjs';
import os from 'node:os';
import path from 'node:path';
import { isModelReasoningEffort, sortReasoningEfforts } from '@peer-agent/protocol';
export function getSharedModelConfigPath(userDataPath = path.join(os.homedir(), '.peer-agent')) {
    return path.join(userDataPath, 'llm-providers.json');
}
function isRecord(value) {
    return Boolean(value) && typeof value === 'object' && !Array.isArray(value);
}
function groupKeyOf(provider) {
    return provider.groupId?.trim() || provider.id?.trim() || '';
}
/**
 * Desktop stores llm-providers.json either as:
 * - legacy flat array / { providers: [...] }
 * - v2 { version: 2, channels: [...], models: [...] }
 *
 * Shared readers always expand to the flat provider/model row shape so TUI and
 * Desktop can share the same selection helpers.
 */
function parseProviders(content, includeRetired = false) {
    const parsed = JSON.parse(content);
    if (Array.isArray(parsed))
        return parsed.filter(row => includeRetired || !retiredModelConfigCode(row));
    if (!isRecord(parsed))
        return [];
    if (Array.isArray(parsed.providers)) {
        return parsed.providers.filter(row => includeRetired || !retiredModelConfigCode(row));
    }
    if (Array.isArray(parsed.channels) && Array.isArray(parsed.models)) {
        const channels = new Map();
        for (const channel of parsed.channels) {
            const key = groupKeyOf(channel);
            if (!key)
                continue;
            channels.set(key, {
                ...channel,
                id: key,
                groupId: key,
            });
        }
        const providers = [];
        for (const model of parsed.models) {
            const key = groupKeyOf(model);
            const channel = channels.get(key);
            if (!channel || (!includeRetired && (retiredModelConfigCode(channel) || retiredModelConfigCode(model))))
                continue;
            providers.push({
                ...channel,
                ...model,
                id: model.id ?? key,
                groupId: key,
            });
        }
        return providers;
    }
    return [];
}
const MODEL_ONLY_FIELDS = new Set([
    'model',
    'modelLabel',
    'metadataSource',
    'pricingSource',
    'metadataSyncedAt',
    'contextWindow',
    'maxOutputTokens',
    'modelOptions',
    'modelOptionValues',
    'inputPrice',
    'outputPrice',
    'cacheWritePrice',
    'cacheReadPrice',
    'longContextInputThreshold',
    'longContextInputPrice',
    'longContextCacheReadPrice',
    'supportsVision',
    'supportsReasoning',
    'supportsPromptCaching',
    'reasoningEffortLevels',
    'reasoningEffortMap',
    'reasoningParamStyle',
    'enabled',
    'isDefault',
]);
function channelFromProvider(provider) {
    const channel = {
        ...provider,
        id: groupKeyOf(provider),
        groupId: groupKeyOf(provider),
    };
    for (const field of MODEL_ONLY_FIELDS) {
        delete channel[field];
    }
    return channel;
}
function modelFromProvider(provider) {
    const groupId = groupKeyOf(provider);
    const model = {
        id: provider.id ?? groupId,
        groupId,
        model: provider.model,
        enabled: provider.enabled !== false,
        isDefault: provider.isDefault === true,
    };
    for (const field of MODEL_ONLY_FIELDS) {
        if (field === 'enabled' || field === 'isDefault' || field === 'model')
            continue;
        const value = provider[field];
        if (value !== undefined)
            model[field] = value;
    }
    return model;
}
function serializeProvidersDocument(providers, previousContent) {
    if (previousContent) {
        try {
            const previous = JSON.parse(previousContent);
            if (isRecord(previous) && Array.isArray(previous.providers)) {
                return `${JSON.stringify({ ...previous, providers }, null, 2)}\n`;
            }
            if (isRecord(previous)
                && Array.isArray(previous.channels)
                && Array.isArray(previous.models)) {
                const channels = new Map();
                for (const channel of previous.channels) {
                    const key = groupKeyOf(channel);
                    if (key)
                        channels.set(key, channel);
                }
                const modelsById = new Map();
                for (const model of previous.models) {
                    const id = model.id?.trim() || groupKeyOf(model);
                    if (id)
                        modelsById.set(id, model);
                }
                for (const provider of providers) {
                    const key = groupKeyOf(provider);
                    const id = provider.id?.trim() || key;
                    if (!key || !id || retiredModelConfigCode(provider)
                        || retiredModelConfigCode(channels.get(key))
                        || retiredModelConfigCode(modelsById.get(id)))
                        continue;
                    channels.set(key, {
                        ...(channels.get(key) ?? {}),
                        ...channelFromProvider(provider),
                    });
                    modelsById.set(id, {
                        ...(modelsById.get(id) ?? {}),
                        ...modelFromProvider(provider),
                    });
                }
                return `${JSON.stringify({
                    ...previous,
                    version: 2,
                    channels: [...channels.values()],
                    models: [...modelsById.values()],
                }, null, 2)}\n`;
            }
        }
        catch {
            // Fall through to legacy array serialization.
        }
    }
    return `${JSON.stringify(providers, null, 2)}\n`;
}
function normalizedAuthMethod(provider) {
    if (provider.authMethod === 'oauth_chatgpt'
        || provider.authMethod === 'oauth_grok') {
        return provider.authMethod;
    }
    return 'api_key';
}
function credentialIdOf(provider) {
    return provider.groupId?.trim() || provider.id?.trim() || '';
}
function hasStoredCredential(provider) {
    const authMethod = normalizedAuthMethod(provider);
    if (!credentialIdOf(provider))
        return false;
    if (authMethod === 'oauth_chatgpt' || authMethod === 'oauth_grok') {
        return provider.oauthConfigured === true;
    }
    return provider.apiKeyConfigured === true;
}
export function selectDesktopDefaultProvider(providers) {
    const enabled = providers.filter((provider) => !retiredModelConfigCode(provider) && provider.enabled !== false && provider.model?.trim());
    return enabled.find((provider) => provider.isDefault && hasStoredCredential(provider))
        ?? enabled.find((provider) => hasStoredCredential(provider))
        ?? enabled.find((provider) => provider.isDefault)
        ?? enabled[0]
        ?? null;
}
function selectedProvider(options) {
    const configFile = getSharedModelConfigPath(options.userDataPath);
    if (!existsSync(configFile))
        return null;
    const read = options.readFile ?? ((file) => readFileSync(file, 'utf8'));
    const providers = parseProviders(read(configFile));
    const selected = options.credentialId
        ? providers.find((provider) => provider.enabled !== false
            && provider.model?.trim()
            && credentialIdOf(provider) === options.credentialId)
            ?? null
        : selectDesktopDefaultProvider(providers);
    return selected?.model ? { configFile, read, selected } : null;
}
function reasoningLevelsFromMap(map) {
    if (!map)
        return undefined;
    const keys = sortReasoningEfforts(Object.keys(map).filter((key) => isModelReasoningEffort(key)));
    return keys.length > 0 ? keys : undefined;
}
function normalizeContextWindow(value) {
    return typeof value === 'number' && Number.isFinite(value) && value > 0
        ? Math.floor(value)
        : undefined;
}
const BASE_REASONING_EFFORT_LEVELS = [
    'off',
    'low',
    'default',
    'high',
];
/**
 * Normalize Desktop-projected reasoningEffortLevels the same way the Desktop UI does:
 * keep declared legal levels, stable order, fall back to BASE when empty/invalid.
 */
export function normalizeReasoningEffortLevels(raw) {
    if (!raw || raw.length === 0)
        return BASE_REASONING_EFFORT_LEVELS;
    const valid = raw.filter((item) => typeof item === 'string' && isModelReasoningEffort(item));
    const result = sortReasoningEfforts(valid);
    return result.length > 0 ? result : BASE_REASONING_EFFORT_LEVELS;
}
export function resolveDefaultReasoningEffort(levels, preferred) {
    if (preferred && isModelReasoningEffort(preferred) && levels.includes(preferred)) {
        return preferred;
    }
    // Align with Desktop resolvePreferredEffort: prefer high over the first listed
    // level so Grok (low/medium/high, channel default high) does not fall back to low.
    for (const candidate of ['high', 'default', 'medium', 'low']) {
        if (levels.includes(candidate))
            return candidate;
    }
    return levels[0] ?? 'default';
}
function metadataFromSelected(configFile, selected) {
    const contextWindow = normalizeContextWindow(selected.contextWindow);
    const modelLabel = selected.modelLabel?.trim() || undefined;
    const supportedReasoningEfforts = normalizeReasoningEffortLevels(selected.reasoningEffortLevels?.length
        ? selected.reasoningEffortLevels
        : reasoningLevelsFromMap(selected.reasoningEffortMap));
    const defaultReasoningEffort = resolveDefaultReasoningEffort(supportedReasoningEfforts, selected.reasoningDefaultEffort);
    const channelId = selected.channelId?.trim() || undefined;
    const entryId = selected.id?.trim() || undefined;
    return {
        source: 'desktop-default',
        providerId: selected.provider?.trim() || 'openai',
        ...(selected.wireOverride ? { wireOverride: selected.wireOverride } : {}),
        supportsTools: selected.supportsTools !== false,
        supportsVision: selected.supportsVision === true,
        supportsStructured: selected.supportsStructured !== false,
        ...(channelId ? { channelId } : {}),
        credentialId: credentialIdOf(selected),
        ...(entryId ? { entryId } : {}),
        displayName: selected.name?.trim() || selected.model?.trim() || 'Desktop default',
        model: selected.model?.trim() || '',
        ...(modelLabel ? { modelLabel } : {}),
        baseUrl: selected.baseUrl?.trim() || 'https://api.openai.com/v1',
        authMethod: normalizedAuthMethod(selected),
        credentialStored: hasStoredCredential(selected),
        supportsReasoning: selected.supportsReasoning === true,
        configFile,
        ...(contextWindow === undefined ? {} : { contextWindow }),
        ...(selected.modelOptions ? { modelOptions: selected.modelOptions } : {}),
        ...(selected.modelOptionValues ? { modelOptionValues: selected.modelOptionValues } : {}),
        supportedReasoningEfforts,
        defaultReasoningEffort,
    };
}
function writeProvidersAtomically(configFile, providers) {
    withModelConfigLock(configFile, () => {
        const before = readModelConfigFile(configFile);
        replaceModelConfigFile(configFile, before.revision, JSON.parse(serializeProvidersDocument(providers, before.content)));
    });
}
export function loadSharedModelMetadata(options = {}) {
    const found = selectedProvider(options);
    return found ? metadataFromSelected(found.configFile, found.selected) : null;
}
/** Lists every enabled desktop provider that has a model and stored credential. */
export function loadSharedModelMetadataList(options = {}) {
    const configFile = getSharedModelConfigPath(options.userDataPath);
    if (!existsSync(configFile))
        return [];
    const read = options.readFile ?? ((file) => readFileSync(file, 'utf8'));
    return parseProviders(read(configFile))
        .filter((provider) => provider.enabled !== false && provider.model?.trim() && hasStoredCredential(provider))
        .map((provider) => metadataFromSelected(configFile, provider));
}
export function loadSharedModelSelection(options = {}) {
    const found = selectedProvider(options);
    if (!found || !options.credentialStore)
        return null;
    const { configFile, read, selected } = found;
    const authMethod = normalizedAuthMethod(selected);
    const credentialId = credentialIdOf(selected);
    if (!credentialId)
        return null;
    // All Desktop auth methods are selectable in CLI. Runtime adapters decide how
    // to refresh/use credentials; unsupported execution remains a provider concern.
    const apiKey = authMethod === 'api_key'
        ? options.credentialStore.getApiKey(credentialId)
        : undefined;
    const oauthTokens = (authMethod === 'oauth_chatgpt' || authMethod === 'oauth_grok')
        ? options.credentialStore.getOAuthTokens(credentialId)
        : undefined;
    if (authMethod === 'api_key' && !apiKey)
        return null;
    if ((authMethod === 'oauth_chatgpt' || authMethod === 'oauth_grok')
        && !oauthTokens?.access) {
        return null;
    }
    const accountId = selected.oauthAccountId ?? oauthTokens?.accountId ?? null;
    return {
        ...metadataFromSelected(configFile, selected),
        ...(apiKey ? { apiKey } : {}),
        ...(accountId ? { accountId } : { accountId: null }),
        ...(oauthTokens ? { oauthTokens } : {}),
        async refreshOAuthTokens(tokens, refresh, force) {
            const store = options.credentialStore;
            if (!store?.refreshOAuthTokens)
                throw new Error('credential_oauth_coordinator_required');
            const validate = () => {
                const matches = parseProviders(read(configFile)).filter((provider) => provider.id === selected.id);
                if (matches.length !== 1 || matches[0].enabled === false
                    || modelConfigBinding(matches[0]) !== modelConfigBinding(selected))
                    throw new Error('credential_oauth_configuration_changed');
            };
            return store.refreshOAuthTokens(credentialId, tokens, authMethod, refresh, validate, force, action => withModelConfigLock(configFile, action));
        },
        persistOAuthTokens(tokens) {
            if (authMethod !== 'oauth_chatgpt'
                && authMethod !== 'oauth_grok')
                return;
            return withModelConfigLock(configFile, () => {
                const current = parseProviders(read(configFile), true);
                const matches = current.filter(provider => provider.id === selected.id);
                if (matches.length !== 1 || modelConfigBinding(matches[0]) !== modelConfigBinding(selected)) {
                    throw new Error('credential_oauth_configuration_changed');
                }
                const previousTokens = options.credentialStore?.getOAuthTokens(credentialId) ?? null;
                options.credentialStore?.setOAuthTokens(credentialId, tokens);
                try {
                    const updated = current.map((provider) => !retiredModelConfigCode(provider) && credentialIdOf(provider) === credentialId
                        ? {
                            ...provider,
                            oauthConfigured: Boolean(tokens.access),
                            oauthExpires: typeof tokens.expires === 'number' ? tokens.expires : undefined,
                            oauthAccountId: tokens.accountId || undefined,
                        }
                        : provider);
                    (options.writeProviders ?? writeProvidersAtomically)(configFile, updated);
                }
                catch (error) {
                    if (error instanceof Error && error.message === 'model_config_commit_unknown')
                        throw error;
                    try {
                        options.credentialStore?.setOAuthTokens(credentialId, previousTokens);
                    }
                    catch (rollbackError) {
                        throw new AggregateError([error, rollbackError], 'shared_model_credential_rollback_failed');
                    }
                    throw error;
                }
            });
        },
    };
}
