import { spawn } from 'node:child_process';
import { mostRestrictiveHookDecision } from '@peer-agent/runtime-core';
const DEFAULT_TIMEOUT_MS = 3_000;
function globToRegExp(pattern) {
    const escaped = String(pattern)
        .replace(/[.+^${}()|[\]\\]/g, '\\$&')
        .replace(/\*/g, '.*')
        .replace(/\?/g, '.');
    return new RegExp(`^${escaped}$`);
}
function matchesPattern(value, pattern) {
    if (!pattern || pattern === '*')
        return true;
    return globToRegExp(pattern).test(String(value ?? ''));
}
function argumentsString(args) {
    if (args && typeof args === 'object') {
        const record = args;
        for (const key of ['command', 'query', 'path']) {
            if (typeof record[key] === 'string')
                return record[key];
        }
    }
    return JSON.stringify(args ?? {});
}
export function matchesNodeHook(hook, payload) {
    const match = hook.match ?? {};
    if (!matchesPattern(payload.call.capabilityId, match.capabilityId ?? '*'))
        return false;
    return !match.argumentsPattern || matchesPattern(argumentsString(payload.call.arguments), match.argumentsPattern);
}
function failureDecision(event, hook) {
    if (hook.onFailure === 'open' || hook.onError === 'fail-open')
        return 'allow';
    return event === 'PreToolUse' ? 'deny' : 'allow';
}
function parseDecision(stdout) {
    const text = stdout.trim();
    if (!text)
        return null;
    try {
        const parsed = JSON.parse(text);
        if (parsed.decision !== 'allow' && parsed.decision !== 'ask' && parsed.decision !== 'deny')
            return null;
        return {
            decision: parsed.decision,
            reason: typeof parsed.reason === 'string' ? parsed.reason : undefined,
        };
    }
    catch {
        return null;
    }
}
function spawnCommand(command, options) {
    return new Promise((resolve) => {
        const startedAt = Date.now();
        const child = spawn(command, {
            cwd: options.cwd,
            env: options.env,
            shell: true,
            stdio: ['pipe', 'pipe', 'pipe'],
        });
        let stdout = '';
        let stderr = '';
        let settled = false;
        let timer;
        const finish = (outcome) => {
            if (settled)
                return;
            settled = true;
            clearTimeout(timer);
            resolve({ ...outcome, stdout, stderr, durationMs: Date.now() - startedAt });
        };
        timer = setTimeout(() => {
            child.kill('SIGTERM');
            finish({ timedOut: true, exitCode: null });
        }, options.timeoutMs);
        child.stdout.on('data', (chunk) => { stdout += String(chunk); });
        child.stderr.on('data', (chunk) => { stderr += String(chunk); });
        child.on('error', (error) => finish({ error: error.message, exitCode: null }));
        child.on('close', (exitCode) => finish({ exitCode }));
        child.stdin.end(options.input);
    });
}
async function runNodeHookCommand(options) {
    const spawned = await spawnCommand(options.hook.command, {
        cwd: options.cwd,
        env: options.env,
        input: JSON.stringify({ ...options.payload, event: options.event }),
        timeoutMs: options.hook.timeoutMs ?? DEFAULT_TIMEOUT_MS,
    });
    const base = {
        id: options.hook.id ?? options.hook.command,
        hookId: options.hook.id ?? options.hook.command,
        event: options.event,
        command: options.hook.command,
        durationMs: spawned.durationMs,
        exitCode: spawned.exitCode,
    };
    const failure = (reason) => ({
        ...base,
        decision: failureDecision(options.event, options.hook),
        reason,
        outcome: reason,
    });
    if (spawned.timedOut)
        return failure('timeout');
    if (spawned.error)
        return failure('spawn_error');
    const parsed = parseDecision(spawned.stdout);
    if (parsed)
        return { ...base, ...parsed, outcome: 'ok' };
    if (spawned.exitCode !== 0)
        return failure('non_zero_exit');
    return { ...base, decision: 'allow', outcome: 'ok' };
}
export function createNodeHookRunner(options = {}) {
    const hooks = options.hooks ?? {};
    const cwd = options.cwd ?? process.cwd();
    const env = options.env ?? process.env;
    async function run(event, payload) {
        const definitions = hooks[event] ?? [];
        const records = [];
        for (const hook of definitions) {
            if (!hook.command || !matchesNodeHook(hook, payload))
                continue;
            const record = await runNodeHookCommand({ event, hook, payload, cwd, env });
            records.push(record);
            if (event === 'PreToolUse' && record.decision === 'deny')
                break;
        }
        return records;
    }
    return {
        runPreToolUse: (payload) => run('PreToolUse', payload),
        runPostToolUse: (payload) => run('PostToolUse', payload),
    };
}
export function mostRestrictiveNodeHookDecision(records = []) {
    return mostRestrictiveHookDecision(records);
}
