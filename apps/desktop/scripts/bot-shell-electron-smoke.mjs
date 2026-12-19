import { checkBotMemoryPolicy } from './bot-memory-policy-checks.mjs';
import { BOT_DETAIL_SURFACE, BOT_DETAIL_CLOSE } from './bot-detail-surface-selectors.mjs';
import { seedHistoryRecovery, checkHistoryRecovery } from './bot-history-recovery-checks.mjs';
import { checkBotWindowMaterial } from './bot-window-material-checks.mjs';
import { checkBotVerification } from './bot-verification-checks.mjs';
import {checkBotProgressiveLoading} from './bot-progressive-loading-checks.mjs';
import { checkBotLifecycleGates } from './bot-lifecycle-gate-checks.mjs';
import { checkBotAccessPolicy, seedAccessChild } from './bot-access-policy-checks.mjs';
import { checkBotUserReceipt } from './bot-user-receipt-checks.mjs';
import { checkBotAttention } from './bot-attention-checks.mjs';
import { checkBotShellAccessibility, checkQuickChatShortcutSettingsAbsent } from './bot-shell-accessibility-checks.mjs';
import { seedUiAutomation, seedSharedUiFixture, checkSharedUiConventions } from './shared-ui-convention-checks.mjs';
import { checkBotShellDiagnostics } from './bot-shell-diagnostics-checks.mjs';
import { checkBotShellUpdater } from './bot-shell-updater-checks.mjs';
import { checkBotShellReply } from './bot-shell-reply-checks.mjs';
import { checkBotMessageColors } from './bot-message-color-checks.mjs';
import { checkBotSelectionQuote } from './bot-selection-quote-checks.mjs';
import { openWorkPanel } from './bot-work-panel-checks.mjs';
import { parseSmokeMode } from './bot-shell-electron-smoke-shards.mjs';
import { checkBotWorkSurfaces } from './bot-work-surface-checks.mjs';
import { auditWorkPanel, seedUnifiedWork } from './bot-work-panel-audit.mjs';
import { checkBotTaskCancellation } from './bot-task-cancel-checks.mjs';
import { checkBotHistoryMotion, instrumentHistoryReads, seedHistoryFixtures } from './bot-history-motion-checks.mjs';
import { checkBotChatDetails } from './bot-shell-chat-detail-checks.mjs';
import { checkModelSwitchOnly } from './bot-model-switch-checks.mjs';
import { checkSurfaceMotion } from './bot-surface-motion-checks.mjs';
import { checkBotCoordination } from './bot-coordination-checks.mjs';
import { checkBotTaskWorkspace, seedTaskWorkspace } from './bot-task-workspace-checks.mjs';
import { checkBotTaskDetails } from './bot-task-detail-checks.mjs';
import { checkBotAgentActivity } from './bot-agent-activity-checks.mjs';
import { openBotListSearch, scrollToBotMessage, selectBotByName, wheelBotConversation } from './bot-reply-details-checks.mjs';
import { auditReplyTrace, replyTraceHistory } from './bot-reply-trace-checks.mjs';
import { checkBotMessageLayout } from './bot-message-layout-checks.mjs';
import { botReplyWidthHistory, checkBotReplyWidths } from './bot-reply-width-checks.mjs';
import { checkFallbackVisionLayout } from './fallback-vision-layout-checks.mjs';
import { checkConnectionCustomHeaders } from './connection-custom-headers-checks.mjs';
import { checkBotComposerLayout } from './bot-composer-layout-checks.mjs';
import { checkBotCompletionReview } from './bot-completion-review-checks.mjs';
import { checkConversationTypography } from './bot-conversation-typography-checks.mjs';
import { seedWorkBudgetMessages } from './work-budget-fixture.mjs';
import { createAttentionNativeController } from './bot-attention-native-fixture.mjs';
import { FIRST_PARAGRAPH, SECOND_PARAGRAPH, STREAM_INPUT, startBotShellModelFixture } from './bot-shell-native-model-fixture.mjs';
import { checkNativeBotInterruptedQueue, checkNativeBotRetry, checkNativeBotStop, checkNativeBotStreaming, checkNativeBotWork, checkNativeClassicImage } from './bot-shell-native-checks.mjs';
import { checkLongHistoryRender } from './long-history-render-checks.mjs';
// RC-01: production main/preload/renderer, synthetic cognition at the model wire.
// This proves shell/IPC/durable input behavior, not live-model latency. The image
// lifecycle scenarios additionally execute the production view_image Provider.
import { checkStartupSurface } from './startup-surface-checks.mjs';
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdtempSync, mkdirSync, readFileSync, writeFileSync, renameSync, cpSync, existsSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync, spawnSync } from 'node:child_process';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { launchElectronTest } from './electron-test-launch.mjs';
import { prepareLabIsolation } from './lab-workspace-isolate.mjs';
import { createOwnedProcessRegistry } from './lab-process-identity.mjs';
import { seedBotShellHome, writeBotShellHistory } from './seed-bot-shell-home.mjs';
import { migrateBotShellHomeV10 } from './bot-logical-history.mjs';
import { metric, observeNativeCatalog } from './bot-shell-metrics.mjs';
import { seedNativeLlmProviders } from './seed-native-llm-provider.mjs';

const source = fileURLToPath(new URL('../../..', import.meta.url));
const mode = parseSmokeMode(process.argv.slice(2).filter(arg => arg !== '--hidden'), process.env.PEER_ENFORCE_CATALOG_PERF);
const { args, catalogPerfEnforced } = mode;
const l1Smoke = mode.kind === 'l1';
const l2Shard = mode.kind === 'l2';
const l2Focused = process.env.PEER_BOT_SHELL_L2_FOCUSED === '1';
const outputIndex = args.indexOf('--output');
const outputFile = outputIndex < 0 ? null : args[outputIndex + 1];
assert.ok(outputIndex < 0 || outputFile, '--output requires a report file path');
const artifactDirectory = outputFile ? path.dirname(outputFile) : null;
const updaterOnly = args.includes('--updater-only');
const diagnosticsOnly = args.includes('--diagnostics-only');
const surfaceMotionOnly = args.includes('--surface-motion-only');
const accessibilityOnly = args.includes('--accessibility-only');
const updaterVisualAudit = args.includes('--updater-visual-audit');
assert.ok(!updaterVisualAudit || (updaterOnly && artifactDirectory),
  '--updater-visual-audit requires --updater-only --output <report.json>');
const workPanelAudit = args.includes('--work-panel-audit');
const replyTraceAudit = args.includes('--reply-trace-audit');
const replyDetailsOnly = args.includes('--reply-details-only');
const chatDetailsOnly = replyDetailsOnly || args.includes('--chat-details-only');
const replyDetailsAudit = replyTraceAudit || replyDetailsOnly;
const hiddenWorkPanelAudit = workPanelAudit;
const hiddenReplyDetailsAudit = replyDetailsAudit && process.env.CI !== 'true' && process.env.PEER_ELECTRON_SHOW_WINDOW !== '1';
const assertHidden = process.argv.includes('--hidden') || process.env.PEER_ELECTRON_SHOW_WINDOW === '0' || l1Smoke || l2Shard || l2Focused || process.env.PEER_SMOKE_ASSERT_HIDDEN === '1';
const offscreen = process.platform === 'linux' && (l2Shard || l2Focused);
const inspectNativeWindow = assertHidden || hiddenReplyDetailsAudit || hiddenWorkPanelAudit;
const checkConsole = assertHidden || workPanelAudit || l1Smoke || replyDetailsAudit;
assert.ok(!workPanelAudit || artifactDirectory, '--work-panel-audit requires --output <report.json>');
if (artifactDirectory) mkdirSync(artifactDirectory, { recursive: true });
const root = mkdtempSync(path.join(os.tmpdir(), 'peer-bot-shell-smoke-'));
const home = path.join(root, 'data'); mkdirSync(home);
const memoryPolicyOnly = args.includes('--memory-policy-only');
const startupOnly = args.includes('--startup-only');
const startupCommand = path.join(root, 'startup-command.json');
if (startupOnly) writeFileSync(startupCommand, JSON.stringify({ release: false }));
const sharedUiOnly = args.includes('--shared-ui-only');
const focusedTypography = args.includes('--conversation-typography-only');
const focusedTaskWorkspace = args.includes('--task-workspace-only');
const historyMotionOnly = args.includes('--history-motion-only');
const workSurfaces = l1Smoke || focusedTaskWorkspace || historyMotionOnly || args.includes('--task-detail-only') || args.includes('--completion-review-only') || args.includes('--verification-only') || args.includes('--lifecycle-only') || args.includes('--access-policy-only') || args.includes('--conversation-typography-only') || args.includes('--reply-receipt-only') || args.includes('--work-surfaces') || args.includes('--work-surfaces-only') || args.includes('--agent-activity-only') || args.includes('--task-cancel-only') || args.includes('--image-permission-only');
const workCommand = path.join(root, 'work-command.json');
const effortCommand = path.join(root, 'effort-command.json');
writeFileSync(effortCommand, JSON.stringify({ failNext: false }));
const recoveryOnly = args.includes('--recovery-only');
const longHistoryRender = args.includes('--long-history-render-only');
const adr152RendererAudit = args.includes('--adr152-d5-audit');
const adr152AuditTheme = process.env.PEER_ADR152_AUDIT_THEME;
assert.ok(!adr152RendererAudit || (longHistoryRender && artifactDirectory), '--adr152-d5-audit needs the long history mode and --output');
assert.ok(!adr152AuditTheme || (adr152RendererAudit && ['light', 'dark'].includes(adr152AuditTheme)),
  'PEER_ADR152_AUDIT_THEME selects one theme for an isolated ADR 152 run');
const focusedNativeWork = args.includes('--native-work-only');
const focusedInterruptedQueue = args.includes('--interrupted-queue-only');
const focusedClassicImage = args.includes('--native-classic-image-only');
const stopResumeOnly = args.includes('--stop-resume-only');
const focusedStreaming = args.includes('--streaming-only') || stopResumeOnly;
const focusedQuickChat = args.includes('--quick-chat-bots-only');
const legacyQuickChatAccelerator = 'CommandOrControl+Shift+Y';
const focusedAttention = args.includes('--attention-only');
const focusedCancellation = args.includes('--task-cancel-only');
const focusedReplyQuote = args.includes('--reply-quote-only');
const focusedWorkSurfaces = args.includes('--work-surfaces-only');
const windowMaterialOnly = args.includes('--window-material-only') || args.includes('--flat-window-material-only');
const fixture = seedBotShellHome({ home, ...((l1Smoke || updaterOnly || windowMaterialOnly || diagnosticsOnly || surfaceMotionOnly) ? { scale: { bots: 5, messages: 16, inboxEvents: 0, memories: 0 } }
  : sharedUiOnly || historyMotionOnly || accessibilityOnly || l2Shard && mode.index !== 1 ? { scale: { bots: 5, messages: 10000, inboxEvents: 0, memories: 10000 } }
  : memoryPolicyOnly ? { scale: { bots: 4, messages: 10000, inboxEvents: 0, memories: 150 } } : longHistoryRender ? { scale: { bots: 2, messages: 4000, inboxEvents: 0, memories: 0 } }
  : focusedQuickChat || focusedAttention || focusedCancellation || focusedTaskWorkspace || focusedTypography ? { scale: { bots: 4, messages: 10000, inboxEvents: 0, memories: 0 } }
  : workPanelAudit || replyDetailsAudit ? { scale: { bots: 3, messages: 60, inboxEvents: 0, memories: 0 } }
  : focusedReplyQuote || focusedWorkSurfaces ? { scale: { bots: 4, messages: 10000, inboxEvents: 0, memories: 10000 } }
  : recoveryOnly || focusedStreaming || focusedNativeWork || focusedInterruptedQueue || focusedClassicImage ? { scale: { bots: 3, messages: 10000, inboxEvents: 0, memories: 0 } }
  : l2Focused ? { scale: { bots: 5, messages: 10000, inboxEvents: 0, memories: 10000 } } : {}) });
