// Seed the files consumed by the shipping stores. No renderer or RPC substitution.
import { createHash } from 'node:crypto';
import { mkdirSync, writeFileSync, readFileSync, statSync, existsSync } from 'node:fs';
import { join } from 'node:path';

export const MiB = 1024 * 1024;
export const releaseScale = Object.freeze({ plans: 1800, conversations: 200, outlierMiB: 25, historyMiB: 25, coordinationMiB: 8 });
const line = row => JSON.stringify(row) + '\n';
const fixtureId = (scope, index) => {
  const id = createHash('sha256').update(`peer-release-realworld-v1/${scope}/${index}`).digest('hex');
  return `${id.slice(0, 8)}-${id.slice(8, 12)}-4${id.slice(13, 16)}-a${id.slice(17, 20)}-${id.slice(20, 32)}`;
};

export function seedDirtyData({ dataHome, home, bot, scale, now = new Date() }) {
  const { workspaceId, profile } = bot;
  const conversation = profile.agentConversationId;
  const at = now.toISOString();
  const historicalAt = new Date(now.getTime() - 180 * 86_400_000).toISOString();
  const planDir = join(dataHome, 'goal-plans');
  mkdirSync(planDir, { recursive: true });
  const index = [], outlierBytes = [];
  for (let i = 0; i < scale.plans; i++) {
    const planId = 'plan-' + fixtureId('plan', i);
    const outlier = i < 2;
    const historical = i < scale.plans - Math.min(8, scale.plans - 2);
    const updatedAt = historical ? historicalAt : at;
    const row = {
      planId, rev: 1, title: '历史委派 ' + i, goal: '整理归档记录', status: 'completed',
      createdAt: updatedAt, updatedAt, conversationId: fixtureId('worker-chat', i), tasks: [],
      ...(historical ? { resultAcceptance: { acceptedAt: historicalAt, acceptedBy: 'user' } } : {}),
      delegationOrigin: { sessionId: fixtureId('session', i), workspaceId,
        parentConversationId: conversation, phase: 'completed' },
    };
    if (outlier) row.goal = '归档 '.repeat(Math.ceil(scale.outlierMiB * MiB / Buffer.byteLength('归档 ')));
    const file = join(planDir, planId + '.json');
    writeFileSync(file, line(row));
    if (outlier) outlierBytes.push(statSync(file).size);
    index.push(line({ ...row, goal: undefined }));
  }
  writeFileSync(join(planDir, 'index.jsonl'), index.join(''));

  const conversations = join(dataHome, 'conversations');
  const historyPath = join(conversations, conversation + '.jsonl');
  const history = [];
  let historyBytes = 0;
  while (historyBytes < scale.historyMiB * MiB) {
    const row = line({
      id: 'qa-history-' + history.length, role: 'user', kind: 'user_input', createdAt: at,
      content: '过往项目记录。' + 'Archived project notes. '.repeat(180),
    });
    history.push(row);
    historyBytes += Buffer.byteLength(row);
  }
  history.push(line({ id: 'qa-history-tail', role: 'assistant', kind: 'agent_reply', createdAt: at, content: '已读取历史会话锚点' }));
  writeFileSync(historyPath, history.join(''));
  const conversationIndex = join(conversations, 'index.jsonl');
  let activeMetadata;
  const metadata = readFileSync(conversationIndex, 'utf8').trimEnd().split('\n').map(raw => {
    const row = JSON.parse(raw);
    if (row.id !== conversation) return raw + '\n';
    activeMetadata = row;
    row.messageCount = history.length;
    row.contentRevision = 1;
    if (row.preview) row.preview.contentRevision = 1;
    return line(row);
  });
  if (!activeMetadata) throw Error('The bot conversation is absent from the production index');
  for (let i = 1; i < scale.conversations; i++) {
    const id = fixtureId('conversation', i);
    const title = '归档历史会话 ' + i;
    metadata.push(line({ ...activeMetadata, id, title, messageCount: 1, archived: true,
      preview: { ...activeMetadata.preview, title, contentRevision: 1 } }));
    writeFileSync(join(conversations, id + '.jsonl'), line({
      id: fixtureId('message', i), role: 'user', content: title, createdAt: at,
    }));
  }
  writeFileSync(conversationIndex, metadata.join(''));

  const runtimeDir = join(dataHome, 'project-runtime', workspaceId);
  mkdirSync(runtimeDir, { recursive: true });
  const coordinationPath = join(runtimeDir, 'coordination.jsonl');
  const coordination = [];
  let coordinationBytes = 0;
  while (coordinationBytes < scale.coordinationMiB * MiB) {
    const revision = coordination.length + 1;
    const row = line({ schemaVersion: 1, revision, kind: 'work',
      work: { workId: 'archived-' + revision % 32, state: 'delivered', anchorInputIds: [],
        note: 'Completed historical work. '.repeat(110) } });
    coordination.push(row);
    coordinationBytes += Buffer.byteLength(row);
  }
  writeFileSync(coordinationPath, coordination.join(''));

  const usageDir = join(dataHome, 'usage');
  mkdirSync(usageDir, { recursive: true });
  const usage = [
    { id: 'qa-usd', modelProviderId: 'openai::gpt-5.4', providerName: 'OpenAI', model: 'gpt-5.4', estimatedCost: '2.13', estimatedCostUsd: 2.13, currency: 'USD' },
    { id: 'qa-cny', modelProviderId: 'deepseek::deepseek-v3.2', providerName: 'DeepSeek', model: 'deepseek-v3.2', estimatedCost: '9.27', currency: 'CNY' },
  ];
  writeFileSync(join(usageDir, 'requests.jsonl'), usage.map(row => line({
    ...row, conversationId: conversation, at, inputTokens: 1500, outputTokens: 300,
    costBasis: 'api_actual', pricingSource: 'manual',
  })).join('') + line({
    schemaVersion: 2, id: 'qa-managed-codex', conversationId: conversation, at,
    runtimeKind: 'codex', runtimeInstanceId: 'local:codex', runId: 'qa-past-run', attemptId: 'qa-past-attempt',
    source: 'runtime_protocol', usageScope: 'runtime_turn', providerRequestCount: 1,
    modelProviderId: 'codex::gpt-5.3-codex', providerName: 'Codex',
    model: 'gpt-5.3-codex', inputTokens: 100_000, outputTokens: 10_000,
    estimatedCost: '0.33', currency: 'USD', costBasis: 'subscription_equivalent', pricingSource: 'manual',
  }));
  const codexLogs = join(home, '.codex/sessions', ...at.slice(0, 10).split('-'));
  mkdirSync(codexLogs, { recursive: true });
  writeFileSync(join(codexLogs, 'rollout-realworld-gate.jsonl'), [
    { type: 'turn_context', payload: { model: 'openai/gpt_5_3_codex' } },
    ...[100, 500_000].map(input_tokens => ({ timestamp: at, type: 'event_msg', payload: { type: 'token_count',
      info: { total_token_usage: { input_tokens, output_tokens: 30_000 } } } })),
  ].map(line).join(''));

  const settingsPath = join(dataHome, 'settings.json');
  const settings = existsSync(settingsPath) ? JSON.parse(readFileSync(settingsPath, 'utf8')) : {};
  writeFileSync(settingsPath, JSON.stringify({ ...settings, locale: 'zh-CN', appearance: { mode: 'light' },
    projectAgent: { ...settings.projectAgent, shell: 'bots', shellIntroDismissed: true } }));
  return { fixtureVersion: 1, workspaceId, conversation, plans: scale.plans, conversations: scale.conversations, outlierBytes,
    historyBytes: statSync(historyPath).size, coordinationBytes: statSync(coordinationPath).size,
    coordinationPath, models: [...usage.map(row => row.model), 'openai/gpt_5_3_codex'] };
}
