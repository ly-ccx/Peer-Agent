import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import test from 'node:test';
import { openCraftFixture } from './craft-electron-fixture.mjs';

const SHOT_DIR = process.env.PEER_RC55_V2_SCREENSHOTS || null;
const RAW_ENUM_RE = /\b(effect_unknown|dirty_worktree|uncommitted_worktree_changes|conditional_fix|research_report|code_patch|git_worktree|reconcile_unknown|legacy_compat|verification_failed|no_code_changes|in_place)\b/;
const UNICODE_ICON_RE = /[\u{1F300}-\u{1FAFF}\u2600-\u27BF›‹×⋯↑✓○→⛶]/u;
const sha256 = buf => createHash('sha256').update(buf).digest('hex');

function installRc55VisualFixture() {
  const params = new URLSearchParams(location.search);
  const theme = params.get('theme') || 'light';
  const lang = params.get('lang') || 'zh-CN';
  localStorage.setItem('peer.projectAgent.botListWidth', '256');

  const settings = {
    appearance: { mode: theme, palette: 'default', windowMaterial: 'solid' },
    projectAgent: { shell: 'bots' },
  };
  const model = { id: 'm', label: 'GPT-5.4', available: true, groupId: 'openai', model: 'gpt-5.4', providerName: 'OpenAI' };
  const provider = { ...model, enabled: true, name: 'OpenAI', apiKeyConfigured: true, authMethod: 'api_key' };
  const at = n => new Date(Date.now() - (20 - n) * 60_000).toISOString();

  // Presentations (100% MatterPresentationV1)
  const pres58 = {
    phase: 'needs_user',
    tone: 'warn',
    badgeLabel: { zh: '待你拍板', en: 'Decision needed' },
    detailLine: { zh: '自动重试已达上限，等待你拍板下一步方向', en: 'Auto-retry cap reached; awaiting your decision' },
    attentionFlags: [],
    durationMs: 148_000,
    actions: [
      { actionId: 'rerun-58', kind: 'rerun_matter', label: { zh: '重新执行', en: 'Rerun' }, enabled: true, priority: 10 },
      { actionId: 'close-58', kind: 'close_matter', label: { zh: '标记已处理', en: 'Mark handled' }, enabled: true, priority: 20 },
    ],
  };
  const pres60 = {
    phase: 'needs_user',
    tone: 'warn',
    badgeLabel: { zh: '有未提交改动', en: 'Uncommitted changes' },
    detailLine: { zh: '托管工作树有 3 处未提交改动，请先查看差异或让执行助手补交提交。', en: 'Managed worktree has 3 uncommitted changes.' },
    attentionFlags: ['uncommitted_worktree_changes'],
    durationMs: 125_000,
    actions: [
      { actionId: 'inspect-60', kind: 'inspect_dirty_worktree', label: { zh: '查看未提交差异', en: 'Inspect uncommitted diff' }, enabled: true, priority: 10 },
      { actionId: 'merge-60', kind: 'merge_worktree', label: { zh: '合回分支', en: 'Merge branch' }, enabled: false, blockedReason: { zh: '有未提交改动', en: 'Dirty' }, priority: 15 },
      { actionId: 'commit-60', kind: 'ask_worker_commit', label: { zh: '让 Worker 补提交', en: 'Ask worker to commit' }, enabled: true, priority: 20 },
      { actionId: 'discard-60', kind: 'discard_worktree', label: { zh: '丢弃工作树', en: 'Discard worktree' }, enabled: true, priority: 30 },
    ],
  };
  const pres59 = {
    phase: 'done',
    tone: 'good',
    badgeLabel: { zh: '已完成', en: 'Done' },
    detailLine: { zh: '性能基线排查与日志轮转修复均已完成', en: 'Baseline audit and log rotation fix completed' },
    attentionFlags: [],
    durationMs: 64_000,
    actions: [
      { actionId: 'open-59', kind: 'open_detail', label: { zh: '查看详情', en: 'Details' }, enabled: true, priority: 40 },
    ],
  };
  const pres12 = {
    phase: 'effect_unknown',
    tone: 'warn',
    badgeLabel: { zh: '待对账', en: 'Needs reconciliation' },
    detailLine: { zh: '上次执行中途失联且未收到停止回执，已保留崩溃前 4 条命令记录，请核对后决定是否关闭。', en: 'Interrupted without stop receipt; 4 command logs preserved.' },
    attentionFlags: [],
    durationMs: 92_000,
    actions: [
      { actionId: 'rec-12', kind: 'reconcile_unknown', label: { zh: '核对执行效果', en: 'Reconcile effects' }, enabled: true, priority: 5 },
      { actionId: 'close-12', kind: 'close_matter', label: { zh: '核对并关闭', en: 'Reconcile & close' }, enabled: true, priority: 15 },
    ],
  };
  const pres11 = {
    phase: 'done',
    tone: 'neutral',
    badgeLabel: { zh: '已汇报 · 无新增提交', en: 'Reported · No new commits' },
    detailLine: { zh: '历史非 Git 任务已完成结论归档', en: 'Legacy non-Git task archived' },
    attentionFlags: [],
    durationMs: 41_000,
    actions: [],
  };

  // Report & Diff artifacts
  const report58Md = [
    '# 缓存失效重试上限诊断报告',
    '',
    '已完成 3 轮自动隔离重试并定位到根因：工作树构建缓存与锁文件在并发写入时产生版本漂移。',
    '',
    '## 关键发现',
    '- **根因**：`cacheLock.ts` 在异常退出后保留过期句柄，触发第 3 次自动重试上限熔断。',
    '- **安全影响**：所有修改均严格隔离在托管工作树 `work/matter-58`，主分支未受任何影响。',
    '- **建议动作**：选择上方推荐项继续在当前工作树清理锁文件并完成回归验证。',
  ].join('\n');

  const report59Md = [
    '# 日志轮转与磁盘配额治理总结',
    '',
    '已将本地日志归档周期由 30 天收敛为 7 天，并补齐单文件 20 MB 自动切分与单元测试。',
    '',
    '| 核验项 | 结论 | 覆盖范围 |',
    '| --- | --- | --- |',
    '| 日志切分阈值测试 | 通过 | `logger/rotation.test.ts` (14/14) |',
    '| 历史冷归档清理 | 通过 | 释放 1.8 GB 冗余日志 |',
    '| 零主分支污染 | 通过 | 纯净单次提交并已合回 |',
    '',
    '## 变更摘要',
    '1. 新增按体积与时间双触发的原子轮转写入器，避免进程重启丢尾行。',
    '2. 在启动自检阶段清理超过保留期的 `.gz` 归档文件并记录审计日志。',
    '3. 全套 L0 检查与单元测试全部通过，可直接交付使用。',
  ].join('\n');

  const diff60Json = JSON.stringify({
    diffStatus: 'ready',
    truncated: false,
    files: [
      {
        path: 'apps/desktop/renderer/src/cache/evictionPolicy.ts',
        status: 'M',
        insertions: 14,
        deletions: 4,
        patch: [
          '@@ -28,7 +28,17 @@ export function evictStaleEntries(index: CacheIndex)',
          ' const cutoff = Date.now() - MAX_IDLE_MS;',
          '-return index.entries.filter(item => item.updatedAt > cutoff);',
          '+const kept = index.entries.filter(item => item.pinned || item.updatedAt > cutoff);',
          '+return kept.slice(0, MAX_CACHE_ENTRIES);',
        ].join('\n'),
      },
      {
        path: 'apps/desktop/renderer/src/cache/evictionPolicy.test.ts',
        status: 'M',
        insertions: 22,
        deletions: 0,
        patch: [
          '@@ -12,4 +12,26 @@ test("evictStaleEntries keeps pinned entries")',
          '+assert.equal(kept.some(item => item.id === "pinned-1"), true);',
          '+assert.ok(kept.length <= MAX_CACHE_ENTRIES);',
        ].join('\n'),
      },
      {
        path: 'apps/desktop/renderer/src/cache/cacheMetrics.ts',
        status: 'A',
        insertions: 18,
        deletions: 0,
        patch: [
          '@@ -0,0 +1,18 @@',
          '+export function formatCacheFootprint(bytes: number): string {',
          '+  return `${(bytes / 1024).toFixed(1)} KB`;',
          '+}',
        ].join('\n'),
      },
    ],
  });

  const spec58Md = [
    '## 目标',
    '排查构建缓存锁在多次失败重试后的状态漂移，并在确认策略后补齐回归测试。',
    '',
    '## 约束',
    '- 严禁改动 Rust 后端或 SQLite Schema。',
    '- 所有变更先在隔离工作树验证后由主人确认。',
  ].join('\n');

  const gate58 = {
    gateId: 'gate-58',
    matterId: 'm58',
    workspaceId: 'dev',
    version: 1,
    expectedMatterVersion: 4,
    status: 'open',
    createdAt: at(14),
    updatedAt: at(14),
    contextMd: '自动重试已达到上限（3/3），已将定位报告写入下方正文，请拍板下一步策略。',
    questions: [{
      questionId: 'q-58',
      prompt: '确认接下来如何推进 #58 工作树修复？',
      allowFreeText: true,
      options: [
        { id: 'opt-clean', label: '清理过期锁文件并在当前工作树继续补测', recommended: true },
        { id: 'opt-fresh', label: '丢弃当前工作树并从主干重建执行环境' },
        { id: 'opt-hold', label: '暂缓自动执行，仅保留诊断报告供人工处理' },
      ],
    }],
  };

  // Matters
  const matter58 = {
    matterId: 'm58',
    number: 58,
    title: '排查构建缓存锁漂移并收敛重试策略',
    goal: '定位自动重试上限触发原因并在隔离工作树内完成修复与回归测试',
    doneMeans: [
      { id: 'c58-1', text: '定位缓存锁过期句柄触发点并写入诊断报告', status: 'met' },
      { id: 'c58-2', text: '补齐并发重试单元测试并验证零回归', status: 'open' },
      { id: 'c58-3', text: '确认工作树状态干净后交由主人合回', status: 'open' },
    ],
    status: 'in_progress',
    needsYou: true,
    revision: 4,
    briefRevision: 1,
    latestSeq: 6,
    cancelReason: null,
    cancelSettling: false,
    lastEffectiveChangeAt: at(14),
    origin: { kind: 'bot_chat' },
    originMessageId: 'u-1',
    deliveryContract: 'conditional_fix',
    workspaceBinding: 'git_worktree',
    deliveryHistory: [],
    openGate: gate58,
    attention: { needsAttention: true, reason: 'paused', summary: '已暂停自动续跑' },
    specArtifact: { kind: 'spec', relativePath: 'spec.md', sha256: 's58', bytes: spec58Md.length, version: 1, createdAt: at(1) },
    latestReportArtifact: { kind: 'report', relativePath: 'report.md', sha256: 'r58', bytes: report58Md.length, version: 3, createdAt: at(14) },
    presentation: pres58,
    evidenceFacts: { evidenceCaptured: true, toolCallCount: 11, deniedToolCount: 0, failedToolCount: 1 },
  };

  const matter60 = {
    matterId: 'm60',
    number: 60,
    title: '优化缓存淘汰策略与 pinned 条目保护',
    goal: '修复缓存淘汰误删 pinned 条目的边界条件',
    doneMeans: [
      { id: 'c60-1', text: 'pinned 条目永不被自动淘汰', status: 'met' },
      { id: 'c60-2', text: '补交工作树全部改动提交并通过测试', status: 'open' },
    ],
    status: 'in_progress',
    needsYou: true,
    revision: 3,
    briefRevision: 1,
    latestSeq: 5,
    cancelReason: null,
    cancelSettling: false,
    lastEffectiveChangeAt: at(15),
    origin: { kind: 'bot_chat' },
    originMessageId: 'u-1',
    deliveryContract: 'code_patch',
    workspaceBinding: 'git_worktree',
    deliveryHistory: [],
    specArtifact: { kind: 'spec', relativePath: 'spec.md', sha256: 's60', bytes: 180, version: 1, createdAt: at(8) },
    latestReportArtifact: { kind: 'report', relativePath: 'report.md', sha256: 'r60', bytes: 420, version: 1, createdAt: at(15) },
    latestDiffArtifact: { kind: 'diff', relativePath: 'diff.json', sha256: 'd60', bytes: diff60Json.length, version: 1, createdAt: at(15) },
    diffSummary: { filesChanged: 3, insertions: 54, deletions: 4 },
    worktreeFacts: {
      dirtyCount: 2,
      untrackedCount: 1,
      aheadCommits: 0,
      changedFiles: [
        'apps/desktop/renderer/src/cache/evictionPolicy.ts',
        'apps/desktop/renderer/src/cache/evictionPolicy.test.ts',
        'apps/desktop/renderer/src/cache/cacheMetrics.ts',
      ],
    },
    presentation: pres60,
    evidenceFacts: { evidenceCaptured: true, toolCallCount: 8, deniedToolCount: 0, failedToolCount: 0 },
  };

  const matter59 = {
    matterId: 'm59',
    number: 59,
    title: '治理本地日志轮转与磁盘配额上限',
    goal: '将日志保留期收敛至 7 天并增加单文件 20 MB 自动切分',
    doneMeans: [
      { id: 'c59-1', text: '日志切分与归档单测全绿', status: 'met' },
      { id: 'c59-2', text: '主聊汇报治理结果与指标对比', status: 'met' },
    ],
    status: 'delivered',
    needsYou: false,
    revision: 2,
    briefRevision: 1,
    latestSeq: 4,
    cancelReason: null,
    cancelSettling: false,
    lastEffectiveChangeAt: at(12),
    origin: { kind: 'bot_chat' },
    originMessageId: 'u-1',
    deliveryContract: 'code_patch',
    workspaceBinding: 'git_worktree',
    deliveryHistory: [],
    delivery: { summary: report59Md, deliveredAt: at(12), evidenceRefs: ['report.md'] },
    specArtifact: { kind: 'spec', relativePath: 'spec.md', sha256: 's59', bytes: 160, version: 1, createdAt: at(4) },
    latestReportArtifact: { kind: 'report', relativePath: 'report.md', sha256: 'r59', bytes: report59Md.length, version: 1, createdAt: at(12) },
    presentation: pres59,
    evidenceFacts: { evidenceCaptured: true, toolCallCount: 9, deniedToolCount: 0, failedToolCount: 0 },
  };

  const matter12 = {
    matterId: 'm12',
    number: 12,
    title: '迁移遗留待对账构建任务',
    goal: '核实中断前已运行的 4 条本地命令是否残留文件副作用',
    doneMeans: [
      { id: 'c12-1', text: '确认本地目录无残留临时变更后安全结案', status: 'open' },
    ],
    status: 'in_progress',
    needsYou: true,
    revision: 2,
    briefRevision: 1,
    latestSeq: 3,
    cancelReason: null,
    cancelSettling: false,
    lastEffectiveChangeAt: at(10),
    origin: { kind: 'bot_chat' },
    originMessageId: 'u-1',
    deliveryContract: 'code_patch',
    workspaceBinding: 'git_worktree',
    deliveryHistory: [],
    attention: { needsAttention: true, reason: 'unknown_stop', summary: '尚未确认执行者已停止' },
    presentation: pres12,
    evidenceFacts: { evidenceCaptured: true, toolCallCount: 4, deniedToolCount: 0, failedToolCount: 0 },
  };

  const matter11 = {
    matterId: 'm11',
    number: 11,
    title: '旧版无规格历史环境巡检',
    goal: '迁移自旧版的非 Git 历史任务，无 spec.md 与 report.md，完整记录保存在时间轴中。',
    doneMeans: [
      { id: 'c11-1', text: '梳理旧版巡检记录并确认无遗留待办', status: 'met' },
    ],
    status: 'delivered',
    needsYou: false,
    legacyCompat: true,
    revision: 1,
    briefRevision: 1,
    latestSeq: 3,
    cancelReason: null,
    cancelSettling: false,
    lastEffectiveChangeAt: at(6),
    origin: { kind: 'bot_chat' },
    originMessageId: 'u-1',
    deliveryContract: 'research_report',
    workspaceBinding: 'in_place',
    deliveryHistory: [],
    presentation: pres11,
  };

  const runsByMatter = {
    m58: [
      {
        sessionId: 'sess-58-3', followUpEpoch: 2, role: 'worker', state: 'settled', hostStatus: 'result_ready',
        reportPath: 'report.md',
        finalizationState: { kind: 'completed', attempts: 1, replyMessageId: 'reply-59', summary: '旧收尾摘要不应在 P1 拍板态叠卡' },
        runtimeIdentity: { runRuntimeKind: 'peer', runtimeInstanceId: 'peer' },
        git: { repo: 'Peer-Agent', baseBranch: 'PeerAgent/rc-55-train', baseSha: '1d1fd49c', taskBranch: 'work/matter-58', isolation: 'worktree' },
      },
      {
        sessionId: 'sess-58-2', followUpEpoch: 1, role: 'worker', state: 'settled', hostStatus: 'failed',
        runtimeIdentity: { runRuntimeKind: 'peer', runtimeInstanceId: 'peer' },
      },
      {
        sessionId: 'sess-58-1', followUpEpoch: 0, role: 'worker', state: 'settled', hostStatus: 'failed',
        runtimeIdentity: { runRuntimeKind: 'peer', runtimeInstanceId: 'peer' },
      },
    ],
    m60: [
      {
        sessionId: 'sess-60', followUpEpoch: 0, role: 'worker', state: 'settled', hostStatus: 'result_ready',
        reportPath: 'report.md',
        runtimeIdentity: { runRuntimeKind: 'peer', runtimeInstanceId: 'peer' },
        git: { repo: 'Peer-Agent', baseBranch: 'PeerAgent/rc-55-train', baseSha: '1d1fd49c', taskBranch: 'work/matter-60', isolation: 'worktree' },
      },
    ],
    m59: [
      {
        sessionId: 'sess-59', followUpEpoch: 0, role: 'worker', state: 'settled', hostStatus: 'result_ready',
        reportPath: 'report.md',
        finalizationState: { kind: 'completed', attempts: 1, replyMessageId: 'reply-59', summary: '日志轮转与磁盘配额治理已全部完成并汇报。' },
        runtimeIdentity: { runRuntimeKind: 'peer', runtimeInstanceId: 'peer' },
        git: { repo: 'Peer-Agent', baseBranch: 'PeerAgent/rc-55-train', baseSha: '1d1fd49c', taskBranch: 'work/matter-59', isolation: 'worktree' },
      },
    ],
    m12: [
      {
        sessionId: 'sess-12', followUpEpoch: 0, role: 'worker', state: 'effect_unknown', hostStatus: 'interrupted',
        runtimeIdentity: { runRuntimeKind: 'peer', runtimeInstanceId: 'peer' },
        git: { repo: 'Peer-Agent', baseBranch: 'PeerAgent/rc-55-train', baseSha: '1d1fd49c', taskBranch: 'work/matter-12', isolation: 'worktree' },
      },
    ],
    m11: [],
  };

  const activitiesByMatter = {
    m58: [
      { activityId: 'a58-1', seq: 1, kind: 'created', actorKind: 'user', body: '建立任务书：排查构建缓存锁漂移', payload: {}, createdAt: at(1) },
      { activityId: 'a58-2', seq: 2, kind: 'comment', actorKind: 'worker', body: '已定位 cacheLock.ts 残留句柄并生成诊断报告', payload: {}, createdAt: at(13) },
      { activityId: 'a58-3', seq: 3, kind: 'decision_asked', actorKind: 'main_bot', body: '自动重试达上限，请确认下一步修复策略', payload: { gateId: 'gate-58' }, createdAt: at(14) },
    ],
    m60: [
      { activityId: 'a60-1', seq: 1, kind: 'created', actorKind: 'user', body: '建立任务书：修复缓存淘汰误删 pinned 条目', payload: {}, createdAt: at(8) },
      { activityId: 'a60-2', seq: 2, kind: 'comment', actorKind: 'worker', body: '已完成 3 个文件修改，工作树待补交提交', payload: {}, createdAt: at(15) },
    ],
    m59: [
      { activityId: 'a59-1', seq: 1, kind: 'created', actorKind: 'user', body: '建立任务书：治理本地日志轮转与磁盘配额', payload: {}, createdAt: at(4) },
      { activityId: 'a59-2', seq: 2, kind: 'delivered', actorKind: 'main_bot', body: '全部单测通过，结论已同步汇报至主聊', payload: {}, createdAt: at(12) },
    ],
    m12: [
      { activityId: 'a12-1', seq: 1, kind: 'created', actorKind: 'user', body: '迁移旧版构建任务并保留中断前命令记录', payload: {}, createdAt: at(9) },
      { activityId: 'a12-2', seq: 2, kind: 'comment', actorKind: 'host', body: '执行中途连接中断，等待人工核对本地目录影响', payload: {}, createdAt: at(10) },
    ],
    m11: [
      { activityId: 'a11-1', seq: 1, kind: 'created', actorKind: 'user', body: '创建旧版历史环境巡检任务（无独立 spec.md）', payload: {}, createdAt: at(3) },
      { activityId: 'a11-2', seq: 2, kind: 'comment', actorKind: 'main_bot', body: '已完成环境变量与日志目录只读核查，无异常堆积。', payload: {}, createdAt: at(5) },
      { activityId: 'a11-3', seq: 3, kind: 'delivered', actorKind: 'main_bot', body: '结论已归档至时间轴，后续可直接引用到主聊继续推进。', payload: {}, createdAt: at(6) },
    ],
  };

  const mattersById = { m58: matter58, m60: matter60, m59: matter59, m12: matter12, m11: matter11 };

  const profile = {
    workspaceId: 'dev',
    displayName: '大皮',
    kind: 'project',
    agentConversationId: 'thread',
    activeConversationId: 'thread',
    avatar: { kind: 'generated', shape: 'star', color: 'teal', variant: 0, neck: 'none' },
    modelPolicy: { overrides: { project_agent: { mode: 'fixed', modelProviderId: model.id } } },
  };
  const item = {
    workspaceId: 'dev',
    botId: 'bot',
    logicalConversationId: 'L',
    profile,
    state: { running: 0, needsYou: 3, unread: 0 },
    activeSessions: [],
    preview: '已完成 #59 日志轮转治理，#58 与 #60 正在等你确认。',
    lastActiveAt: at(15),
  };

  const messages = [
    {
      id: 'u-1',
      inputId: 'in-1',
      role: 'user',
      kind: 'user_input',
      createdAt: at(1),
      content: '请帮我跟进这几项 rc.55 任务书，有需要拍板或核对的地方直接在右侧任务书里整理清楚。',
    },
    {
      id: 'reply-59',
      role: 'assistant',
      kind: 'agent_reply',
      createdAt: at(12),
      replyTo: ['u-1'],
      content: '已完成 **#59 治理本地日志轮转与磁盘配额上限**，单测 14/14 全部通过并释放 1.8 GB 历史日志。\n\n另外 **#58** 触发自动重试上限需你拍板，**#60** 有 3 处未提交改动，**#12** 需人工对账，均可直接在右侧工作现场逐项处理。',
      meta: { modelLabel: 'GPT-5.4', matterId: 'm59' },
    },
  ];

  const artifacts = {
    'm58:report.md': report58Md,
    'm58:spec.md': spec58Md,
    'm59:report.md': report59Md,
    'm60:report.md': '# 缓存淘汰策略修复说明\n\n已修复 pinned 条目在容量回收时被误删的问题，详见改动页签。',
    'm60:diff.json': diff60Json,
  };

  const subscribe = () => () => {};
  const unavailable = async () => ({ ok: false, items: [], conversations: [], workspaces: [] });

  window.peerAgent = new Proxy({
    initialSettings: settings,
    updaterGetStatus: async () => ({ currentVersion: '0.1.0-rc.55', status: 'idle' }),
    getBootstrap: async () => ({
      availableLocales: ['zh-CN', 'en-US'],
      capabilities: [],
      projects: [],
      llmProviders: [provider],
      session: { sessionId: 'fixture', status: 'local_ready', accessLevel: 'full_access', locale: lang },
    }),
    getSettings: async () => settings,
    getShortcutStatus: async () => null,
    workspaceList: async () => ({ workspaces: [], activeWorkspace: null }),
    conversationsList: async () => ({ items: [], nextCursor: null, hasMore: false }),
    chatStreamListActive: async () => ({ conversationIds: [], streams: [] }),
    projectAgentList: async () => ({ ok: true, items: [item] }),
    projectAgentGlobalPreferencesGet: async () => ({ ok: true, visible: false, pinned: false, revision: 'fixture' }),
    projectAgentWorkspaceRequest: async () => ({ ok: true, items: [], states: [], snapshots: [] }),
    projectAgentBotTeamsGet: async () => ({ ok: true, groups: [], teams: [], revision: 1 }),
    projectAgentGet: async () => ({
      ok: true,
      profile,
      item,
      path: '/fixture/peer-dev',
      pathExists: true,
      modelOptions: [model],
      modelViews: { project_agent: { eligibleModelIds: ['m'], resolution: { ok: true, selection: { modelProviderId: 'm' } } } },
    }),
    projectAgentGitOverview: async () => ({
      ok: true,
      mode: 'single',
      repos: [{ repoKey: '.', name: 'Peer-Agent', defaultRef: 'origin/PeerAgent/rc-55-train' }],
      defaultBases: {},
    }),
    projectAgentReadAccessPolicy: async () => ({
      ok: true,
      policy: { workspaceId: 'dev', conversationId: 'thread', revision: 1, accessLevel: 'full_local' },
    }),
    projectAgentReadInputDraft: async () => ({ ok: true, snapshot: { revision: 0, draft: { text: '', attachments: [] }, pending: [] } }),
    projectAgentListPendingInputs: async () => ({ ok: true, items: [] }),
    projectAgentListObligationGrants: async () => ({ ok: true, grants: [] }),
    projectAgentListSessions: async () => ({ ok: true, sessions: [] }),
    projectAgentListApprovals: async () => ({ ok: true, directCards: [], approvals: [] }),
    projectAgentListAttention: async () => ({ ok: true, items: [] }),
    projectMatter: async ({ method, matterId, relativePath, gateId }) => {
      if (method === 'list') {
        return {
          ok: true,
          needsYou: [matter58, matter60, matter12],
          active: [],
          delivered: [matter59, matter11],
          cancelled: [],
          activeCount: 3,
          cancelledCount: 0,
        };
      }
      if (method === 'events') return { ok: true, events: [], latestSeq: 0 };
      if (method === 'get_gate') {
        if (gateId === 'gate-58') return { ok: true, gate: gate58 };
        return { ok: false, code: 'GATE_NOT_FOUND' };
      }
      if (method === 'read_artifact') {
        const key = `${matterId}:${relativePath}`;
        const text = artifacts[key];
        if (typeof text !== 'string') return { ok: false, code: 'ARTIFACT_NOT_FOUND' };
        return {
          ok: true,
          relativePath,
          text,
          totalBytes: text.length,
          nextOffset: null,
          truncated: false,
          sha256: 'fixture-sha',
        };
      }
      const m = mattersById[matterId] || matter58;
      return {
        ok: true,
        matter: m,
        runs: runsByMatter[m.matterId] || [],
        activities: activitiesByMatter[m.matterId] || [],
        nextActivitySeq: null,
        nextRunOffset: null,
      };
    },
    projectAgentReadConversation: async () => ({
      ok: true,
      messages,
      activity: null,
      nextCursor: null,
      cards: [],
      pendingInputs: [],
      threadRuntime: { runtimeState: 'locked', lockedRuntime: { kind: 'peer', instanceId: 'peer-builtin' }, conversationId: 'thread' },
    }),
    projectAgentReadProjectionV1: async () => ({
      schemaVersion: 1,
      generation: 4,
      snapshotSeq: 22,
      logicalConversationId: 'L',
      segmentNo: 1,
      sourceWatermarks: {},
      items: [
        {
          matterId: 'm58', number: 58, briefRevision: 1, resultId: 'res-58', version: 4, executionOutcome: 'completed',
          verification: { status: 'skipped', deliveryValidity: 'valid', l1: 'passed', l2: 'skipped', reasonCodes: [] },
          finalization: { status: 'completed', replyMessageId: 'reply-59', summary: '旧收尾摘要' },
          timeline: { status: 'acked', messageId: 'reply-59' },
          resourceAvailability: 'available',
          semanticCode: 'needs_you', display: { zh: '#58 排查构建缓存锁漂移', en: '#58 Cache lock audit' },
          presentation: pres58, actionIds: [],
        },
        {
          matterId: 'm60', number: 60, briefRevision: 1, resultId: 'res-60', version: 3, executionOutcome: 'completed',
          verification: { status: 'passed', deliveryValidity: 'valid', l1: 'passed', l2: 'skipped', reasonCodes: [] },
          finalization: { status: 'pending' }, timeline: { status: 'none' },
          resourceAvailability: 'available',
          semanticCode: 'needs_you', display: { zh: '#60 优化缓存淘汰策略', en: '#60 Cache eviction' },
          presentation: pres60, actionIds: [],
        },
        {
          matterId: 'm12', number: 12, briefRevision: 1, resultId: 'res-12', version: 2, executionOutcome: 'unknown',
          verification: { status: 'unknown', deliveryValidity: 'unknown', l1: 'unknown', l2: 'unknown', reasonCodes: [] },
          finalization: { status: 'unknown' }, timeline: { status: 'none' },
          resourceAvailability: 'available',
          semanticCode: 'effect_unknown', display: { zh: '#12 迁移遗留待对账构建任务', en: '#12 Reconcile build' },
          presentation: pres12, actionIds: [],
        },
        {
          matterId: 'm59', number: 59, briefRevision: 1, resultId: 'res-59', version: 2, executionOutcome: 'completed',
          verification: { status: 'passed', deliveryValidity: 'valid', l1: 'passed', l2: 'skipped', reasonCodes: [] },
          finalization: { status: 'completed', replyMessageId: 'reply-59', summary: '已完成日志轮转治理' },
          timeline: { status: 'acked', messageId: 'reply-59' },
          resourceAvailability: 'available',
          semanticCode: 'delivered', display: { zh: '#59 治理本地日志轮转', en: '#59 Log rotation' },
          presentation: pres59, actionIds: [],
        },
        {
          matterId: 'm11', number: 11, briefRevision: 1, resultId: 'res-11', version: 1, executionOutcome: 'completed',
          verification: { status: 'skipped', deliveryValidity: 'valid', l1: 'passed', l2: 'skipped', reasonCodes: [] },
          finalization: { status: 'no_reply' }, timeline: { status: 'none' },
          resourceAvailability: 'available',
          semanticCode: 'delivered', display: { zh: '#11 旧版无规格历史环境巡检', en: '#11 Legacy check' },
          presentation: pres11, actionIds: [],
        },
      ],
      attempts: [],
      rail: [],
      actions: [
        {
          actionId: 'act-58',
          kind: 'decision_gate',
          version: 4,
          priority: 1,
          enabled: true,
          target: 'm58',
          subject: { gateId: 'gate-58' },
          display: { zh: '拍板工作树修复策略', en: 'Decide next step' },
        },
      ],
      tombstones: [],
      resetRequired: false,
    }),
    llmListProviders: async () => [provider],
    botBus: { list: unavailable, onChange: subscribe },
  }, {
    get(target, key) {
      if (Reflect.has(target, key)) return Reflect.get(target, key);
      if (['resourceEdits', 'resourcePresentation', 'interactiveResults'].includes(key)) return undefined;
      return String(key).startsWith('on') ? subscribe : unavailable;
    },
  });
}