if (l1Smoke) {
  const bot = fixture.bots[1];
  writeBotShellHistory(home, bot.conversationId, botReplyWidthHistory());
  const profileFile = path.join(home, 'projects', bot.workspaceId, 'profile.json');
  const profile = JSON.parse(readFileSync(profileFile, 'utf8'));
  writeFileSync(profileFile, JSON.stringify({ ...profile, avatar: { ...profile.avatar, color: '#61b68c' } }));
}
if (replyTraceAudit) {
  const bot = fixture.bots[0];
  writeBotShellHistory(home, bot.conversationId, replyTraceHistory(bot.path));
}
if (focusedInterruptedQueue) {
  const now = Date.now();
  const time = minutesAgo => new Date(now - minutesAgo * 60_000).toISOString();
  const original = 'input-original-fixture';
  const retry = 'input-retry-fixture';
  const workId = 'shared-fixture-work';
  writeBotShellHistory(home, fixture.bots[1].conversationId, [
    { id: original, kind: 'user_input', role: 'user', content: '核对下方区域', createdAt: time(50) },
    { id: 'earlier-failure', kind: 'system_card', role: 'assistant', turnId: 'earlier-turn', replyTo: [original],
      content: '上一次回复中断', createdAt: time(49), meta: { workId },
      cards: [{ cardId: 'earlier-failure-card', kind: 'agent_unavailable', content: '上一次回复中断' }] },
    { id: retry, kind: 'user_input', role: 'user', content: '重试顺序验证', createdAt: time(48) },
    { id: 'fixture-ack', kind: 'agent_reply', role: 'assistant', replyTo: [retry], content: '正在重新核对。', createdAt: time(47) },
    { id: 'fixture-delivery', kind: 'agent_reply', role: 'assistant', turnId: 'fixture-wake-turn', replyTo: [original],
      content: '后台任务已交付，结论在这里。', createdAt: time(25), meta: { workId } },
    { id: 'fixture-wake-turn', kind: 'agent_turn', role: 'assistant', turnKind: 'wake', createdAt: time(25) },
    { id: 'quiet-fixture-reply', kind: 'agent_reply', role: 'assistant', content: 'NO_REPLY', createdAt: time(5) },
  ]);
}
const recoveryHistories = recoveryOnly ? await Promise.all(fixture.bots.map(bot => seedHistoryRecovery({ home, bot }))) : [];
if (sharedUiOnly) seedUiAutomation({ home, workspacePath: fixture.bots[0].path });
const historyFixtures = workSurfaces && !l1Smoke ? seedHistoryFixtures({ home }) : [];
const model = await startBotShellModelFixture();
const fixtureVault = process.env.PEER_SMOKE_VAULT_PATH ?? path.join(source, 'target/debug/examples/vault-fixture');
const nativeCore = process.env.PEER_SMOKE_CORE_PATH ?? path.join(source, 'target/release/peer-native');
assert.ok(existsSync(fixtureVault), 'native scoped validation must build the fixture vault');
assert.ok(existsSync(nativeCore), 'native scoped validation must build the release peer-native binary');
writeFileSync(path.join(home, '.native-cli-fixture'), 'isolated');
writeFileSync(path.join(home, '.synthetic-vault-key'), Buffer.alloc(32, 17), { mode: 0o600 });
let botModelFixtures = [];
{
  const reasoningEffortValues = args.includes('--effort-stability') ? ['low', 'high', 'max'] : ['low', 'high'];
  const seededProviders = await seedNativeLlmProviders({
    coreBinary: nativeCore,
    vaultBinary: fixtureVault,
    dataHome: home,
    providers: ['A', 'B'].map((suffix) => ({
      provider: 'openai',
      groupId: 'rc-model-menu-fixture',
      model: `rc-bot-model-${suffix.toLowerCase()}`,
      modelLabel: focusedTaskWorkspace && suffix === 'A' ? 'Claude Opus 4.6' : `RC Bot model ${suffix}`,
      name: 'RC synthetic channel',
      apiKey: 'rc-fixture-only-not-a-real-key',
      baseUrl: model.url,
      wireOverride: 'openai-chat',
      metadataSource: 'custom',
      supportsVision: true,
      supportsReasoning: true,
      reasoningParamStyle: 'openai-effort',
      reasoningEffortValues,
      reasoningEffortMap: Object.fromEntries(reasoningEffortValues.map((effort) => [effort, effort])),
    })),
  });
  botModelFixtures = seededProviders.map(model => ({ ...model, enabled: true, apiKeyConfigured: true,
    supportsTools: true, supportsStructured: true, supportsVision: true, supportsReasoning: true,
    reasoningEffortLevels: reasoningEffortValues, defaultEffort: 'low' }));
}
const fixtureConversation = path.join(home, 'conversations', fixture.bots[0].conversationId + '.jsonl');
const seededMessages = readFileSync(fixtureConversation, 'utf8').trim().split('\n').map(line => JSON.parse(line));
const interactionFixtures = !diagnosticsOnly && !surfaceMotionOnly && !l1Smoke && !updaterOnly && !windowMaterialOnly && !longHistoryRender && !workPanelAudit && !replyDetailsAudit;
const longErrorText = '代理暂时不可用：HTTP 400: ' + JSON.stringify({ error: {
  message: 'The `content[].thinking` in the thinking mode must be passed back to the API.',
  type: 'invalid_request_error', request_id: 'c41b0061-ad0e-4e22-9c48-c0bf5568aa27',
  long_id: 'abcdefghijklmnopqrstuvwxyz0123456789'.repeat(10),
  endpoint: 'https://example.invalid/api/messages?request=' + '0123456789abcdef'.repeat(10),
  code: 'invalid_request_error', marker: 'RC_LONG_ERROR_END',
} });
if (interactionFixtures) {
  seededMessages[9998] = { ...seededMessages[9998], role: 'assistant', kind: 'system_card', card: 'agent_unavailable',
    content: longErrorText, cards: [{ cardId: 'card:agent_unavailable:rc-long-error', kind: 'agent_unavailable', content: longErrorText, actions: [] }] };
  seedWorkBudgetMessages(seededMessages, fixture.bots[0].workspaceId);
  for (const [offset, state] of ['started', 'question', 'reported', 'reported', 'verifying'].entries()) {
    seededMessages[9980 + offset] = { ...seededMessages[9980 + offset], kind: 'agent_activity', role: 'system', content: '',
      agentActivity: {eventId: `rc-agent-event-${offset}`, sessionId: offset === 4 ? 'rc-work-2' : 'rc-work-1', name: offset === 4 ? '独立核验' : '实现检查', state,
        ...(offset === 4 ? { verificationProgress: { continuationId: 'rc-review', startedAt: '2026-10-21T00:00:00Z',
          lastProgressAt: '2026-10-21T00:01:00Z', observationCount: 7, phase: 'ready' } } : {}) } };
  }
  seededMessages[9977] = { ...seededMessages[9977], kind: 'agent_activity', role: 'system', content: '',
    agentActivity: { eventId: 'rc-other-agent-started', sessionId: 'rc-work-2', name: '独立核验', state: 'started' } };
}
// Renderer presentation fixtures use explicit host facts. They do not invoke recovery or a provider.
const recoveryCases = [
  { key: 'missing-checkpoint', index: 9978, failureKind: 'fatal', retryable: false, recoveryWorkState: 'blocked_system',
    blockedCode: 'RECOVERY_CHECKPOINT_UNAVAILABLE', reason: 'recovery checkpoint unavailable' },
  { key: 'scheduled', failureKind: 'response_headers_timeout', retryable: true, recoveryWorkState: 'retry_wait',
    retryAt: '2026-10-10T03:00:02.000Z', reservationId: 'rc-recovery-reservation', reason: 'connect timeout after 20000ms (ConnectTimeoutError)' },
  { key: 'exhausted', failureKind: 'network', retryable: true, recoveryWorkState: 'blocked_system', reason: 'net::ERR_CONNECTION_CLOSED' },
  { key: 'authentication', failureKind: 'authentication', retryable: false, recoveryWorkState: 'blocked_system', reason: 'HTTP 401: fixture credential expired' },
  { key: 'unknown', failureKind: 'execution_outcome_unknown', retryable: false, recoveryWorkState: 'blocked_system', reason: 'execution_outcome_unknown: fixture result not recorded' },
  { key: 'resolved', failureKind: 'network', retryable: true, recoveryWorkState: 'delivered', resolvedState: 'resolved', reason: 'net::ERR_CONNECTION_CLOSED' },
  { key: 'child-running', index: 9964, failureKind: 'fatal', retryable: false, recoveryWorkState: 'blocked_system', reason: 'empty_model_response', phase: 'current', activeSessionIds: ['rc-work-1'] },
  { key: 'historical', index: 9965, failureKind: 'fatal', retryable: false, recoveryWorkState: 'blocked_system', reason: 'empty_model_response', phase: 'superseded' },
  { key: 'paused', index: 9966, failureKind: 'fatal', retryable: false, recoveryWorkState: 'paused', reason: 'empty_model_response', phase: 'paused' },
  { key: 'cancelled', index: 9967, failureKind: 'fatal', retryable: false, recoveryWorkState: 'cancelled', reason: 'empty_model_response', phase: 'cancelled' },
  { key: 'no-progress', index: 9979, failureKind: 'fatal', retryable: false, recoveryWorkState: 'blocked_system', reason: 'agent_no_progress' },
];
if (interactionFixtures) for (const [offset, entry] of recoveryCases.entries()) {
  const { key, index, reason, recoveryWorkState, resolvedState, phase, activeSessionIds = [], ...recovery } = entry;
  const turnId = key === 'scheduled' ? 'rc-recovery-progress-turn' : `rc-recovery-${key}-turn`;
  const content = `代理暂时不可用：${reason}`;
  seededMessages[index ?? 9984 + offset] = { ...seededMessages[index ?? 9984 + offset], role: 'assistant', kind: 'system_card', turnId, content,
    cards: [{ cardId: `rc-recovery-${key}`, kind: 'agent_unavailable', content, recoveryWorkState,
      ...((phase || key === 'resolved') ? { failureStatus: { phase: phase || 'recovered', turnKind: 'wake', activeSessionIds, ...(key === 'resolved' ? { recoveredByReplyId: 'rc-delivered-reply' } : {}) } } : {}), ...(resolvedState ? { resolvedState } : {}),
      recovery: { ...recovery, autoAttempts: 2, failedTurnId: turnId, deadlineAt: '2026-10-10T03:05:00.000Z' },
      actions: [{ id: 'retry', channel: 'project-agent:retry', payload: { workspaceId: fixture.bots[0].workspaceId, turnId } }] }] };
}
if (interactionFixtures) seededMessages[9990] = { ...seededMessages[9990], id: 'rc-recovery-progress-turn', turnId: 'rc-recovery-progress-turn',
  kind: 'agent_turn', role: 'assistant', content: '', turnKind: 'user', outcome: 'error',
  publicUpdates: [{ id: 'rc-recovery-public-progress', text: '我已经看过项目结构，正在核对实现位置。' }],
  rounds: [{ text: '', toolCalls: [{ name: 'read_file', input: { path: 'README.md' }, result: { ok: true, content: 'RC_RECOVERY_READ_RESULT' } }] }] };
if (interactionFixtures) {
seededMessages.at(-1).replyTo = ['rc-message-9500'];
seededMessages[9500].content = '请帮我梳理项目现状，说明已经完成的功能、当前问题和下一步计划。' + '需要逐项核对实际实现和依据。'.repeat(8) + '原文结束标记';
seededMessages.at(-1).content = '回复交互验收：引用保留上下文，过程按需查看。\n\n- **理解项目**：阅读代码与文档。\n- **讨论方案**：比较方案与取舍。';
seededMessages.at(-1).meta = { surfacing: 'interrupt', memoryUsed: ['rc-memory-123'] };
seededMessages[9993] = { ...seededMessages[9993], role: 'user', kind: 'user_input', content: '熟悉仓库' };
seededMessages[9996] = { ...seededMessages[9996], role: 'assistant', kind: 'agent_reply', replyTo: ['rc-message-9993'],
  content: '仓库只读熟悉已经完成，工作区没有改动。下面是这次整理的项目情况。\n\n'
    + '1. 项目结构：应用和运行时分别维护，公共契约在共享包中。\n'
    + '2. 开发规则：按已有规则修改，界面只负责呈现。\n'
    + '3. 常用脚本：启动、构建、测试及产品回归都有对应入口。\n'
    + '4. 最近提交：已核对当前分支与提交记录。\n\n要把这些确认过的事实写入项目记忆吗？' };
}
if (workPanelAudit) {
  seedUnifiedWork(home, fixture.bots[0]);
  seedUiAutomation({ home, workspacePath: fixture.bots[0].path });
  const exchange = [
    '请梳理这次交付的验收记录。',
    '已整理交付清单。每项结果都附有对应的资料和核对记录。',
    '把交付记录与对应证据逐项核对。',
    '原交付记录已归档。逐项核对的结果和证据会记录在任务书。',
  ];
  for (const [index, content] of exchange.entries()) seededMessages[seededMessages.length - exchange.length + index].content = content;
}
// Historical questions keep their body available for quoting after their controls retire.
if (args.includes('--selection-quote-only')) seededMessages[9996] = { ...seededMessages[9996], role: 'assistant', kind: 'agent_reply',
  content: '仓库只读熟悉已经完成，工作区没有改动。叶子证据和独立校验都通过了；项目记忆里目前还没有对应条目。\n\n'
    + Array.from({ length: 8 }, (_, i) => `${i + 1}. 项目核对：检查应用、运行时、脚本与规则，整理已核实的事实和未覆盖的范围。`).join('\n')
    + '\n\n要把这些确认过的事实写入项目记忆吗？',
  question: { options: ['写入项目记忆', '只收下，不写记忆'] } };
if (workSurfaces && !l1Smoke) {
  seededMessages.at(-1).sources = ['rc-work-1'];
  seededMessages.at(-1).meta.evidenceRefs = Array.from({length:20}, (_,i)=>'rc-evidence-'+i);
  seededMessages.at(-1).meta.sessionStates = [{sessionId:'rc-work-1', status:'running'}];
  const sourceAt = '2026-10-07T03:12:39.953Z';
  const calls = Array.from({length:20}, (_, index) => {
    const queried = index === 1 || index === 2;
    const tool = queried ? 'get_session' : index === 4 ? 'bash' : 'read_file';
    const capabilityId = queried ? 'local.delegation.get_session' : index === 4 ? 'local.shell.exec' : 'local.file.read';
    const toolCallId = `rc-tool-${index}`;
    const grant = { grantId: `rc-grant-${index}`, toolCallId, capabilityId, granted: true, duration: 'once', decidedAt: sourceAt };
    const evidence = { evidenceId: `rc-saved-${index}`, toolCallId, permissionGrantId: grant.grantId, summary: 'Isolated host observation',
      artifactRefs: [], refs: [`rc-evidence-${index}`] };
    if (index === 0) evidence.bodyPreview = { kind: 'file', text: 'README.md\n\nPeer 是本机任务委托系统。代理负责持续推进，并在交还前验证结果。', truncated: false };
    if (index === 4) evidence.bodyPreview = { kind: 'command', text: JSON.stringify({exitCode:0,stdout:'回归通过：5 项检查完成。',stderr:''}), truncated: false };
    return { index, grant, segment: { type: 'tool-call', toolCallId, tool, result: { toolCallId, capabilityId,
      status: 'success', completedAt: sourceAt, outputPreview: {}, evidence } } };
  });
  const evidenceHistory = (id, entries, rounds = []) => ({ id, kind: 'agent_turn', role: 'assistant', turnId: id,
    streamId: id, content: '', createdAt: sourceAt, rounds, segments: entries.map(call => call.segment),
    permissionGrants: entries.map(call => call.grant) });
  const observed = evidenceHistory('rc-evidence-history', calls.filter(call => ![2, 3].includes(call.index)),
    [{ text: '', toolCalls: [{ name: 'get_session', input: {sessionId:'historical-session'},
      result: {ok:true,title:'只读熟悉 Peer-Agent',statusLabel:'执行受阻',evidenceRefs:['rc-evidence-1']} }] }]);
  const withoutBody = evidenceHistory('rc-no-saved-body', [calls[2]]);
  // Scoped evidence belongs to this Bot's actual canonical history. Keep the
  // 10,000-row corpus and chronology; never seed a cross-Bot read as success.
  seededMessages[100] = { ...observed, createdAt: seededMessages[100].createdAt };
  seededMessages[101] = { ...withoutBody, createdAt: seededMessages[101].createdAt };
}
writeFileSync(workCommand, JSON.stringify({seq:0,workspaceId:fixture.bots[0].workspaceId,sessions:[{sessionId:'rc-work-1', title:'核查历史任务完成情况', status:'running',statusLabel:'正在核查历史记录', origin:{anchorMessageId:'rc-message-9500'},report:{summary:'逐条核对历史记录中的目标、结果和依据。'}}]}));
// Keep the full legacy archive for search and paging. Live model turns need
// headroom under the native durable writer's 4096-row limit.
const archiveBot = seededMessages.length > 4096 && !recoveryOnly ? fixture.bots[3] : null;
if (archiveBot) writeBotShellHistory(home, archiveBot.conversationId, seededMessages);
const liveMessages = seededMessages.length > 4096 && !recoveryOnly
  ? [...seededMessages.slice(100, workSurfaces && !l1Smoke ? 102 : 101), ...seededMessages.slice(-3800)] : seededMessages;
