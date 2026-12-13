import { mkdirSync, writeFileSync } from 'node:fs';
const baseTime = Date.now() - 60000;
export const at = (i) => new Date(baseTime - i * 86400000).toISOString();
export function ledger(box) {
  mkdirSync(box.data + '/usage', { recursive: true });
  const lines = Array.from({ length: 21 }, (_, i) => ({
    schemaVersion: 2,
    runtimeKind: 'peer',
    source: 'peer_provider',
    runId: 'r' + i,
    attemptId: 'a' + i,
    usageScope: 'runtime_turn',
    id: 'request-' + i,
    conversationId: 'isolated',
    providerRequestCount: 1,
    at: at(i),
    inputTokens: 50000 + ((i * 92703) % 460000),
    outputTokens: 3254,
    cacheReadTokens: 166000,
    ...(i === 4
      ? {}
      : i % 2
        ? { estimatedCost: 1.25, estimatedCostUsd: 1.25, currency: 'USD' }
        : { estimatedCost: 8.75, currency: 'CNY' }),
    costBasis: 'api_actual',
  }));
  writeFileSync(
    box.data + '/usage/requests.jsonl',
    lines.map((v) => JSON.stringify(v)).join('\n') + '\n',
  );
  const dir =
    box.root + '/.codex/sessions/' + at(8).slice(0, 10).replaceAll('-', '/');
  mkdirSync(dir, { recursive: true });
  const usage = (n) => ({
    timestamp: at(8),
    type: 'event_msg',
    payload: {
      type: 'token_count',
      info: { total_token_usage: { input_tokens: n, output_tokens: 0 } },
    },
  });
  writeFileSync(
    dir + '/rollout-session.jsonl',
    [
      { type: 'turn_context', payload: { model: 'openai/gpt_5_3_codex' } },
      usage(100),
      usage(1000100),
    ]
      .map((v) => JSON.stringify(v))
      .join('\n') + '\n',
  );
}
