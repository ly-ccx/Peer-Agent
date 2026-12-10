import { existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { createNodeHookRunner, } from './node-hook-runner.mjs';
function readJsonIfExists(path) {
    if (!path || !existsSync(path))
        return null;
    try {
        return JSON.parse(readFileSync(path, 'utf8'));
    }
    catch {
        return null;
    }
}
function normalizeHookList(value) {
    if (!Array.isArray(value))
        return [];
    return value
        .filter((hook) => Boolean(hook
        && typeof hook === 'object'
        && typeof hook.command === 'string'))
        .map((hook) => ({
        ...hook,
        id: typeof hook.id === 'string' ? hook.id : hook.command,
        match: hook.match && typeof hook.match === 'object' ? hook.match : { capabilityId: '*' },
        timeoutMs: Number.isFinite(hook.timeoutMs) ? hook.timeoutMs : undefined,
        onError: hook.onError === 'fail-open' || hook.onFailure === 'open' ? 'fail-open' : 'fail-closed',
    }));
}
export function mergeNodeHookConfigs(configs) {
    const merged = {
        PreToolUse: [],
        PostToolUse: [],
    };
    for (const config of configs) {
        if (!config || typeof config !== 'object')
            continue;
        const hooks = config.hooks;
        if (!hooks || typeof hooks !== 'object')
            continue;
        const record = hooks;
        merged.PreToolUse.push(...normalizeHookList(record.PreToolUse));
        merged.PostToolUse.push(...normalizeHookList(record.PostToolUse));
    }
    return { hooks: merged };
}
export function getNodeHookConfigPaths(options = {}) {
    return {
        globalPath: options.userDataPath ? join(options.userDataPath, 'hooks', 'hooks.json') : null,
        workspacePath: options.workspaceRoot ? join(options.workspaceRoot, '.peer', 'hooks.json') : null,
    };
}
export function loadNodeHookConfig(options = {}) {
    const { globalPath, workspacePath } = getNodeHookConfigPaths(options);
    return mergeNodeHookConfigs([readJsonIfExists(globalPath ?? undefined), readJsonIfExists(workspacePath ?? undefined)]);
}
export function createConfiguredNodeHookRunner(options = {}) {
    const config = loadNodeHookConfig(options);
    return createNodeHookRunner({
        hooks: config.hooks,
        cwd: options.workspaceRoot ?? process.cwd(),
        env: options.env,
    });
}