writeBotShellHistory(home, fixture.bots[0].conversationId, liveMessages, {
  continueOnPeer: !l1Smoke && !recoveryOnly && liveMessages.length > 0,
});
if (workPanelAudit) {
  const lastReply = liveMessages.at(-1);
  lastReply.resourceReferences = [{ path: '验收记录.md', tool: 'write_file' }];
  writeBotShellHistory(home, fixture.bots[0].conversationId, liveMessages);
}
const uiFixture = sharedUiOnly || adr152RendererAudit ? seedSharedUiFixture({ home, bot: sharedUiOnly ? fixture.bots[0] : undefined }) : null;
const settings = JSON.parse(readFileSync(path.join(home, 'settings.json'), 'utf8'));
if (adr152AuditTheme) settings.appearance = { ...settings.appearance, mode: adr152AuditTheme };
settings.memory = { enabled: false };
if (focusedQuickChat) {
  settings.shortcuts = { ...settings.shortcuts, quickChat: legacyQuickChatAccelerator, newTask: 'CommandOrControl+T' };
}
if (botModelFixtures.length) settings.fallbackVision = { providerId: botModelFixtures[0].id };
const isolation = prepareLabIsolation({ sourceRoot: source, labHome: home });
cpSync(path.join(source, 'apps/desktop/dist'), isolation.launch.distDir, { recursive: true });
writeFileSync(path.join(home, 'settings.json'), JSON.stringify(settings));
const main = path.join(isolation.launch.desktopDir, 'electron/main/main.mjs');
let isolatedMain = readFileSync(main, 'utf8');
// Hosted macOS desktops can be shorter than the fixed smoke viewport. Keep
// native capture geometry equal to that viewport in the isolated CI window;
// the production window and the strict native-size assertion stay unchanged.
const oversizedCiWindow = process.platform === 'darwin' && (process.env.CI === 'true' || workPanelAudit);
if (oversizedCiWindow || assertHidden) {
  const windowSeam = 'const mainWindow = new BrowserWindow({';
  assert.equal(isolatedMain.split(windowSeam).length, 2, 'exact production main window assembly seam required');
  const windowOptions = [
    ...(oversizedCiWindow ? ['enableLargerThanScreen: true,'] : []),
    ...(assertHidden ? ['focusable: false,'] : []),
  ];
  isolatedMain = isolatedMain.replace(windowSeam, `${windowSeam}\n    ${windowOptions.join('\n    ')}`);
}
// Hidden Linux windows under Xvfb can receive compositor frames at 1 Hz
// despite backgroundThrottling=false. Render L2 offscreen so the real wheel,
// layout, animation, and screenshot checks can advance without mapping a window.
const throttleSeam = 'webviewTag: true,';
assert.equal(isolatedMain.split(throttleSeam).length, 2, 'exact main window webPreferences seam required');
isolatedMain = isolatedMain.replace(throttleSeam,
  `${throttleSeam}\n      backgroundThrottling: false,${offscreen ? '\n      offscreen: true,' : ''}`);
if (botModelFixtures.length) {
  // ADR 165 Wave 3B retired JS llmConfigStore; Rust Core now serves the seeded
  // native provider catalogue directly via classicCoreBridge.
  const catalogueWarmSeam = 'await classicCoreBridge.warmLlmProvidersCache().catch(() => {});';
  assert.equal(isolatedMain.split(catalogueWarmSeam).length, 2, 'exact production native catalogue warm seam required');
  const projectAgentSeam = '...registerDesktopProjectAgent({';
  assert.equal(isolatedMain.split(projectAgentSeam).length, 2, 'exact production project agent assembly seam required');
}
writeFileSync(main, isolatedMain);
// Observe production pagination without changing its results or admitting a new IPC.
const applicationService = path.join(isolation.launch.desktopDir, 'electron/main/project-agent/project-agent-application-service.mjs');
const serviceText = readFileSync(applicationService, 'utf8');
const readSeam = '      if (!page?.ok) return { ...page, recovery };';
assert.equal(serviceText.split(readSeam).length, 2, 'exact conversation read seam required');
let observedService = serviceText.replace('function readConversation(payload = {}) {', `function readConversation(payload = {}) {
    if(payload.workspaceId===globalThis.rcBotWorkWorkspace && (globalThis.rcInteractionReadMode==='all'||globalThis.rcInteractionReadMode==='cards'&&payload.view==='cards'))return {ok:false,code:'CONTROLLED_READ_FAILURE'};
    // Fixture overlays can change without advancing the native transcript version.
    if (payload.workspaceId === globalThis.rcBotWorkWorkspace && payload.view === 'interactions' && !payload.before) {
      payload = { ...payload, sourceVersion: undefined, deltaCursor: undefined };
    }`).replace(readSeam, `${readSeam}\n  const result = page;
  if (payload.workspaceId === globalThis.rcBotWorkWorkspace && payload.view === 'interactions' && !payload.before) {
    delete result.sourceVersion;
  }
  if (payload.view === 'cards' && globalThis.rcBotWorkWorkspace === payload.workspaceId) {
    const knownCards = new Set((result.cards || []).map(card => card.cardId));
    result.cards = [...(result.cards || []), ...(globalThis.rcBotWorkMessages || []).flatMap(message => message.cards || []).filter(card => {
      if (knownCards.has(card.cardId)) return false;
      knownCards.add(card.cardId); return true;
    })];
  }
  if (payload.view !== 'cards' && !payload.processFor && globalThis.rcBotWorkWorkspace === payload.workspaceId && globalThis.rcBotWorkMessages?.length && !payload.before) {
    // Production already projects stored approvals. Fixture-only messages must
    // not duplicate those factual rows or replace their current state.
    const knownMessages = new Set(result.messages.map(message => message.id));
    result.messages = [...result.messages, ...globalThis.rcBotWorkMessages.filter(message => {
      if (knownMessages.has(message.id)) return false;
      knownMessages.add(message.id); return true;
    })];
    // The injected task-note facts include their current decision, matching the production page contract.
    const currentQuestion=globalThis.rcBotWorkMessages.flatMap(message=>(message.cards||[])
      .filter(card=>card.kind==='question'&&card.resolvedState!=='resolved'&&card.actions?.length)
      .map(()=>message.id)).at(-1);
    if(currentQuestion)result.activeReplyQuestionId=currentQuestion;
  }
  globalThis.rcBotShellRecord('reads',{  before: payload.before ?? null, nextCursor: result.nextCursor,
    count: result.messages?.length, firstId: result.messages?.[0]?.id, lastId: result.messages?.at(-1)?.id });`);
if (chatDetailsOnly && !replyDetailsOnly) {
  observedService = `import { withChatDetailClocks } from ${JSON.stringify(new URL('./bot-shell-chat-detail-checks.mjs', import.meta.url).href)};\n` + observedService.replace(
    '  const result = page;', '  const result = page; if (payload.processFor && page.messages) page.messages = withChatDetailClocks(page.messages);',
  );
}
if (workSurfaces) observedService = instrumentHistoryReads(observedService);
observedService = observeNativeCatalog(observedService);
if (args.includes('--streaming')) {
  const submitSeam = 'async function submitInput(payload = {}) {';
  assert.equal(observedService.split(submitSeam).length, 2);
  observedService = observedService.replace(submitSeam, `${submitSeam}
    if (payload.text === 'RC_DETAIL_FAIL_ANSWER' && !globalThis.rcDetailFailedOnce) { globalThis.rcDetailFailedOnce = true; return {ok:false,code:'CONTROLLED_SUBMIT_FAILURE'}; }`);
}
if (args.includes('--effort-stability') || workSurfaces) {
  const fsImport = 'import { existsSync, statSync } from \'node:fs\';';
  assert.equal(observedService.split(fsImport).length, 2, 'exact production fs import required');
  observedService = observedService.replace(fsImport,
    "import { existsSync, readFileSync, renameSync, statSync, writeFileSync } from 'node:fs';");
}
if (args.includes('--effort-stability')) {
  const updateSeam = 'async function updateProfile(payload = {}, sender = null) {';
  assert.equal(observedService.split(updateSeam).length, 2);
  observedService = observedService.replace(updateSeam, `${updateSeam}
    if (payload.modelPolicy?.overrides?.project_agent?.reasoningEffort) {
      const file=${JSON.stringify(effortCommand)};
      const command=JSON.parse(readFileSync(file,'utf8'));
      await new Promise(resolve=>setTimeout(resolve,650));
      if(command.failNext){writeFileSync(file,JSON.stringify({failNext:false}));return {ok:false,code:'CONTROLLED_SAVE_FAILURE'};}
    }`);
}
if (workSurfaces) {
  const cancelSeam = 'async function cancelSession(payload = {}) {';
  assert.equal(observedService.split(cancelSeam).length, 2);
  observedService = observedService.replace(cancelSeam, `${cancelSeam}
    if (payload.workspaceId === globalThis.rcBotWorkWorkspace) {
      const { controlledCancelSession } = await import(${JSON.stringify(new URL('./bot-cancel-fixture.mjs', import.meta.url).href)});
      return controlledCancelSession({ file: ${JSON.stringify(workCommand)}, payload,
        getSessions: () => globalThis.rcBotWorkSessions,
        setSessions: sessions => { globalThis.rcBotWorkSessions = sessions; }, queueChanged });
    }`);
  const confirmationSeam = 'async function confirmResult(payload = {}) {';
  assert.equal(observedService.split(confirmationSeam).length, 2);
  observedService = observedService.replace(confirmationSeam, `${confirmationSeam}
    if (payload.sessionId === 'completion-fixture') {
      if (payload.stage !== 'manual_completion') return {ok:false,code:'session_not_completed'};
      if (payload.reviewToken !== 'completion-fixture-token') return {ok:false,code:'stale_completion_review'};
      const file=${JSON.stringify(workCommand)}, state=JSON.parse(readFileSync(file,'utf8'));
      writeFileSync(file+'.next',JSON.stringify({...state,confirmationPayload:payload}));renameSync(file+'.next',file);
      if(state.failCompletionResume)return {ok:false,code:'completion_confirmation_failed'};
      globalThis.rcBotWorkMessages=[];
      queueChanged(payload.workspaceId);
      return {ok:true};
    }`);
  const workSeam = 'function listSessions(payload = {}) {';
  assert.equal(observedService.split(workSeam).length, 2);
  observedService = observedService.replace(workSeam, `${workSeam}
    if (payload.workspaceId === globalThis.rcBotWorkWorkspace) {
      if (globalThis.rcBotWorkUnavailable) return {ok:false,code:'CONTROLLED_READ_FAILURE'};
      const sessions = payload.includeMatterOwners
        ? globalThis.rcBotWorkSessions.map(session => ({ ...session, matterId: session.matterId ?? null }))
        : globalThis.rcBotWorkSessions;
      if (payload.scope !== 'history') return {ok:true,sessions};
      const closed = ['accepted','failed','paused','cancelled','superseded'];
      const history = sessions.filter(session => session.followUp
        ? !session.followUp.inCurrentList && session.followUp.reason !== 'obligation_indexed'
        : closed.includes(session.status));
      return {ok:true,sessions:history,totalCount:history.length,nextCursor:null};
    }`);
  const detailSeam = 'async function getSession(payload = {}) {';
  assert.equal(observedService.split(detailSeam).length, 2);
  observedService = observedService.replace(detailSeam, `${detailSeam}
    const fixtureSession=globalThis.rcBotWorkSessions?.find(item=>item.sessionId===payload.sessionId);
    if(fixtureSession) {
      const controlFile=${JSON.stringify(workCommand)};
      const reportMode=()=>JSON.parse(readFileSync(controlFile,'utf8')).reportReadMode;
      if(reportMode()==='unavailable') return {ok:false,code:'CONTROLLED_REPORT_FAILURE'};
      const deadline=Date.now()+10000;
      while(reportMode()==='waiting' && Date.now()<deadline) await new Promise(resolve=>setTimeout(resolve,25));
      if(reportMode()==='waiting') throw Error('Controlled report was not released');
      return {ok:true,session:{...fixtureSession,report:globalThis.rcBotWorkReports?.[payload.sessionId]??fixtureSession.report}};
    }`);
}
observedService = observedService.replace('function listAttention(payload = {}) {', `function listAttention(payload = {}) {
  if(globalThis.rcAttentionFailOnce){globalThis.rcAttentionFailOnce=false;return {ok:false,code:'CONTROLLED_READ_FAILURE'};}`)
  .replace('async function submitInput(payload = {}) {', `async function submitInput(payload = {}) {
  if(globalThis.rcAttentionFailInput){globalThis.rcAttentionFailInput=false;return {ok:false,code:'CONTROLLED_WRITE_FAILURE'};}`);