function collectDetailMetrics() {
  const detail = document.querySelector('main.matter-detail');
  const scroll = document.querySelector('.matter-detail-scroll');
  const body = document.querySelector('.matter-detail-body');
  const bar = document.querySelector('.matter-ledger-bar');
  const tools = bar ? [...bar.querySelectorAll('.matter-ledger-tools > button')] : [];
  const focusSlot = detail?.querySelector('[data-matter-focus-slot]') ?? null;
  const tabs = [...document.querySelectorAll('[data-dossier-tab]')].map(el => ({
    id: el.getAttribute('data-dossier-tab'),
    label: el.textContent?.trim() || '',
    selected: el.getAttribute('aria-selected') === 'true',
  }));
  const primaryButtons = detail
    ? [...detail.querySelectorAll('.matter-btn-primary, .decision-gate-submit:not(:disabled)')].filter(el => el.offsetParent !== null)
    : [];
  const nestedOptionBorders = detail
    ? [...detail.querySelectorAll('.decision-gate-card[data-surface="detail"] *, .matter-focus-slot *')].filter(el => {
        const s = getComputedStyle(el);
        return parseFloat(s.borderTopWidth) > 0 || parseFloat(s.borderRightWidth) > 0 || parseFloat(s.borderBottomWidth) > 0 || parseFloat(s.borderLeftWidth) > 0;
      }).length
    : 0;
  const emptyBoxes = detail
    ? [...detail.querySelectorAll('section, article')].filter(el => {
        const r = el.getBoundingClientRect();
        return r.width > 40 && r.height > 40 && !(el.innerText || '').trim() && !el.querySelector('svg, img, input, textarea');
      }).length
    : 0;
  const detailText = detail?.innerText || '';
  const barText = bar?.innerText || '';
  const noteFooter = detail?.querySelector('.matter-v2-note-footer');
  const wideMain = detail?.querySelector('.matter-v2-wide-main');
  const wideSide = detail?.querySelector('.matter-v2-wide-side');
  return {
    dpr: window.devicePixelRatio,
    innerWidth: window.innerWidth,
    innerHeight: window.innerHeight,
    docHorizontalOverflow: Math.max(0, document.documentElement.scrollWidth - document.documentElement.clientWidth),
    detailHorizontalOverflow: scroll ? Math.max(0, scroll.scrollWidth - scroll.clientWidth) : 0,
    headerToolButtonCount: tools.length,
    headerHasArchiveText: barText.includes('历史归档'),
    focusSlotPriority: focusSlot?.getAttribute('data-priority') || null,
    focusSlotKind: focusSlot?.getAttribute('data-slot-kind') || null,
    focusSlotHeight: focusSlot ? Math.round(focusSlot.getBoundingClientRect().height) : 0,
    primaryButtonCount: primaryButtons.length,
    nestedOptionBorders,
    emptyBoxCount: emptyBoxes,
    hasFinalizationCard: Boolean(detail?.querySelector('.matter-finalization')),
    hasAttentionStrip: Boolean(detail?.querySelector('.matter-attention-strip')),
    hasCoverCancelButton: Boolean(detail?.querySelector('.matter-ledger-cancel')),
    hasCriteriaOnScreen: Boolean(detail?.querySelector('.matter-ledger-criteria')),
    hasDetailsPanelOnScreen: Boolean(detail?.querySelector('[data-matter-details]')),
    tabs,
    noteExpanded: noteFooter?.getAttribute('data-note-expanded') || null,
    noteFooterHeight: noteFooter ? Math.round(noteFooter.getBoundingClientRect().height) : 0,
    isWideLayout: Boolean(body?.classList.contains('is-wide')),
    wideColumnsSideBySide: Boolean(wideMain && wideSide && wideSide.getBoundingClientRect().left > wideMain.getBoundingClientRect().left + 100),
    detailText,
  };
}

