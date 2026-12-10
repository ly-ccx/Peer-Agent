import { readSseChunk, cancelSseReader } from './provider-adapters/sse-line.mjs';
export class ModelProviderStreamError extends Error {
    providerId;
    constructor(providerId, message) {
        super(`Model provider "${providerId}" stream failed: ${message}`);
        this.name = 'ModelProviderStreamError';
        this.providerId = providerId;
    }
}
function textLike(value) {
    if (typeof value === 'string')
        return value;
    if (!Array.isArray(value))
        return '';
    return value.map((part) => {
        if (typeof part === 'string')
            return part;
        if (!part || typeof part !== 'object')
            return '';
        const candidate = part;
        return typeof candidate.text === 'string'
            ? candidate.text
            : typeof candidate.content === 'string'
                ? candidate.content
                : '';
    }).join('');
}
function reasoningDelta(delta) {
    if (!delta || typeof delta !== 'object')
        return '';
    const value = delta;
    for (const key of ['reasoning_content', 'reasoning', 'reasoningContent', 'thinking']) {
        const text = textLike(value[key]);
        if (text)
            return text;
    }
    if (Array.isArray(value.reasoning_details)) {
        return value.reasoning_details.map((part) => {
            if (!part || typeof part !== 'object')
                return '';
            const record = part;
            return textLike(record.text ?? record.content ?? record.summary);
        }).join('');
    }
    return '';
}
function usageFrom(chunk) {
    if (!chunk.usage)
        return undefined;
    const promptTokens = chunk.usage.prompt_tokens ?? 0;
    const cacheReadTokens = chunk.usage.prompt_tokens_details?.cached_tokens
        ?? chunk.usage.prompt_cache_hit_tokens
        ?? chunk.usage.prompt_cache_hit
        ?? chunk.usage.input_tokens_details?.cached_tokens
        ?? 0;
    return {
        inputTokens: Math.max(0, promptTokens - cacheReadTokens),
        outputTokens: chunk.usage.completion_tokens ?? 0,
        totalTokens: chunk.usage.total_tokens,
        ...(cacheReadTokens > 0 ? { cacheReadTokens } : {}),
    };
}
function streamErrorFrom(chunk) {
    if (!chunk.error)
        return undefined;
    return {
        type: chunk.error.type || chunk.error.code || 'provider_stream_error',
        message: chunk.error.message || 'Provider stream failed.',
    };
}
function normalizeToolCalls(toolCalls) {
    return [...toolCalls.entries()]
        .sort(([left], [right]) => left - right)
        .map(([, call]) => ({ ...call }));
}
export async function consumeOpenAIChatStream(options) {
    if (!options.response.body) {
        throw new ModelProviderStreamError(options.providerId, 'response body is empty');
    }
    const reader = options.response.body.getReader();
    const decoder = new TextDecoder();
    const toolCalls = new Map();
    let buffer = '';
    let content = '';
    let reasoningContent = '';
    let usage;
    let streamError;
    let stopped = false;
    const abortReader = () => {
        stopped = true;
        cancelSseReader(reader, options.signal?.reason);
    };
    options.signal?.addEventListener('abort', abortReader, { once: true });
    const consumeLine = (line) => {
        const trimmed = line.trim();
        if (!trimmed)
            return;
        if (!trimmed.startsWith('data:')) {
            options.onIgnoredLine?.(trimmed);
            return;
        }
        const payload = trimmed.slice(5).trimStart();
        if (payload === '[DONE]') {
            stopped = true;
            options.onDone?.();
            return;
        }
        let chunk;
        try {
            chunk = JSON.parse(payload);
        }
        catch (error) {
            options.onMalformedPayload?.(payload, error);
            if (options.malformedPayload !== 'ignore') {
                throw new ModelProviderStreamError(options.providerId, 'received invalid JSON');
            }
            return;
        }
        options.onPayload?.(payload, chunk);
        const error = streamErrorFrom(chunk);
        if (error) {
            streamError = error;
            stopped = true;
            if (options.streamErrorMode !== 'return') {
                throw new ModelProviderStreamError(options.providerId, error.message);
            }
            return;
        }
        const delta = chunk.choices?.[0]?.delta;
        const text = textLike(delta?.content);
        if (text) {
            content += text;
            options.onEvent?.({ type: 'text.delta', content: text });
        }
        const reasoning = reasoningDelta(delta);
        if (reasoning) {
            reasoningContent += reasoning;
            options.onEvent?.({ type: 'reasoning.delta', content: reasoning });
        }
        for (const toolDelta of delta?.tool_calls ?? []) {
            const index = toolDelta.index ?? 0;
            const call = toolCalls.get(index) ?? { id: '', name: '', arguments: '' };
            if (toolDelta.id)
                call.id = toolDelta.id;
            if (toolDelta.function?.name)
                call.name += toolDelta.function.name;
            if (toolDelta.function?.arguments)
                call.arguments += toolDelta.function.arguments;
            toolCalls.set(index, call);
            options.onEvent?.({
                type: 'tool_call.delta',
                index,
                ...(toolDelta.id ? { id: toolDelta.id } : {}),
                ...(toolDelta.function?.name ? { name: toolDelta.function.name } : {}),
                ...(toolDelta.function?.arguments ? { arguments: toolDelta.function.arguments } : {}),
            });
        }
        const nextUsage = usageFrom(chunk);
        if (nextUsage) {
            usage = nextUsage;
            options.onEvent?.({ type: 'usage', usage });
        }
    };
    try {
        while (!stopped) {
            const { done, value } = await readSseChunk(reader, options.signal, options.idleTimeoutMs ?? 0);
            if (options.signal?.aborted) {
                throw options.signal.reason ?? new Error('Model stream aborted.');
            }
            buffer += decoder.decode(value, { stream: !done }).replace(/\r\n/g, '\n');
            const lines = buffer.split('\n');
            buffer = lines.pop() ?? '';
            for (const line of lines) {
                consumeLine(line);
                if (stopped)
                    break;
            }
            if (done) {
                if (!stopped && buffer.trim())
                    consumeLine(buffer);
                break;
            }
        }
    }
    catch (error) {
        if (options.signal?.aborted)
            throw options.signal.reason ?? error;
        throw error;
    }
    finally {
        options.signal?.removeEventListener('abort', abortReader);
        if (stopped)
            cancelSseReader(reader);
        try {
            reader.releaseLock();
        }
        catch { /* a cancelled transport may retain its read lease */ }
    }
    const completedCalls = normalizeToolCalls(toolCalls);
    for (const call of completedCalls) {
        options.onEvent?.({ type: 'tool_call.completed', call });
    }
    return {
        content,
        ...(reasoningContent ? { reasoningContent } : {}),
        toolCalls: completedCalls,
        ...(usage ? { usage } : {}),
        ...(streamError ? { streamError } : {}),
    };
}