writeFileSync(applicationService, observedService);
const observedFile = path.join(root, 'observations.json');
writeFileSync(observedFile, JSON.stringify({ reads: [], list: [], search: [], turns: [] }));
const entry = path.join(root, 'entry.mjs');
const diagnosticsFile = path.join(root, 'exported-diagnostics.json');
const updaterCommand = path.join(root, 'updater-command.json');
const updaterReceipt = path.join(root, 'updater-receipt.json');
const attentionCommand = path.join(root, 'attention-command.json');
const attentionReceipt = path.join(root, 'attention-receipt.json');
writeFileSync(attentionCommand, JSON.stringify({ seq: 0 }));
writeFileSync(attentionReceipt, JSON.stringify({ seq: 0 }));
writeFileSync(updaterCommand, JSON.stringify({ seq: 0 }));
writeFileSync(updaterReceipt, JSON.stringify({ seq: 0 }));
writeFileSync(entry, `import {app,dialog,BrowserWindow,ipcMain,screen} from 'electron';
import {readFileSync,writeFileSync,renameSync} from 'node:fs';
import {installAttentionNativeFixture} from ${JSON.stringify(pathToFileURL(path.join(source, 'apps/desktop/scripts/bot-attention-native-fixture.mjs')).href)};
installAttentionNativeFixture({BrowserWindow,commandFile:${JSON.stringify(attentionCommand)},receiptFile:${JSON.stringify(attentionReceipt)}});
import {startMainThreadProbe} from ${JSON.stringify(pathToFileURL(path.join(source, 'apps/desktop/scripts/lab-main-thread-probe.mjs')).href)};
startMainThreadProbe(process.env.PEER_RC_PROFILE_PREFIX);
app.setPath('userData',${JSON.stringify(path.join(root, 'chromium'))});
// A bare Electron entry otherwise reports Electron's version, not the product's.
app.getVersion=()=>${JSON.stringify(JSON.parse(readFileSync(path.join(source, 'apps/desktop/package.json'), 'utf8')).version)};
${(args.includes('--diagnostics') || diagnosticsOnly) ? `
const saveOtherReport = dialog.showSaveDialog.bind(dialog);
globalThis.rcDiagnosticDialogs = [];
dialog.showSaveDialog = async (...args) => {
  const options = args.at(-1);
  if (options?.defaultPath !== 'peer-agent-diagnostics.json') return saveOtherReport(...args);
  const index = globalThis.rcDiagnosticDialogs.push({ parent: args.length === 2, options });
  if (index === 1) return { canceled: true };
  if (index === 2) return { canceled: false, filePath: ${JSON.stringify(path.join(root, 'missing-export-directory', 'diagnostics.json'))} };
  return { canceled: false, filePath: ${JSON.stringify(diagnosticsFile)} };
};
` : ''}
const observations={reads:[],list:[],search:[],turns:[]};
const publishObservations=()=>{
  const file=${JSON.stringify(observedFile)};
  writeFileSync(file+'.next',JSON.stringify(observations));renameSync(file+'.next',file);
};
globalThis.rcBotShellRecord=(key,value)=>{
  observations[key].push(value);publishObservations();
};
${workSurfaces ? `const workFile=${JSON.stringify(workCommand)};
let workCommand=JSON.parse(readFileSync(workFile,'utf8'));
globalThis.rcBotWorkWorkspace=workCommand.workspaceId;globalThis.rcBotWorkSessions=workCommand.sessions;globalThis.rcBotWorkUnavailable=Boolean(workCommand.unavailable);globalThis.rcBotWorkReports=workCommand.detailReports;globalThis.rcBotWorkMessages=workCommand.conversationMessages;globalThis.rcHistoryReadMode=workCommand.historyReadMode;globalThis.rcInteractionReadMode=workCommand.interactionReadMode;
const workTimer=setInterval(()=>{
  const next=JSON.parse(readFileSync(workFile,'utf8'));if(next.seq<=workCommand.seq)return;
  workCommand=next;globalThis.rcBotWorkSessions=next.sessions;globalThis.rcBotWorkUnavailable=Boolean(next.unavailable);globalThis.rcBotWorkReports=next.detailReports;globalThis.rcBotWorkMessages=next.conversationMessages;globalThis.rcHistoryReadMode=next.historyReadMode;globalThis.rcInteractionReadMode=next.interactionReadMode;
  if(!next.silent)for(const window of BrowserWindow.getAllWindows())window.webContents.send('project-agent:changed',{workspaceIds:[next.workspaceId]});
},25);workTimer.unref();` : ''}
// Keep synthetic updater delivery outside inspector Promise lifetime. Only this
// isolated entry consumes the disposable command file; product IPC is unchanged.
let updaterSequence=0;
let updaterSnapshot;
const registerUpdaterSnapshotHandler=ipcMain.handle.bind(ipcMain);
ipcMain.handle=(channel,handler)=>registerUpdaterSnapshotHandler(channel,channel==='updater:get-status'
  ? async(...args)=>({...await handler(...args),...updaterSnapshot})
  : handler);
const updaterTimer=setInterval(()=>{
  const command=JSON.parse(readFileSync(${JSON.stringify(updaterCommand)},'utf8'));
  if(command.seq<=updaterSequence)return;
  if(command.afterDownloadCall && (globalThis.rcUpdateDownloadCalls||0)<command.afterDownloadCall)return;
  let receipt;
  try {
    const windows=BrowserWindow.getAllWindows();
    if(!windows.length)return;
    if(command.operation==='install-download-fixture') {
      globalThis.rcUpdateDownloadCalls=0;
      ipcMain.removeHandler('updater:download');
      ipcMain.handle('updater:download',async()=>{
        const call=++globalThis.rcUpdateDownloadCalls;
        await new Promise(resolve=>setTimeout(resolve,call===4?20:700));
        return {currentVersion:'0.1.0-rc.9',channel:'beta',preference:'auto',enabled:true,
          phase:call===4?'downloaded':'downloading',availableVersion:'0.1.0-rc.99',percent:call===4?100:42};
      });
    } else if(command.operation==='save-status-fixture') {
      updaterSnapshot=command.snapshot;
    } else if(command.operation==='download-count') {
      // Read the actual main-process counter without an inspector Promise.
    } else if(!command.operation && command.event) {
      for(const window of windows)window.webContents.send('updater:event',command.event);
    } else {throw Error('Unknown isolated updater operation');}
    receipt={seq:command.seq,ok:true,windows:windows.length,downloadCalls:globalThis.rcUpdateDownloadCalls||0};
  }catch(error){receipt={seq:command.seq,ok:false,error:error.message};}
  updaterSequence=command.seq;
  const file=${JSON.stringify(updaterReceipt)};
  writeFileSync(file+'.next',JSON.stringify(receipt));renameSync(file+'.next',file);
},25);updaterTimer.unref();
${startupOnly ? `const register=ipcMain.handle.bind(ipcMain);
ipcMain.handle=(channel,handler)=>register(channel,channel==='bootstrap:get'?async(...args)=>{
  const result=await handler(...args);
  let state;while(!(state=JSON.parse(readFileSync(${JSON.stringify(startupCommand)},'utf8'))).release)await new Promise(resolve=>setTimeout(resolve,25));
  if(state.error)throw Error('RC_STARTUP_UNAVAILABLE');return result;
}:handler);` : ''}
app.whenReady().then(()=>{
  const {bounds,workArea,scaleFactor}=screen.getPrimaryDisplay();
  observations.nativeDisplay={bounds,workArea,scaleFactor};publishObservations();
  return import(${JSON.stringify(pathToFileURL(main).href)});
}).catch(error=>{console.error(error);app.exit(1)});
`);
// Seed static conversations before the native host snapshots the index.
const taskSurfaces = l1Smoke ? false : l2Shard ? mode.suites.includes('task-surfaces') : workSurfaces;
const taskFixture = taskSurfaces && seedTaskWorkspace(home, fixture.bots[0]);
const accessChild = taskSurfaces && seedAccessChild(home, fixture.bots);
// Focused live-turn scenarios have no literal legacy `rc-message-*` ID checks
// and exercise real v10 Core writes/queues/delegation directly on seeded Bots.
if (focusedInterruptedQueue || longHistoryRender || chatDetailsOnly || focusedStreaming || focusedNativeWork) {
  migrateBotShellHomeV10(home);
}

const env = { ...process.env, PEER_AGENT_HOME: home, PEER_AGENT_DATA_DIR: home, PEER_AGENT_DISABLE_LEGACY_MIGRATION: '1',
  PEER_CORE_ENGINE: 'rust', PEER_CORE_CLASSIC: '1', PEER_CORE_DAEMON: '0',
  PEER_CORE_BINARY_PATH: nativeCore,
  PEER_CREDENTIAL_HELPER_PATH: fixtureVault,
  NO_PROXY: '127.0.0.1,localhost', no_proxy: '127.0.0.1,localhost',
  PEER_WORKSPACE_ROOT: fixture.bots[0].path };
delete env.ELECTRON_RUN_AS_NODE;
delete env.PEER_MODEL_API_KEY;
delete env.PEER_MODEL_ID;
delete env.PEER_MODEL_BASE_URL;
if (assertHidden) env.PEER_ELECTRON_SHOW_WINDOW = '0';
const owned = createOwnedProcessRegistry();
const report = { schemaVersion: 1, sourceHead: execFileSync('git', ['rev-parse', 'HEAD'], { cwd: source, encoding: 'utf8' }).trim(),
  sourceTree: execFileSync('git', ['rev-parse', 'HEAD^{tree}'], { cwd: source, encoding: 'utf8' }).trim(),
  ...(workPanelAudit ? { nativeCoreSha256: createHash('sha256').update(readFileSync(nativeCore)).digest('hex') } : {}),
  sourceDirty: Boolean(execFileSync('git', ['status', '--porcelain'], { cwd: source, encoding: 'utf8' }).trim()),
  synthetic: true, scale: fixture.scale, platform: process.platform, startedAt: new Date().toISOString(),
  validationMode: mode.kind, catalogPerfEnforced,
  ...(l2Shard ? { shard: mode.index, assignedSuites: mode.suites, completedSuites: [], offscreen } : {}),
  checks: [], pageErrors: [], receiptSamples: [], scope: 'Source Electron main, preload and renderer with Rust Peer Core, durable input and scripted loopback HTTP/SSE' };