test('RC.55 MatterDetailView Frost v2 three-zone single-focus-slot hidden Electron dual-theme visual verification', { timeout: 180_000 }, async t => {
  process.env.PEER_ELECTRON_SHOW_WINDOW = '0';
  process.env.PEER_ELECTRON_TEST_WINDOW = 'hidden';
  if (SHOT_DIR) await mkdir(SHOT_DIR, { recursive: true });

  const { app, page, open } = await openCraftFixture(
    t,
    "import './renderer/src/main.tsx';",
    installRc55VisualFixture,
    { width: 1440, height: 900, focusable: false, useContentSize: true },
  );

  const consoleErrors = [];
  const pageErrors = [];
  page.on('console', msg => { if (msg.type() === 'error') consoleErrors.push(msg.text()); });
  page.on('pageerror', err => pageErrors.push(err.message));

  await page.emulateMedia({ reducedMotion: 'reduce' });

  const receipt = {
    viewport: { width: 1440, height: 900, deviceScaleFactor: 2, pngSize: '2880x1800' },
    themes: {},
  };

  async function assertHidden() {
    const state = await app.evaluate(({ BrowserWindow }) => {
      const w = BrowserWindow.getAllWindows()[0];
      return { visible: w.isVisible(), focused: w.isFocused(), focusable: w.isFocusable() };
    });
    assert.deepEqual(state, { visible: false, focused: false, focusable: false }, 'Electron window MUST stay hidden and unfocused');
    return state;
  }

  async function settleAndCapture(filename) {
    await page.evaluate(async () => {
      await document.fonts.ready;
      await Promise.all(
        document.getAnimations()
          .filter(a => a.effect?.getComputedTiming().iterations !== Infinity)
          .map(a => a.finished.catch(() => {})),
      );
    });
    const metrics = await page.evaluate(collectDetailMetrics);
    const buf = await page.screenshot({ animations: 'disabled' });
    const pngWidth = buf.readUInt32BE(16);
    const pngHeight = buf.readUInt32BE(20);
    assert.deepEqual([pngWidth, pngHeight], [2880, 1800], `${filename}: expected 2880x1800 @2x PNG`);
    if (SHOT_DIR) {
      await writeFile(path.join(SHOT_DIR, filename), buf);
    }

    // Universal invariants across all 6 scenes
    assert.equal(metrics.docHorizontalOverflow, 0, `${filename}: doc horizontal overflow`);
    assert.equal(metrics.detailHorizontalOverflow, 0, `${filename}: detail horizontal overflow`);
    assert.equal(metrics.emptyBoxCount, 0, `${filename}: empty box count`);
    assert.equal(metrics.headerToolButtonCount, 3, `${filename}: Zone 0 strictly 3 icon buttons`);
    assert.equal(metrics.headerHasArchiveText, false, `${filename}: Zone 0 must omit standalone 历史归档 button`);
    assert.equal(metrics.hasFinalizationCard, false, `${filename}: must never mount legacy Finalization card`);
    assert.equal(metrics.hasAttentionStrip, false, `${filename}: must never mount separate attention strip`);
    assert.equal(metrics.hasCoverCancelButton, false, `${filename}: must never mount cover cancel gray block`);
    assert.equal(metrics.nestedOptionBorders, 0, `${filename}: zero nested borders inside focus slot`);
    assert.ok(metrics.primaryButtonCount <= 1, `${filename}: at most 1 solid primary CTA (got ${metrics.primaryButtonCount})`);
    assert.doesNotMatch(metrics.detailText, RAW_ENUM_RE, `${filename}: zero raw English enum leakage`);
    assert.doesNotMatch(metrics.detailText, UNICODE_ICON_RE, `${filename}: zero Unicode/Emoji stand-in icons`);

    return {
      file: filename,
      pngSize: [pngWidth, pngHeight],
      sha256: sha256(buf),
      metrics: {
        docHorizontalOverflow: metrics.docHorizontalOverflow,
        detailHorizontalOverflow: metrics.detailHorizontalOverflow,
        headerToolButtonCount: metrics.headerToolButtonCount,
        focusSlotPriority: metrics.focusSlotPriority,
        focusSlotKind: metrics.focusSlotKind,
        focusSlotHeight: metrics.focusSlotHeight,
        primaryButtonCount: metrics.primaryButtonCount,
        nestedOptionBorders: metrics.nestedOptionBorders,
        emptyBoxCount: metrics.emptyBoxCount,
        tabs: metrics.tabs,
        noteExpanded: metrics.noteExpanded,
        noteFooterHeight: metrics.noteFooterHeight,
        isWideLayout: metrics.isWideLayout,
        wideColumnsSideBySide: metrics.wideColumnsSideBySide,
      },
      detailText: metrics.detailText,
    };
  }

  async function openMatterFromPanel(matterId, number) {
    const backBtn = page.locator('.matter-ledger-bar nav button.matter-crumb-back');
    if (await backBtn.count() && await backBtn.isVisible()) {
      await backBtn.click();
      await page.locator('.bot-work-panel[data-matter-phase="overview"]').waitFor();
    }
    const archive = page.locator('.bot-work-panel-archive').first();
    if (await archive.count() && (await archive.getAttribute('open')) === null) {
      await archive.locator('> summary').click();
    }
    const row = page.locator(`.bot-work-panel [data-matter-row="${matterId}"]`).first();
    await row.waitFor();
    await row.click();
    await page.locator('.matter-ledger-bar nav').filter({ hasText: `#${number}` }).waitFor();
    await page.locator('main.matter-detail .matter-v2-cover').waitFor();
  }

  for (const [mode, theme] of [['light', 'paper'], ['dark', 'obsidian']]) {
    await open('rc55-v2', mode, 'zh-CN');
    await page.locator('.brand-startup-loader').waitFor({ state: 'detached' });
    await page.getByText('大皮', { exact: true }).first().evaluate(b => b.click());
    await page.locator('#bot-msg-reply-59').waitFor();

    const workPanel = page.locator('.bot-work-panel');
    if (await workPanel.getAttribute('aria-hidden') === 'true') {
      await page.locator('.bot-work-panel-toggle').first().click();
      await page.locator('.bot-work-panel[aria-hidden="false"]').waitFor();
    }
    await page.locator('.bot-work-panel [data-matter-row="m58"]').waitFor();
    await assertHidden();

    const scenes = {};

    // S1 · #58 Decision needed
    await openMatterFromPanel('m58', 58);
    await page.locator('[data-matter-focus-slot][data-priority="P1"][data-slot-kind="decision_gate"]').waitFor();
    await page.locator('[data-matter-report-doc]').waitFor();
    const s1 = await settleAndCapture(`s1-decision-${theme}.png`);
    assert.equal(s1.metrics.focusSlotPriority, 'P1');
    assert.equal(s1.metrics.focusSlotKind, 'decision_gate');
    assert.equal(s1.metrics.tabs.find(tab => tab.selected)?.id, 'report');
    assert.equal(s1.metrics.noteExpanded, 'false');
    assert.doesNotMatch(s1.detailText, /重新执行|主机器人已完成收尾|完成标准/);
    assert.match(s1.detailText, /缓存失效重试上限诊断报告/);
    scenes.s1Decision = s1.metrics;

    // Verify `···` overflow menu borderless items + Zone 4 expand & Esc collapse on #58
    await page.locator('.matter-ledger-tools button[aria-label="更多操作"]').click();
    const menuItems = page.locator('.matter-ledger-menu [role="menuitem"]');
    await menuItems.first().waitFor();
    const menuCheck = await menuItems.evaluateAll(nodes => ({
      count: nodes.length,
      labels: nodes.map(n => n.textContent?.trim()),
      borderedCount: nodes.filter(n => parseFloat(getComputedStyle(n).borderTopWidth) > 0).length,
    }));
    assert.equal(menuCheck.borderedCount, 0, `${theme}: overflow menu items must stay borderless`);
    assert.ok(menuCheck.labels.some(l => l?.includes('历史归档')), `${theme}: 历史归档 inside overflow menu`);
    assert.ok(menuCheck.labels.some(l => l?.includes('取消任务')), `${theme}: 取消任务 inside overflow menu`);
    await page.keyboard.press('Escape');
    await menuItems.first().waitFor({ state: 'detached' });

    await page.locator('[data-matter-note-trigger]').click();
    await page.locator('.matter-v2-note-footer[data-note-expanded="true"]').waitFor();
    await page.keyboard.press('Escape');
    await page.locator('.matter-v2-note-footer[data-note-expanded="false"]').waitFor();

    // S6 · Wide reading mode (expand button on #58)
    await page.locator('.matter-ledger-tools button[aria-label="展开宽屏阅读"]').click();
    await page.locator('.matter-detail-body.is-wide').waitFor();
    const s6 = await settleAndCapture(`s6-wide-reading-${theme}.png`);
    assert.equal(s6.metrics.isWideLayout, true);
    assert.equal(s6.metrics.wideColumnsSideBySide, true);
    assert.equal(s6.metrics.tabs.some(tab => tab.id === 'details'), false, `${theme}: wide mode must hide Details tab from left column`);
    assert.match(s6.detailText, /完成标准/);
    assert.match(s6.detailText, /缓存失效重试上限诊断报告/);
    scenes.s6WideReading = s6.metrics;
    // Collapse back to drawer mode
    await page.locator('.matter-ledger-tools button[aria-label="收起宽屏阅读"]').click();
    await page.locator('.matter-detail-body:not(.is-wide)').waitFor();

    // S2 · #60 Dirty worktree
    await openMatterFromPanel('m60', 60);
    await page.locator('[data-matter-focus-slot][data-priority="P3"][data-slot-kind="dirty_worktree"]').waitFor();
    await page.locator('[data-dossier-tab="diff"][aria-selected="true"]').waitFor();
    const s2 = await settleAndCapture(`s2-dirty-worktree-${theme}.png`);
    assert.equal(s2.metrics.focusSlotPriority, 'P3');
    assert.equal(s2.metrics.focusSlotKind, 'dirty_worktree');
    assert.equal(s2.metrics.primaryButtonCount, 1);
    assert.match(s2.detailText, /提交后可合回/);
    assert.doesNotMatch(s2.detailText, /合回分支|undefined|同帖追改/);
    assert.match(s2.detailText, /\+54 -4/);
    assert.match(s2.detailText, /evictionPolicy\.ts/);
    assert.match(s2.detailText, /MAX_CACHE_ENTRIES/);
    scenes.s2DirtyWorktree = s2.metrics;

    // S3 · #59 Clean done
    await openMatterFromPanel('m59', 59);
    await page.locator('[data-matter-focus-slot][data-priority="P4"][data-slot-kind="settled_strip"]').waitFor();
    await page.locator('[data-matter-report-doc]').waitFor();
    const s3 = await settleAndCapture(`s3-done-clean-${theme}.png`);
    assert.equal(s3.metrics.focusSlotPriority, 'P4');
    assert.equal(s3.metrics.focusSlotKind, 'settled_strip');
    assert.ok(s3.metrics.focusSlotHeight <= 44, `${theme}: P4 settled strip must be slim (got ${s3.metrics.focusSlotHeight}px)`);
    assert.equal(s3.metrics.primaryButtonCount, 0);
    assert.match(s3.detailText, /已完成并在主聊汇报结论/);
    assert.match(s3.detailText, /日志轮转与磁盘配额治理总结/);
    scenes.s3DoneClean = s3.metrics;

    // S4 · #12 Reconcile merged single card
    await openMatterFromPanel('m12', 12);
    await page.locator('[data-matter-focus-slot][data-priority="P1"][data-slot-kind="reconcile"]').waitFor();
    const s4 = await settleAndCapture(`s4-reconcile-before-${theme}.png`);
    assert.equal(s4.metrics.focusSlotPriority, 'P1');
    assert.equal(s4.metrics.focusSlotKind, 'reconcile');
    assert.equal(s4.metrics.primaryButtonCount, 1);
    assert.match(s4.detailText, /执行结果待对账/);
    assert.match(s4.detailText, /未确认原进程停止/);
    assert.doesNotMatch(s4.detailText, /尚未确认执行者已停止/);
    const detailLineCount = (s4.detailText.match(/上次执行中途失联且未收到停止回执/g) ?? []).length;
    assert.equal(detailLineCount, 1, `${theme}: reconcile detailLine must appear strictly once (got ${detailLineCount})`);
    scenes.s4Reconcile = s4.metrics;

    // S5 · #11 Legacy no-spec & no-report (no main-chat reply -> zero focus card, timeline directly under cover!)
    await openMatterFromPanel('m11', 11);
    await page.locator('[data-dossier-tab="timeline"][aria-selected="true"]').waitFor();
    const s5 = await settleAndCapture(`s5-legacy-nospec-${theme}.png`);
    assert.equal(s5.metrics.focusSlotKind, null, `${theme}: #11 with no main-chat reply must hide Zone 2 completely`);
    assert.deepEqual(s5.metrics.tabs.map(tab => tab.id), ['timeline', 'details']);
    assert.equal(s5.metrics.tabs.find(tab => tab.selected)?.id, 'timeline');
    assert.doesNotMatch(s5.detailText, /制品不可用|MATTER_UNAVAILABLE|未找到 spec\.md/);
    // Verify clicking Details reveals criteria & humanized run info cleanly
    await page.locator('[data-dossier-tab="details"]').click();
    await page.locator('[data-matter-details]').waitFor();
    const detailsText = await page.locator('[data-matter-details]').innerText();
    assert.match(detailsText, /完成标准/);
    assert.match(detailsText, /运行信息与外链/);
    assert.match(detailsText, /原地目录（非 Git）/);
    assert.doesNotMatch(detailsText, RAW_ENUM_RE);
    scenes.s5LegacyNoSpec = { ...s5.metrics, detailsVerified: true };

    receipt.themes[theme] = {
      hiddenAndUnfocused: true,
      overflowMenuVerified: menuCheck,
      scenes,
      screenshots: [s1, s2, s3, s4, s5, s6].map(entry => ({
        file: entry.file,
        sha256: entry.sha256,
        pngSize: entry.pngSize,
      })),
    };
  }

  assert.deepEqual(consoleErrors, [], `Console errors: ${consoleErrors.join('; ')}`);
  assert.deepEqual(pageErrors, [], `Page errors: ${pageErrors.join('; ')}`);
  receipt.consoleErrors = consoleErrors;
  receipt.pageErrors = pageErrors;

  if (SHOT_DIR) {
    await writeFile(
      path.join(SHOT_DIR, 'rc55-matter-detail-v2-receipt.json'),
      JSON.stringify(receipt, null, 2) + '\n',
    );
  }
});