if (checkConsole) report.consoleErrors = [];
if (args.includes('--streaming')) {
  // Move these assertions back into this gate once native Bot checkpoint recovery
  // is available. The old TS test remains the specification and never supplies
  // checkpoint or ToolCall/Result claims to the Rust run.
  report.deferredCheckpointCoverage = [
    'scripts/rc-response-interaction-smoke.mjs:38-61 (guarded wake checkpoint and budget)',
    'scripts/rc-response-interaction-smoke.mjs:126-143, 199-207, 627-634 (protected provider history and no replay of completed read_file)',
    'scripts/rc-response-interaction-smoke.mjs:640-674 (same persisted wake batch and restored native history)',
    'apps/desktop/scripts/bot-retry-retirement-checks.mjs:49-60 (protected history and no replay after repeated failure)',
    'apps/desktop/scripts/bot-yield-feedback-checks.mjs:12-36 (checkpoint-backed yield and retained ToolCall/Result in the next slice)',
  ];
}
if (workSurfaces) {
  // The read-for-model approval, tool projection and Evidence are still absent
  // from the native Bot runtime. Keep these legacy Bot scenarios as acceptance
  // criteria for the A-level migration. Classic exercises its existing decoder.
  report.deferredBotImageCoverage = [
    'apps/desktop/scripts/bot-image-approval-checks.mjs:18-47 (scoped stored Bot image grant)',
    'apps/desktop/scripts/bot-full-access-image-checks.mjs:6-29 (four automatic Bot reads and no new approvals)',
    'apps/desktop/scripts/bot-image-lifecycle-checks.mjs:7-76 (Bot allow, inheritance, denial, cancellation, stop and timeout)',
  ];
}
let app, child, handle, page, tracing = false; const logs = [];
const interaction = async phase => {
  report.interactionBefore = await page.evaluate(phase => ({ phase, frames: globalThis.rcShellFrameCount, at: Date.now(), hidden: document.hidden, focused: document.hasFocus() }), phase);
};
// Test-only facts are captured after each timing sample and atomically published.
// Reading them never replays a product action or relies on inspector Promise lifetime.
const readObserved = key => key === 'turns' ? model.requests : JSON.parse(readFileSync(observedFile, 'utf8'))[key];
const tracePaging = async (phase) => {
  (report.paging ??= []).push({ phase, reads: readObserved('reads').slice(-20),
    view: await page.locator('.bot-thread').evaluate(node => ({ top: node.scrollTop, height: node.scrollHeight,
      viewport: node.clientHeight, busy: node.getAttribute('aria-busy'), ids: [...node.querySelectorAll('[id^="bot-msg-"]')].map(row => row.id) })) });
};
const until = async (read, predicate, timeout = 30000) => {
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    let value;
    try { value = await read(); }
    catch (error) {
      // Electron can drop one evaluate while a window is reopening. Retry until the deadline.
      if (!String(error?.message || error).includes('garbage collected')) throw error;
      await new Promise(resolve => setTimeout(resolve, 100));
      continue;
    }
    if (predicate(value)) return value;
    await new Promise(resolve => setTimeout(resolve, 100));
  }
  throw Error(`Shell acceptance timed out: ${String(read).slice(0, 220)}`);
};
async function checkRetiredQuickChat({ legacySettings = false } = {}) {
  const accelerators = ['CommandOrControl+Shift+N', 'Control+Shift+N'];
  if (legacySettings) accelerators.push(legacyQuickChatAccelerator);
  const registered = await app.evaluate(({ globalShortcut }, candidates) =>
    candidates.filter(accelerator => globalShortcut.isRegistered(accelerator)), accelerators);
  assert.deepEqual(registered, [], 'no default or previously configured Quick Chat accelerator is registered');

  const primary = process.platform === 'darwin' ? 'Meta' : 'Control';
  const sheet = page.getByRole('dialog').and(page.locator('.bot-new-sheet'));
  assert.equal(await sheet.count(), 0);
  await page.keyboard.press(`${primary}+Shift+N`);
  await sheet.waitFor();
  assert.equal(app.windows().some(window =>
    ['quick-chat', 'quick-chat-popover'].includes(new URL(window.url()).searchParams.get('window'))), false);
  await page.keyboard.press('Escape');
  await sheet.waitFor({ state: 'detached' });
  report.quickChatRetirement = {
    ...report.quickChatRetirement,
    globalAcceleratorReleased: true,
    rendererAcceleratorOpensNewBot: true,
    windowsAbsent: true,
  };
  if (legacySettings) {
    const intercepted = await page.evaluate(({ key, isMac }) => {
      const target = document.activeElement ?? document.body;
      return !target.dispatchEvent(new KeyboardEvent('keydown', {
        key, shiftKey: true, metaKey: isMac, ctrlKey: !isMac, bubbles: true, cancelable: true,
      }));
    }, { key: legacyQuickChatAccelerator.split('+').at(-1), isMac: primary === 'Meta' });
    assert.equal(intercepted, false, 'the renderer leaves the previously configured Quick Chat chord available');
    const shortcuts = await page.evaluate(async () => (await window.peerAgent.getSettings()).shortcuts);
    assert.equal(Object.hasOwn(shortcuts, 'quickChat'), false);
    assert.equal(shortcuts.newTask, 'CommandOrControl+T');
    report.quickChatRetirement.legacySettingsIgnored = true;
    await page.locator('.bot-settings-button').click();
    await checkQuickChatShortcutSettingsAbsent({ page, report });
  }
  report.checks.push('Quick Chat global accelerators are released and the window shortcut opens only the New Bot sheet');
}
const attentionNative = createAttentionNativeController({ commandFile: attentionCommand, receiptFile: attentionReceipt, until });
const checkTypography = async () => {
  const initial = JSON.parse(readFileSync(workCommand, 'utf8'));
  let seq = initial.seq;
  const send = conversationMessages => {
    writeFileSync(workCommand + '.next', JSON.stringify({ ...initial, seq: ++seq, conversationMessages }));
    renameSync(workCommand + '.next', workCommand);
  };
  try { await checkConversationTypography({ page, until, report, captureDirectory: root, send }); }
  finally {
    send(initial.conversationMessages);
    await page.locator('[data-card-id="typography-worker-shell"]').waitFor({ state: 'detached', timeout: 5000 }).catch(() => {});
  }
};
let updaterSequence = 0;
const emitUpdaterEvent = async (event, { afterDownloadCall, operation, snapshot } = {}) => {
  const seq = ++updaterSequence;
  writeFileSync(updaterCommand + '.next', JSON.stringify({ seq, event, snapshot, ...(operation ? { operation } : {}), ...(afterDownloadCall ? { afterDownloadCall } : {}) }));
  renameSync(updaterCommand + '.next', updaterCommand);
  const receipt = await until(() => JSON.parse(readFileSync(updaterReceipt, 'utf8')), value => value.seq === seq, 5000);
  assert.equal(receipt.ok, true, receipt.error || 'isolated main must acknowledge synthetic event delivery');
  (report.updaterReceipts ??= []).push({ ...receipt, type: event?.type ?? operation });
  return receipt;
};
function warnPerfAdvisory(name, measurement) {
  if (!measurement.pass) {
    console.warn(`[bot-shell] perf-advisory: ${name} p50 ${measurement.median.toFixed(1)}ms must be below ${measurement.budget}ms to pass the performance budget`);
  }
}
// Historical JSONL fixture rows are read-only. All new sends and quote writes
// must target a real registration and its single v10 logical conversation.
let liveBot;
const liveBots = new Map();
async function openLiveBot(name = 'Wave Five', { withReadme = false } = {}) {
  const existing = liveBots.get(name);
  if (existing) {
    if (withReadme && existing.path) {
      writeFileSync(path.join(existing.path, 'README.md'), `RC synthetic live bot ${name}. Marker RC_FIXTURE_OK.\n`);
    }
    await selectBotByName(page, name);
    return existing;
  }
  const streamBot = await page.evaluate(botName => window.peerAgent.projectAgentCreate({ kind: 'managed', name: botName }), name);
  assert.ok(streamBot.ok, JSON.stringify(streamBot));
  if (withReadme && streamBot.path) {
    writeFileSync(path.join(streamBot.path, 'README.md'), `RC synthetic live bot ${name}. Marker RC_FIXTURE_OK.\n`);
  }
  await selectBotByName(page, name);
  const composer = page.locator('.bot-composer textarea');
  await composer.waitFor();
  const { bot, selected } = await page.evaluate(async workspaceId => {
    const { items } = await window.peerAgent.projectAgentList();
    const bot = items.find(row => row.workspaceId === workspaceId);
    const selected = await window.peerAgent.projectAgentSetConversationRuntime({
      workspaceId,
      conversationId: bot.logicalConversationId,
      runtimeBinding: { kind: 'peer', instanceId: 'peer-builtin' },
    });
    return { bot, selected };
  }, streamBot.workspaceId);
  assert.ok(selected.ok, JSON.stringify(selected));
  const created = {
    ...streamBot,
    name,
    conversationId: streamBot.profile?.agentConversationId ?? streamBot.workspaceId,
    logicalConversationId: bot?.logicalConversationId ?? null,
  };
  liveBots.set(name, created);
  if (name === 'Wave Five') liveBot = created;
  return created;
}

let ranFullSuites = false;
const fullSuites = [
  { id: 'updater', run: async () => {
    await checkBotShellUpdater({ page, app, emitUpdaterEvent, until, report, home, captureDirectory: artifactDirectory ?? root });
  }},
  { id: 'catalog-scale', run: async () => {
    assert.equal(readObserved('turns').length, 0, 'idle bots must not open model turns');
    report.avatarAnimation = await page.evaluate(() => ({ avatars: document.querySelectorAll('.bot-avatar').length, activeAvatars: document.querySelectorAll('[data-avatar-animated="true"]').length, animations: document.getAnimations().length }));
    report.checks.push('200 real bot rows; no idle model turns');
    assert.equal(await page.locator('.bot-row').count(), fixture.scale.bots);
    const catalogSize = fixture.scale.bots + 1;
    report.listInitialMs = readObserved('list').find(sample => sample.count === catalogSize)?.durationMs;
    const listSamples = [];
    for (let i = 0; i < 5; i++) {
      assert.equal((await page.evaluate(() => window.peerAgent.projectAgentList())).items.length, catalogSize);
      listSamples.push(readObserved('list').at(-1).durationMs);
    }
    report.metrics = { productionList: metric('list', listSamples) };
    report.searchSamples = [];
    for (let i = 0; i < 5; i++) {
      await interaction(`search-clear-${i}`);
      await (await openBotListSearch(page)).fill('');
      await until(() => page.locator('.bot-row').count(), count => count === fixture.scale.bots);
      await interaction(`search-query-${i}`);
      await page.evaluate(expectedBot => {
        const measurement = { started: false };
        measurement.result = new Promise(resolve => {
          let start;
          let timer;
          const input = document.querySelector('.bot-search');
          const complete = elapsed => {
            input.removeEventListener('input', onInput);
            observer.disconnect();
            clearTimeout(timer);
            resolve(elapsed);
          };
          const check = () => {
            const rows = document.querySelectorAll('.bot-row');
            if (measurement.started && rows.length === 1 && rows[0].querySelector('.bot-row-name')?.textContent === expectedBot) {
              complete(performance.now() - start);
            }
          };
          const onInput = () => {
            if (measurement.started || input.value !== 'unique-needle') return;
            measurement.started = true;
            start = performance.now();
            // Playwright scheduling time before input is outside the product measurement.
            timer = setTimeout(() => complete(null), 5000);
            check();
          };
          const observer = new MutationObserver(check);
          input.addEventListener('input', onInput);
          observer.observe(document.querySelector('.bot-list'), { subtree: true, childList: true, characterData: true });
        });
        globalThis.rcSearchMeasurement = measurement;
      }, archiveBot ? path.basename(archiveBot.path) : 'project-000');
      await page.locator('.bot-search').fill('unique-needle');
      report.searchSamples.push(await page.evaluate(async () => {
        const measurement = globalThis.rcSearchMeasurement;
        if (!measurement.started) throw Error('Full-corpus search input event missing');
        const elapsed = await measurement.result;
        if (elapsed === null) throw Error('Visible full-corpus search result missing');
        return elapsed;
      }));
    }
    report.metrics.visibleSearch = metric('search', report.searchSamples);
    report.searchTimings = readObserved('search');
    const search = page.locator('.bot-search');
    await search.fill('');
    await search.press('Escape');
    await search.waitFor({ state: 'detached' });
    await until(() => page.locator('.bot-row').count(), count => count === fixture.scale.bots);
    report.checks.push('five input-to-visible searches across the real message corpus and clearing restores the catalog');
    if (catalogPerfEnforced) {
      assert.equal(report.metrics.productionList.pass, true, 'real desktop list projection p50 must stay below 100ms');
      assert.equal(report.metrics.visibleSearch.pass, true, 'input to visible full-corpus result p50 must stay below 150ms');
    } else {
      for (const [name, measurement] of Object.entries(report.metrics)) {
        warnPerfAdvisory(name, measurement);
      }
    }
  }},
  { id: 'composer-layouts', run: async () => {
    await interaction('open-bot');
    await page.locator('.bot-row').filter({ has: page.locator('.bot-row-name', { hasText: 'project-001' }) }).click();
    await until(() => page.locator('.bot-composer textarea').getAttribute('placeholder'), text => text === '给 project-001 发消息');
    await page.locator('.bot-row').filter({ has: page.locator('.bot-row-name', { hasText: 'project-000' }) }).click();
    await page.locator('.bot-composer textarea').waitFor();
    await until(() => page.locator('.bot-composer textarea').getAttribute('placeholder'), text => text === '给 project-000 发消息');
    assert.equal(await page.locator('.bot-composer textarea').getAttribute('aria-label'), '给 project-000 发消息');
    report.checks.push('composer prompt and accessible name follow the selected bot name');
    if(workSurfaces) await checkBotProgressiveLoading({page,until,report,captureDirectory:root,commandFile:workCommand});
    await checkBotMessageLayout({ page, until, report, captureDirectory: root, expectedText: longErrorText });
    await checkBotMessageColors({ page, until, report, captureDirectory: root });
  }},
  { id: 'durable-sends', run: async () => {
    const { workspaceId } = await openLiveBot();
    for (let i = 0; i < 5; i++) {
      const text = `RC_UI_RECEIPT_${i}`;
      const composer = page.locator('.bot-composer textarea');
      await page.locator('.bot-stop-response').waitFor({ state: 'hidden' });
      await page.locator('.bot-thread[aria-busy="false"]').waitFor();
      await composer.fill(text);
      // Fill is test setup. Let its autosave and the prior receipt cleanup finish;
      // Enter still has to persist the new pending envelope and queue the input.
      await until(() => page.evaluate(async ({ workspaceId, text }) => {
        const draft = await window.peerAgent.projectAgentReadInputDraft({ workspaceId, surface: 'desktop' });
        return draft?.ok && draft.snapshot.draft.text === text && draft.snapshot.pending.length === 0;
      }, { workspaceId, text }), Boolean);
      await page.evaluate(text => {
        let started = null;
        const states = [];
        globalThis.rcReceiptMeasurement = new Promise((resolve, reject) => {
          let timer;
          const onKey = event => { if (event.key === 'Enter' && !event.shiftKey) started = performance.now(); };
          const cleanup = () => { observer.disconnect(); window.removeEventListener('keydown', onKey, true); clearTimeout(timer); };
          const observer = new MutationObserver(() => {
            const row = [...document.querySelectorAll('.bot-user')].find(row => row.querySelector('.bot-user-text')?.textContent === text);
            const marks = row?.querySelector('.bot-user-marks')?.textContent || '';
            if (marks && states.at(-1) !== marks) states.push(marks);
            if (started !== null && marks.includes('已收到')) { const elapsed = performance.now() - started; cleanup(); resolve({ elapsed, states }); }
          });
          window.addEventListener('keydown', onKey, true);
          observer.observe(document.querySelector('.bot-convo'), { subtree: true, childList: true, characterData: true });
          timer = setTimeout(() => { cleanup(); reject(Error('Visible received marker missing: ' + JSON.stringify(states))); }, 5000);
        });
      }, text);
      (report.inputWindowStates ??= []).push(await page.evaluate(() => ({ hidden: document.hidden, focused: document.hasFocus(), composer: document.querySelectorAll('.bot-composer textarea').length })));
      await interaction(`send-${i}`);
      await composer.press('Enter');
      const sample = await page.evaluate(() => globalThis.rcReceiptMeasurement);
      report.receiptSamples.push(sample.elapsed);
      // The 200-Bot host may still be starting its work queue. This wait
      // follows the independently timed, five-second-bounded receipt above.
      await page.locator('.bot-thread').getByText('RC scripted reply: ' + text, { exact: true })
        .waitFor(fixture.scale.bots === 200 ? { timeout: 120000 } : {});
    }
    const visibleReceived = metric('received', report.receiptSamples);
    (report.metrics ??= {}).visibleReceived = visibleReceived;
    if (catalogPerfEnforced) {
      assert.equal(visibleReceived.pass, true, 'visible receipt p50 must stay below 300ms');
    } else {
      warnPerfAdvisory('visibleReceived', visibleReceived);
    }
    report.checks.push('five real UI sends, visible durable Received, scripted replies');
  }},
  { id: 'quick-chat-retirement', run: async () => {
    await checkRetiredQuickChat();
  }},
  { id: 'archive-paging', run: async () => {
    if (!inspectNativeWindow) await page.bringToFront();
    await selectBotByName(page, path.basename(archiveBot.path));
    // Wait for the archive's first page. Only a user gesture releases follow-latest.
    await page.locator('.bot-thread[aria-busy="false"] #bot-msg-rc-message-9999').waitFor();
    await wheelBotConversation(page, -30000);
    await scrollToBotMessage(page, page.locator('#bot-msg-rc-message-9900'));
    await page.locator('#bot-msg-rc-message-9900').waitFor();
    await page.locator('.bot-thread[aria-busy="false"]').waitFor();
    await tracePaging('initial older page');
    for (const older of [9850, 9800, 9750, 9700]) {
      await page.locator('.bot-thread').hover();
      await page.mouse.wheel(0, -30000);
      await tracePaging(`request ${older + 30}`);
      await scrollToBotMessage(page, page.locator(`#bot-msg-rc-message-${older + 30}`));
      await page.locator(`#bot-msg-rc-message-${older + 30}`).waitFor();
      await page.locator('.bot-thread[aria-busy="false"]').waitFor();
    }
    await page.getByRole('button', { name: '回到最新消息', exact: true }).click();
    await page.locator('#bot-msg-rc-message-9999').waitFor();
    report.checks.push('scrolling up loads older messages from a 10000-message conversation');
    await scrollToBotMessage(page, page.locator('#bot-msg-rc-message-9999'));
    const unloadedQuote = page.locator('#bot-msg-rc-message-9999 .bot-reply-source');
    assert.equal(await unloadedQuote.locator('.bot-reply-bar-label').textContent(), '引用');
    assert.equal((await unloadedQuote.getAttribute('aria-label')).includes('rc-message-9500'), false);
    await unloadedQuote.click();
    await page.locator('#bot-msg-rc-message-9500.is-anchored').waitFor();
    await until(() => page.locator('#bot-msg-rc-message-9500').evaluate(node => {
      const row = node.getBoundingClientRect(), thread = node.closest('.bot-thread').getBoundingClientRect();
      return row.top >= thread.top && row.bottom <= thread.bottom;
    }), Boolean);
    const located = page.locator('#bot-msg-rc-message-9500');
    assert.equal(await located.evaluate(node => getComputedStyle(node).outlineStyle), 'none');
    assert.equal(await located.evaluate(node => getComputedStyle(node).borderTopWidth), '0px');
    assert.equal(await located.evaluate(node => getComputedStyle(node).boxShadow), 'none');
    await located.screenshot({ path: path.join(root, 'message-located-no-frame.png'), animations: 'disabled' });
    await page.locator('#bot-msg-rc-message-9500.is-anchored').waitFor({ state: 'detached' });
    await tracePaging('quoted old message located inside viewport with temporary fill and no outline');
    await page.getByRole('button', { name: '回到最新消息', exact: true }).click();
    await page.locator('#bot-msg-rc-message-9999').waitFor();
    await scrollToBotMessage(page, page.locator('#bot-msg-rc-message-9999'));
    await page.locator('#bot-msg-rc-message-9999 .bot-reply-source').click();
    await page.locator('#bot-msg-rc-message-9500.is-anchored').waitFor();
    await page.getByRole('button', { name: '回到最新消息', exact: true }).click();
    await page.locator('#bot-msg-rc-message-9999').waitFor();
    report.checks.push('older reference loads across pages, locates without a frame, clears its highlight and supports a repeated jump');
  }},
  { id: 'reply-and-streaming', run: async () => {
    await selectBotByName(page, 'project-000');
    await checkBotShellReply({ app, page, until, report, captureDirectory: root, workspaceId: fixture.bots[0].workspaceId, openLiveBot });
    if (args.includes('--streaming')) {
      const streamBot = await openLiveBot();
      await checkNativeBotStreaming({ page, model, until, report, captureDirectory: root });
      await checkNativeBotRetry({ page, model, until, report, bot: streamBot, botName: streamBot.name, home, captureDirectory: root });
      await checkNativeBotStop({ page, model, until, report, bot: streamBot, botName: streamBot.name, home, captureDirectory: root });
    }
  }},
  { id: 'native-work-panel', enabled: workSurfaces, run: async () => {
    const workBot = await openLiveBot('Wave Five Work', { withReadme: true });
    await checkNativeBotWork({ page, model, until, report, bot: workBot, botName: workBot.name, home, captureDirectory: root });
    await checkBotWorkSurfaces({ page, until, report, captureDirectory: root, commandFile: workCommand });
    report.checks.push('real scrolling reaches the earlier work reply after streaming and manual retry');
  }},
  { id: 'task-surfaces', enabled: workSurfaces, run: async () => {
    if (l2Shard) await selectBotByName(page, 'project-000');
    await checkBotWindowMaterial({ page, until, report, captureDirectory: root });
    await checkBotTaskCancellation({ page, until, report, captureDirectory: root, commandFile: workCommand, openLiveBot });
    await checkBotTaskWorkspace({ page, until, report, captureDirectory: root, taskFixture,
      bot: fixture.bots[0], model: botModelFixtures[0], commandFile: workCommand });
    await checkBotTaskDetails({ page, until, report, captureDirectory: root, commandFile: workCommand, readTurns: () => readObserved('turns').length });
    await checkBotLifecycleGates({page,until,report,captureDirectory:root,commandFile:workCommand});
    await checkBotCoordination({page,until,report,captureDirectory:root,commandFile:workCommand});
    // The engine picker is available before first send. Keep the task checks'
    // existing locked conversation separate from the composer keyboard checks.
    await selectBotByName(page, 'project-001');
    await checkBotComposerLayout({ page, until, report, captureDirectory: root });
    await selectBotByName(page, 'project-000');
    await checkBotAccessPolicy({ page, until, report, captureDirectory: root, child: accessChild, bots: fixture.bots, commandFile: workCommand });
    await checkBotCompletionReview({ page, until, report, captureDirectory: root, commandFile: workCommand });
    await checkTypography();
  }},
  { id: 'history-motion', enabled: workSurfaces, run: async () => {
    await checkBotHistoryMotion({ page, until, report, captureDirectory: root, commandFile: workCommand,
      fixtureRows: historyFixtures, workspaceId: fixture.bots[0].workspaceId, home, openLiveBot });
  }},
  { id: 'shell-settings', run: async () => {
    if (workSurfaces) await selectBotByName(page, path.basename(fixture.bots[0].path));
    const classicStylesLoaded = () => page.evaluate(() => Array.from(document.styleSheets,
      sheet => sheet.href ?? '').some(href => /\/ClassicShellLayout-[^/]+\.css$/.test(href)));
    assert.equal(await classicStylesLoaded(), false, 'default Bot shell loads only shared and Bot styles');
    const captureShell = async (theme, filename) => {
      const original = await page.evaluate(theme => {
        const root = document.documentElement;
        const original = root.dataset.theme;
        root.dataset.theme = theme;
        return original;
      }, theme);
      try {
        await page.screenshot({ animations: 'disabled', path: path.join(artifactDirectory || root, filename) });
      } finally {
        await page.evaluate(original => {
          if (original) document.documentElement.dataset.theme = original;
          else delete document.documentElement.dataset.theme;
        }, original);
      }
    };
    await captureShell('light', 'bot-shell-paper-light.png');
    await captureShell('dark', 'bot-shell-obsidian-dark.png');
    if (workSurfaces) {
      // Updater locale and appearance writes advance the settings fingerprint.
      // Observe its Core policy generation before the drawer starts concurrent memory reads.
      report.shellSettingsMemoryReadiness = await until(
        () => page.evaluate(workspaceId => window.peerAgent.projectMemoryPolicy({ workspaceId }), fixture.bots[0].workspaceId),
        result => result.ok && result.policy.useMemory,
      );
    }
    await page.getByRole('button', { name: '机器人设置', exact: true }).click(); await page.locator(BOT_DETAIL_SURFACE).waitFor();
    assert.equal(await page.getByRole('tab', { name: '通用', exact: true }).getAttribute('aria-selected'), 'true');
    await page.screenshot({ path: path.join(root, 'bot-profile.png') });
    if (workSurfaces) await checkBotMemoryPolicy({ page, until, report, captureDirectory: artifactDirectory || root, home, bot: fixture.bots[0], nativeCore, open: true });
    await page.locator(BOT_DETAIL_CLOSE).click();
    report.checks.push('Bot settings opens configuration directly');
    await page.locator('.bot-settings-button').click();
    // The release packet (product-regression.mjs) captures through this mode: the connection
    // header flow must run here too, or the release gate never sees it.
    if (args.includes('--accessibility')) {
      await checkFallbackVisionLayout({ page, until, report, captureDirectory: root });
      await checkConnectionCustomHeaders({ page, until, report, captureDirectory: root, providersFile: path.join(home, 'llm-providers.json') });
    }
    assert.equal(await page.locator('.settings-nav').getByRole('button', { name: '开发者', exact: true }).count(), 0);
    assert.equal(await page.locator('.settings-nav').getByRole('button', { name: '已归档与历史', exact: true }).count(), 0);
    assert.equal(await page.getByRole('button', { name: '界面', exact: true }).count(), 0);
    await page.locator('.settings-nav').getByRole('button', { name: '设置', exact: true }).click();
    await page.locator('.bot-shell').waitFor();
    assert.equal(await classicStylesLoaded(), false);
    if (workSurfaces) await checkNativeClassicImage({ app, page, model, until, report, bot: fixture.bots[0], home });
    // Shell mount precedes its asynchronous visible-list projection after settings.
    // Keyboard checks must target the complete real rows, not the loading shell.
    // selectBotByName may have filtered the catalog, which survives settings.
    const search = page.locator('.bot-search');
    if (await search.isVisible()) {
      await search.fill('');
    }
    const expectedBots = fixture.scale.bots + liveBots.size;
    await until(() => page.locator('.bot-row').count(), count => count === expectedBots);
    assert.equal((await page.evaluate(() => window.peerAgent.projectAgentList())).items.length, expectedBots + 1);
    report.checks.push('bot shell returns with all persisted identities');
    if (args.includes('--accessibility')) await checkBotShellAccessibility({ page, app, until, report,
      captureDirectory: root, fixtureBot: fixture.bots[0], effortCommandFile: args.includes('--effort-stability') ? effortCommand : null });
  }},
  { id: 'user-receipt', enabled: args.includes('--work-surfaces'), run: async () => {
    await checkBotUserReceipt({ page, until, report, captureDirectory: root, home, bot: fixture.bots[0], commandFile: workCommand });
  }},
  { id: 'attention', enabled: workSurfaces, run: async () => {
    await checkBotAttention({ page, attentionNative, until, report, captureDirectory: root, home, bots: fixture.bots, openLiveBot });
  }},
  { id: 'diagnostics', enabled: args.includes('--diagnostics'), run: async () => {
    await checkBotShellDiagnostics({ page, app, report, exportFile: diagnosticsFile, fixture, liveBot, artifactDirectory });
  }},
];

async function runFullSuites() {
  ranFullSuites = true;
  let chunkOpen = tracing;
  for (const { id, enabled = true, run } of fullSuites) {
    if (!enabled || l2Shard && !mode.suites.includes(id)) continue;
    if (tracing) {
      if (chunkOpen) await app.context().tracing.stopChunk().catch(() => {});
      await app.context().tracing.startChunk({ title: id }).catch(() => {});
      chunkOpen = true;
    }
    console.log(`[bot-shell] ${id}`);
    await run();
    if (l2Shard) report.completedSuites.push(id);
  }
  if (l2Shard) assert.deepEqual(report.completedSuites, mode.suites);
}

async function runL1Smoke() {
  assert.equal(fixture.scale.bots, 5);
  assert.equal(model.requests.length, 0, 'idle bots must not start a model turn');
  await checkBotReplyWidths({ page, report, captureDirectory: artifactDirectory ?? root });
  await selectBotByName(page, 'project-000');
  await page.locator('#bot-msg-rc-message-15').waitFor();

  // The seeded history has no trustworthy engine provenance. Exercise the
  // first-send lock on a fresh thread and leave those legacy records readable.
  const streamBot = await openLiveBot();
  const composer = page.locator('.bot-composer textarea');
  await composer.fill(STREAM_INPUT);
  await composer.press('Enter');
  await until(() => model.streaming(STREAM_INPUT), Boolean);
  const live = page.locator('.bot-live-reply');
  const thinking = live.locator('.bot-reply-context[data-running="true"]');
  await thinking.waitFor();
  const widths = () => live.evaluate(node => ({
    column: node.getBoundingClientRect().width,
    status: node.querySelector('.bot-reply-context').getBoundingClientRect().width,
    paragraphs: [...node.querySelectorAll('.bot-reply-body')].map(body => body.getBoundingClientRect().width),
  }));
  const beforeText = await widths();
  assert.deepEqual(beforeText.paragraphs, []);
  assert.ok(beforeText.status < beforeText.column / 2, JSON.stringify(beforeText));
  const initialText = '好。';
  model.send(STREAM_INPUT, initialText);
  await live.getByText(initialText, { exact: true }).waitFor();
  const firstChunk = await widths();
  assert.ok(firstChunk.paragraphs[0] < 140, JSON.stringify(firstChunk));
  const continuation = FIRST_PARAGRAPH.repeat(5);
  model.send(STREAM_INPUT, continuation);
  await live.getByText(initialText + continuation, { exact: true }).waitFor();
  const expanded = await widths();
  assert.ok(Math.abs(expanded.paragraphs[0] - expanded.column) <= 2, JSON.stringify(expanded));
  report.botReplyStreamingWidths = { beforeText, firstChunk, expanded };
  model.send(STREAM_INPUT, '\n\n' + SECOND_PARAGRAPH);
  await live.getByText(SECOND_PARAGRAPH, { exact: true }).waitFor();
  model.finish(STREAM_INPUT);
  const reply = page.locator('.bot-thread article[data-kind="agent_reply"]').filter({ hasText: FIRST_PARAGRAPH });
  await reply.getByText(SECOND_PARAGRAPH, { exact: true }).waitFor();
  assert.equal(await reply.count(), 1);
  assert.equal(model.requests.filter(request => request.scenario === STREAM_INPUT).length, 1);
  const read = await page.evaluate(workspaceId => window.peerAgent.projectAgentReadConversation({
    workspaceId, view: 'interactions',
  }), streamBot.workspaceId);
  assert.equal(read.threadRuntime?.runtimeState, 'locked', JSON.stringify(read.threadRuntime));
  assert.equal(read.threadRuntime?.lockedRuntime?.instanceId, 'peer-builtin');

  const workspaceId = streamBot.workspaceId;
  const created = await page.evaluate(workspaceId => window.peerAgent.projectMatter({
    method: 'create', workspaceId, operationId: 'l1-matter-create',
    brief: { title: '核查历史任务完成情况', goal: '整理可核验的交付记录', doneMeans: '历史结果可追溯' },
  }), workspaceId);
  assert.equal(created.ok, true, JSON.stringify(created));
  const snapshot = await page.evaluate(async workspaceId => {
    const { items } = await window.peerAgent.projectAgentList();
    const { botId, logicalConversationId } = items.find(row => row.workspaceId === workspaceId);
    return window.peerAgent.projectAgentReadProjectionV1({ workspaceId, botId, logicalConversationId, locale: 'zh', limit: 100 });
  }, workspaceId);
  assert.equal(snapshot.logicalConversationId, read.conversationId);
  for (const key of ['items', 'attempts', 'rail', 'actions']) assert.ok(Array.isArray(snapshot[key]));
  assert.ok(snapshot.items.some(item => item.matterId === created.matterId));
  assert.doesNotMatch(JSON.stringify(snapshot), /peer · completed/i);
  await page.setViewportSize({ width: 760, height: 780 });
  await openWorkPanel(page);
  const panel = page.locator('.bot-work-panel[data-work-panel-wide="false"][aria-hidden="false"]');
  const projected = snapshot.items.find(item => item.matterId === created.matterId);
  assert.match(projected.display.zh, /核查历史任务完成情况/);
  const row = panel.locator(`[data-matter-row="${created.matterId}"]`);
  await row.filter({ hasText: '核查历史任务完成情况' }).waitFor();
  await row.locator('button[data-work-row]').first().click();
  await page.locator(`#matter-input-${created.matterId}`).waitFor();
  await page.locator('.matter-detail .matter-composer').waitFor();
  await page.locator('.bot-work-panel[data-matter-phase="detail"]').waitFor();
  await page.locator('.bot-work-panel .matter-ledger-bar').getByRole('button', { name: '关闭面板', exact: true }).click();
  await composer.waitFor();
  report.checks.push('five seeded Bots and the built-in Global Bot, one incremental Rust reply, compact work panel opens the real Matter and restores the Bot composer');
}

try {
  // Linux L2 runs offscreen under Xvfb with no physical GPU. Force CPU
  // software compositing and disable the GPU sandbox/watchdog strictly in this
  // Linux offscreen test harness so repeated viewport resizes and screenshots
  // never hit Chromium's `GPU process exited unexpectedly: exit_code=133` ->
  // `GPU process isn't usable. Goodbye.` fatal abort.
  const offscreenArgs = offscreen
    ? [
      '--disable-dev-shm-usage',
      '--disable-gpu',
      '--disable-gpu-compositing',
      '--disable-gpu-sandbox',
      '--disable-gpu-watchdog',
    ]
    : [];
  app = await launchElectronTest({ args: [...offscreenArgs, entry], env, cwd: isolation.launch.desktopDir, timeout: 30000 });
  child = app.process();
  handle = owned.register({ process: child, close: async () => {
    // A dirty draft's beforeunload can leave Electron's close handshake pending.
    // Bound it so the smoke still writes the failing assertion.
    await Promise.race([
      app.close(),
      new Promise(resolve => setTimeout(resolve, 8000)),
    ]);
    if (child.exitCode == null && child.signalCode == null) child.kill('SIGTERM');
  } });
  if (checkConsole) {
    const observeConsole = window => window.on('console', message => {
      if (message.type() === 'error') report.consoleErrors.push(message.text());
    });
    for (const window of app.windows()) observeConsole(window);
    app.on('window', observeConsole);
  }
  // Keep action snapshots for diagnostics without recording a continuous
  // screencast during UI latency measurements. Checks take their own screenshots.
  await app.context().tracing.start({ snapshots: true }); tracing = true;
  for (const stream of [app.process().stdout, app.process().stderr]) stream.on('data', data => { logs.push(String(data)); });
  page = await until(() => app.windows().find(window => window.url().includes('/dist/index.html') && !window.url().includes('window=')), Boolean, 120000);
  report.nativeDisplay = await until(() => readObserved('nativeDisplay'), Boolean);
  report.oversizedCiWindow = oversizedCiWindow;
  report.windowReadyMs = Date.now() - Date.parse(report.startedAt);
  page.setDefaultTimeout(15000);
  // Dirty drafts arm beforeunload. Playwright's default accept rejects with
  // "No dialog is showing" once Electron has already closed that dialog, and
  // the rejection is uncaught. Owning the dialog keeps the smoke process alive.
  page.on('dialog', dialog => {
    const closing = dialog.type() === 'beforeunload' ? dialog.accept() : dialog.dismiss();
    void closing.catch(() => {});
  });
  if (assertHidden || l1Smoke || replyDetailsAudit) {
    const observeErrors = window => window.on('pageerror', error => report.pageErrors.push(error.message));
    for (const window of app.windows()) observeErrors(window);
    app.on('window', observeErrors);
  } else {
    page.on('pageerror', error => report.pageErrors.push(error.message));
  }
  if (startupOnly) {
    await checkStartupSurface({ page, until, report, captureDirectory: root, commandFile: startupCommand });
  } else {
  // Cold recovery prepares 200 isolated stores, including their durable writer
  // fences. Keep this startup bound separate from interaction action timeouts.
  await page.locator('.bot-shell').waitFor({ timeout: 120000 });
  const hostStartup = await until(() => logs.join('').match(/^\[peer-core\] (?:bridge ready|startup failed).*$/m)?.[0], Boolean);
  assert.match(hostStartup, /botHost=active\(owned=[1-9]/, 'the isolated Electron must start the real owning Rust Bot Host');
  report.nativeHost = hostStartup;
  report.shellReadyMs = Date.now() - Date.parse(report.startedAt);
  if (!stopResumeOnly && !inspectNativeWindow && !accessibilityOnly && !focusedWorkSurfaces) await page.bringToFront();
  else if (stopResumeOnly && process.env.CI !== 'true') {
    assert.equal(await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows().some(win => win.isVisible() || win.isFocused())), false,
      'Stop evidence uses a hidden, unfocused Electron window');
  }
  report.initialWindowState = await page.evaluate(() => ({ hidden: document.hidden, focused: document.hasFocus() }));
  const nativeWindow = await app.browserWindow(page);
  report.initialNativeWindowState = await nativeWindow.evaluate(window => ({
    visible: window.isVisible(), focused: window.isFocused(),
  }));
  if (inspectNativeWindow) assert.deepEqual(report.initialNativeWindowState, { visible: false, focused: false });
  if (!adr152RendererAudit) {
    await page.evaluate(() => { globalThis.rcShellFrameCount = 0; const tick = () => { globalThis.rcShellFrameCount++; requestAnimationFrame(tick); }; requestAnimationFrame(tick); });
  }
  if (l1Smoke || adr152RendererAudit || mode.suites?.includes('catalog-scale')) {
    const ids = fixture.bots.map(bot => bot.workspaceId);
    const catalog = await until(() => page.evaluate(() => window.peerAgent.projectAgentList()), result =>
      result.ok && result.items?.length === ids.length + 1);
    const global = catalog.items.filter(bot => bot.profile?.kind === 'global');
    assert.equal(global.length, 1, 'the built-in Global Bot has its own workspace');
    ids.push(global[0].workspaceId);
    assert.deepEqual(catalog.items.map(bot => bot.workspaceId).sort(), ids.sort());
    await until(() => page.locator('[data-entry^="bot:"]').evaluateAll(rows => rows.map(row => row.dataset.entry.slice(4)).sort()),
      visible => JSON.stringify(visible) === JSON.stringify(ids));
  } else {
    await until(() => page.locator('.bot-row').count(), count => sharedUiOnly ? count >= fixture.scale.bots : count === fixture.scale.bots);
  }
  if (!memoryPolicyOnly && fixture.scale.memories > 0) {
    // Keep bootstrap isolated from the seeded memory corpus. Existing ordinary
    // memory projections use an applied Core receipt before their first read.
    const applyMemoryFixture = () => page.evaluate(async workspaceId => {
      const result = await window.peerAgent.projectMemoryPolicy({ workspaceId });
      const { settingsRevision, profileRevision } = result.policy;
      return window.peerAgent.projectMemorySetSwitches({
        workspaceId,
        expected: { settingsRevision, profileRevision },
        patch: { globalEnabled: true },
      });
    }, fixture.bots[0].workspaceId);
    report.memoryFixturePolicyAttempts = [];
    // First-run settings normalization may commit between the fixture's read
    // and write. Re-read the revisions on conflict and require an applied receipt.
    for (let attempt = 0; attempt < 3; attempt++) {
      const receipt = await applyMemoryFixture();
      report.memoryFixturePolicyAttempts.push(receipt.settingsCommit);
      report.memoryFixturePolicy = receipt;
      if (receipt.ok || receipt.settingsCommit !== 'conflict' && receipt.profileCommit !== 'conflict') break;
    }
    assert.equal(report.memoryFixturePolicy.ok, true);
    assert.equal(report.memoryFixturePolicy.effective.globalEnabled, true);
  }
  if (l1Smoke) {
    await runL1Smoke();
  } else if (replyTraceAudit) {
    await auditReplyTrace({ page, report, captureDirectory: artifactDirectory ?? root });
  } else if (workPanelAudit) {
    await selectBotByName(page, 'project-000');
    await auditWorkPanel({ page, app, report, directory: artifactDirectory, home, workspaceId: fixture.bots[0].workspaceId });
  } else if (accessibilityOnly) {
    await checkBotShellAccessibility({ page, app, until, report, captureDirectory: artifactDirectory || root,
      fixtureBot: fixture.bots[0], effortCommandFile: args.includes('--effort-stability') ? effortCommand : null });
  } else if (memoryPolicyOnly) {
    await selectBotByName(page, path.basename(fixture.bots[0].path));
    await checkBotMemoryPolicy({ page, until, report, captureDirectory: artifactDirectory || root, home, bot: fixture.bots[0], nativeCore });
  } else if (recoveryOnly) {
    await checkHistoryRecovery({ page, until, report, captureDirectory: root, bots: fixture.bots, histories: recoveryHistories, readTurns: () => readObserved('turns') });
  } else if (surfaceMotionOnly) {
    assert.ok(args.includes('--effort-stability'), '--surface-motion-only requires controlled save latency/failure');
    await checkSurfaceMotion({ page, fixture, until, report, captureDirectory: root,
      failNext: () => writeFileSync(effortCommand, JSON.stringify({ failNext: true })) });
  } else if (focusedQuickChat) {
    await checkRetiredQuickChat({ legacySettings: true });
  } else if (windowMaterialOnly) {
    // Exercise the non-vibrancy layout on macOS without claiming native Linux coverage.
    if (args.includes('--flat-window-material-only')) await page.evaluate(() => { document.documentElement.dataset.vibrancy = 'false'; });
    await page.locator('.bot-row').filter({ has: page.locator('.bot-row-name', { hasText: 'project-000' }) }).click();
    await page.locator('.bot-composer textarea').waitFor();
    await checkBotWindowMaterial({ page, until, report, captureDirectory: root });
  } else if (args.includes('--conversation-typography-only')) {
    await page.setViewportSize({ width: 1280, height: 860 });
    await page.locator('.bot-row').filter({ has: page.locator('.bot-row-name', { hasText: 'project-000' }) }).click();
    await page.locator('.bot-composer textarea').waitFor();
    await checkTypography();
  } else if (args.includes('--access-policy-only')) {
    await page.locator('.bot-row').filter({ has: page.locator('.bot-row-name', { hasText: 'project-000' }) }).click();
    await checkBotAccessPolicy({ page, until, report, captureDirectory: root, child: accessChild, bots: fixture.bots, commandFile: workCommand });
  } else if (args.includes('--image-permission-only')) {
    throw Error('The retained Bot image permission checks require the A-level native view_image migration. Use --native-classic-image-only for the current Classic authorization path.');
  } else if (diagnosticsOnly) {
    await selectBotByName(page, 'project-000');
    const composer = page.locator('.bot-composer textarea');
    await composer.fill(STREAM_INPUT);
    await composer.press('Enter');
    await until(() => model.streaming(STREAM_INPUT), Boolean);
    model.send(STREAM_INPUT, FIRST_PARAGRAPH);
    model.finish(STREAM_INPUT);
    await until(() => page.evaluate(() => window.peerAgent.projectAgentDiagnostics({ action: 'read' })),
      receipt => receipt.ok && receipt.report.bots.some(bot => bot.turns.some(turn => turn.outcome === 'done')));
    await checkBotShellDiagnostics({ page, app, report, exportFile: diagnosticsFile, fixture, artifactDirectory });
  } else if (sharedUiOnly) {
    await page.locator('.bot-settings-button').click();
    await checkSharedUiConventions({ page, app, report, captureDirectory: root, uiFixture });
  } else if (focusedTaskWorkspace) {
    await selectBotByName(page, 'project-000');
    await checkBotTaskWorkspace({ page, until, report, captureDirectory: artifactDirectory ?? root, taskFixture,
      bot: fixture.bots[0], model: botModelFixtures[0], commandFile: workCommand });
  } else if (args.includes('--task-detail-only')) {
    await page.locator('.bot-row').filter({ has: page.locator('.bot-row-name', { hasText: 'project-000' }) }).click();
    await page.locator('.bot-composer textarea').waitFor();
    await checkBotTaskDetails({ page, until, report, captureDirectory: root, commandFile: workCommand, readTurns: () => readObserved('turns').length });
  } else if (focusedWorkSurfaces) {
    await page.setViewportSize({ width: 1280, height: 860 });
    await page.locator('.bot-row').filter({ has: page.locator('.bot-row-name', { hasText: 'project-000' }) }).click();
    await page.locator('.bot-composer textarea').waitFor();
    await checkBotWorkSurfaces({ page, until, report, captureDirectory: root, commandFile: workCommand });
  } else if (focusedInterruptedQueue) {
    await page.setViewportSize({ width: 1280, height: 860 });
    await checkNativeBotInterruptedQueue({ page, model, until, report, bots: fixture.bots,
      home, captureDirectory: artifactDirectory ?? root });
  } else if (focusedNativeWork) {
    await checkNativeBotWork({ page, model, until, report, bot: fixture.bots[2], home, captureDirectory: root });
  } else if (focusedClassicImage) {
    await checkNativeClassicImage({ app, page, model, until, report, bot: fixture.bots[0], home });
  } else if (['--wake-retry-only', '--retry-retirement-only', '--yield-feedback-only'].some(flag => args.includes(flag))) {
    throw Error('The legacy TS continuation scenarios require native checkpoint recovery (ADR 97/111/133/138). Use --streaming-only for the current Rust manual retry.');
  } else if (args.includes('--stop-resume-only') || args.includes('--streaming-only')) {
    assert.ok(args.includes('--streaming'), 'focused streaming checks require --streaming');
    await page.setViewportSize({ width: 1280, height: 780 });
    await page.locator('.bot-row').filter({ has: page.locator('.bot-row-name', { hasText: 'project-000' }) }).click();
    if (args.includes('--streaming-only')) {
      await checkNativeBotStreaming({ page, model, until, report, captureDirectory: root });
      await checkNativeBotRetry({ page, model, until, report, bot: fixture.bots[0], home, captureDirectory: root });
    }
    await checkNativeBotStop({ page, model, until, report, bot: fixture.bots[0], home, captureDirectory: artifactDirectory ?? root });
  } else if (longHistoryRender) {
    assert.ok(args.includes('--streaming'), '--long-history-render-only requires --streaming');
    await page.setViewportSize({ width: 1280, height: 780 });
    await page.locator('.bot-row').filter({ has: page.locator('.bot-row-name', { hasText: 'project-000' }) }).click();
    await page.locator('.bot-composer textarea').waitFor();
    await checkLongHistoryRender({ page, until, report, model });
    if (adr152RendererAudit) {
      const { auditAdr152Renderer } = await import('./adr-152-renderer-audit.mjs');
      await auditAdr152Renderer({ app, page, report, directory: artifactDirectory, uiFixture,
        themes: adr152AuditTheme ? [adr152AuditTheme] : undefined });
    }
  } else if (args.includes('--message-colors-only')) {
    await page.locator('.bot-row').filter({ has: page.locator('.bot-row-name', { hasText: 'project-000' }) }).click();
    await page.locator('.bot-composer textarea').waitFor();
    await checkBotMessageColors({ page, until, report, captureDirectory: root });
  } else if (chatDetailsOnly) {
    await page.setViewportSize({ width: 1280, height: 860 });
    await page.locator('.bot-row').filter({ has: page.locator('.bot-row-name', { hasText: 'project-000' }) }).click();
    await page.locator('.bot-composer textarea').waitFor();
    await checkBotChatDetails({ page, app, until, report, captureDirectory: artifactDirectory ?? root,
      conversationFile: fixtureConversation, traceOnly: replyDetailsOnly });
  } else if (args.includes('--fallback-vision-only')) {
    await page.locator('.bot-settings-button').click();
    await checkFallbackVisionLayout({ page, until, report, captureDirectory: root });
    await checkConnectionCustomHeaders({ page, until, report, captureDirectory: root, providersFile: path.join(home, 'llm-providers.json') });
  } else if (updaterOnly) {
    await checkBotShellUpdater({ page, app, emitUpdaterEvent, until, report, home,
      captureDirectory: artifactDirectory ?? root, visualAudit: updaterVisualAudit });
  } else if (args.includes('--reply-receipt-only')) {
    await checkBotUserReceipt({ page, until, report, captureDirectory: root, home, bot: fixture.bots[0], commandFile: workCommand });
  } else if (focusedAttention) {
    await checkBotAttention({ page, attentionNative, until, report, captureDirectory: root, home, bots: fixture.bots, openLiveBot });
  } else if (focusedCancellation) {
    await page.locator('.bot-row').filter({ has: page.locator('.bot-row-name', { hasText: 'project-000' }) }).click();
    await page.locator('#bot-msg-rc-message-9999').waitFor();
    await checkBotTaskCancellation({ page, until, report, captureDirectory: root, commandFile: workCommand, openLiveBot });
  } else if (historyMotionOnly) {
    await page.locator('.bot-row').filter({ has: page.locator('.bot-row-name', { hasText: 'project-000' }) }).click();
    await page.locator('.bot-composer textarea').waitFor();
    await checkBotHistoryMotion({ page, until, report, captureDirectory: root, commandFile: workCommand,
      fixtureRows: historyFixtures, workspaceId: fixture.bots[0].workspaceId, home, openLiveBot });
  } else if (focusedReplyQuote) {
    await page.locator('.bot-row').filter({ has: page.locator('.bot-row-name', { hasText: 'project-000' }) }).click();
    await checkBotShellReply({ app, page, until, report, captureDirectory: root, workspaceId: fixture.bots[0].workspaceId, openLiveBot });
  } else if (args.includes('--selection-quote-only')) {
    const unexpectedDialog = dialog => {
      report.pageErrors.push(`Unexpected ${dialog.type()} dialog during selection quote: ${dialog.message()}`);
    };
    page.on('dialog', unexpectedDialog);
    try {
      await page.locator('.bot-row').filter({ has: page.locator('.bot-row-name', { hasText: 'project-000' }) }).click();
      await page.locator('.bot-composer textarea').waitFor();
      await checkBotSelectionQuote({ page, until, report, captureDirectory: root, workspaceId: fixture.bots[0].workspaceId });
    } finally {
      page.off('dialog', unexpectedDialog);
    }
  } else if (args.includes('--message-layout-only')) {
    await page.locator('.bot-row').filter({ has: page.locator('.bot-row-name', { hasText: 'project-000' }) }).click();
    await page.locator('.bot-composer textarea').waitFor();
    if(workSurfaces) await checkBotProgressiveLoading({page,until,report,captureDirectory:root,commandFile:workCommand});
  await checkBotMessageLayout({ page, until, report, captureDirectory: root, expectedText: longErrorText });
  } else if (args.includes('--verification-only')) {
    await page.locator('.bot-row').filter({has:page.locator('.bot-row-name',{hasText:'project-000'})}).click();
    await page.locator('.bot-composer textarea').waitFor();
    await checkBotVerification({page,until,report,captureDirectory:root,commandFile:workCommand});
  } else if (args.includes('--completion-review-only')) {
    await page.setViewportSize({ width: 1280, height: 860 });
    await page.locator('.bot-row').filter({has:page.locator('.bot-row-name',{hasText:'project-000'})}).click();
    await page.locator('.bot-composer textarea').waitFor();
    await checkBotCompletionReview({page,until,report,captureDirectory:root,commandFile:workCommand});
  } else if (args.includes('--lifecycle-only')) {
    await page.locator('.bot-row').filter({has:page.locator('.bot-row-name',{hasText:'project-000'})}).click();
    await page.locator('.bot-composer textarea').waitFor();
    await checkBotLifecycleGates({page,until,report,captureDirectory:root,commandFile:workCommand});
  } else if (args.includes('--agent-activity-only')) {
    await page.locator('.bot-row').filter({ has: page.locator('.bot-row-name', { hasText: 'project-000' }) }).click();
    await page.locator('.bot-composer textarea').waitFor();
    await checkBotAgentActivity({page, until, report, captureDirectory: root, commandFile: workCommand});
  } else if (args.includes('--composer-layout-only')) {
    await selectBotByName(page, 'project-001');
    await checkBotComposerLayout({ page, until, report, captureDirectory: root });
  } else if (args.includes('--model-switch-only')) {
    await checkModelSwitchOnly({ page, fixture, until, report, captureDirectory: root,
      failNext: () => writeFileSync(effortCommand, JSON.stringify({ failNext: true })) });
  } else {
    await runFullSuites();
  }
  // Legacy focused calls historically ran these optional follow-up checks too.
  if (mode.kind === 'legacy' && !ranFullSuites) {
    if (args.includes('--work-surfaces')) await checkBotUserReceipt({ page, until, report, captureDirectory: root, home, bot: fixture.bots[0], commandFile: workCommand });
    if (!focusedTaskWorkspace && !historyMotionOnly && !args.includes('--completion-review-only') && !args.includes('--verification-only') && !args.includes('--conversation-typography-only') && !args.includes('--reply-receipt-only') && !args.includes('--attention-only') && !args.includes('--agent-activity-only') && workSurfaces) await checkBotAttention({ page, attentionNative, until, report, captureDirectory: root, home, bots: fixture.bots, openLiveBot });
    if (args.includes('--diagnostics') && !diagnosticsOnly) await checkBotShellDiagnostics({ page, app, report, exportFile: diagnosticsFile, fixture, artifactDirectory });
  }
  if (inspectNativeWindow) {
    // The startup handle can be collected during a long hidden scenario. Read the live window,
    // and retry a collected evaluate so a long hidden run can still report visibility.
    let lastError;
    for (let attempt = 0; attempt < 3; attempt += 1) {
      try {
        const currentWindow = await app.browserWindow(page);
        report.finalNativeWindowState = await currentWindow.evaluate(window => ({
          visible: window.isVisible(), focused: window.isFocused(),
        }));
        lastError = undefined;
        break;
      } catch (error) {
        lastError = error;
        const text = String(error?.message ?? error);
        if (attempt === 2 || !text.includes('garbage collected')) throw error;
        await new Promise(resolve => setTimeout(resolve, 250));
      }
    }
    if (lastError) throw lastError;
    assert.deepEqual(report.finalNativeWindowState, { visible: false, focused: false });
  }
  }
  assert.deepEqual(report.pageErrors, []);
  if (checkConsole) assert.deepEqual(report.consoleErrors, []);
  assert.equal(logs.some(line => line.includes('ERR_PEER_DESKTOP_IPC_UNAUTHORIZED')), false, 'no window role may call a forbidden channel');
  assert.deepEqual(model.errors, [], 'controlled model service must complete without fixture errors');
  report.ok = true;
} catch (error) {
  report.error = error.stack; process.exitCode = 1;
  const bounded = (promise, ms = 10000) => Promise.race([promise, new Promise((_, reject) => setTimeout(() => reject(Error('diagnostic timeout')), ms))]);
  if (page) report.interactionAfter = await bounded(page.evaluate(() => ({ frames: globalThis.rcShellFrameCount, at: Date.now(), hidden: document.hidden, focused: document.hasFocus(), search: [...document.querySelectorAll('.bot-search')].map(node => ({ value: node.value, width: node.getBoundingClientRect().width, height: node.getBoundingClientRect().height, visibility: getComputedStyle(node).visibility, display: getComputedStyle(node).display })), composers: document.querySelectorAll('.bot-composer textarea').length }))).catch(() => null);
  if (page && app && !sharedUiOnly) await bounded(tracePaging('failure')).catch(() => {});
  if (page) await bounded(page.screenshot({ path: path.join(root, 'failure.png') })).catch(() => {});
  if (page && artifactDirectory) await bounded(page.screenshot({ path: path.join(artifactDirectory, 'bot-shell-failure.png') })).catch(() => {});
} finally {
  report.modelFixture = { requests: model.requests, errors: model.errors };
  model.close();
  if (tracing) {
    await Promise.race([
      app.context().tracing.stop({ path: path.join(artifactDirectory ?? root, 'bot-shell-trace.zip') }),
      new Promise(resolve => setTimeout(resolve, 15000)),
    ]).catch(() => {});
  }
  if (handle) report.ownedStop = await owned.stop({ handleId: handle, reason: 'owned' });
  if (l1Smoke && report.ok && (!report.ownedStop?.exited || child.exitCode !== 0 || report.pageErrors.length
      || logs.some(line => line.includes('ERR_PEER_DESKTOP_IPC_UNAUTHORIZED')))) {
    report.ok = false;
    report.error = 'Electron must exit normally without page or IPC authorization errors';
    process.exitCode = 1;
  }
  if (l2Shard) {
    report.focusedScenarios = [];
    for (const [flag, ...options] of mode.focused) {
      const name = flag.slice(2, -5);
      const output = path.join(artifactDirectory ?? root, 'focused', name, 'report.json');
      console.log(`[bot-shell] ${name}`);
      const result = spawnSync(process.execPath, [fileURLToPath(import.meta.url), flag, ...options, '--output', output], {
        env: { ...process.env, PEER_BOT_SHELL_L2_FOCUSED: '1', PEER_ENFORCE_CATALOG_PERF: catalogPerfEnforced ? '1' : '0' },
        stdio: 'inherit',
      });
      report.focusedScenarios.push({ name, output, status: result.status, signal: result.signal, error: result.error?.message });
      if (result.status !== 0) {
        report.ok = false;
        process.exitCode = 1;
      }
    }
  }
  report.finishedAt = new Date().toISOString();
  report.mainAuthorizationErrors = logs.filter(line => line.includes('ERR_PEER_DESKTOP_IPC_UNAUTHORIZED'));
  writeFileSync(path.join(root, 'main.log'), logs.join(''));
  if (!report.ok && artifactDirectory) writeFileSync(path.join(artifactDirectory, 'bot-shell-main.log'), logs.join(''));
  writeFileSync(path.join(root, 'report.json'), JSON.stringify(report, null, 2));
  if (outputFile) writeFileSync(outputFile, JSON.stringify(report, null, 2));
  console.log(JSON.stringify({ root, ...report }));
}
