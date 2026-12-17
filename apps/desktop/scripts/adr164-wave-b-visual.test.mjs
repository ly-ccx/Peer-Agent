import assert from 'node:assert/strict';
import { mkdir, stat } from 'node:fs/promises';
import path from 'node:path';
import test from 'node:test';
import { openCraftFixture } from './craft-electron-fixture.mjs';

const SHOT_DIR = process.env.PEER_WAVE_B_SCREENSHOTS || null;

function installWaveBParityFixture() {
  const params = new URLSearchParams(location.search);
  const theme = params.get('theme') || 'light';
  const lang = params.get('lang') || 'zh-CN';
  localStorage.setItem('peer.projectAgent.botListWidth', '264');
  const settings = {
    appearance: { mode: theme, windowMaterial: 'solid' },
    projectAgent: { shell: 'bots' },
  };
  const model = { id: 'm', label: 'GPT-5.4', available: true, groupId: 'openai', model: 'gpt-5.4', providerName: 'OpenAI' };
  const provider = { ...model, enabled: true, name: 'OpenAI', apiKeyConfigured: true, authMethod: 'api_key' };
  const at = n => new Date(Date.now() - (12 - n) * 60_000).toISOString();

  const pres58 = {
    phase: 'done',
    tone: 'neutral',
    badgeLabel: { zh: '已汇报 · 无新增提交', en: 'Reported · No new commits' },
    detailLine: { zh: '工作树无新增提交', en: 'No new commits in worktree' },
    attentionFlags: [],
    durationMs: 42_000,
    actions: [
      { actionId: 'open-58', kind: 'open_detail', label: { zh: '查看详情', en: 'Details' }, enabled: true, priority: 40 },
      { actionId: 'close-58', kind: 'close_matter', label: { zh: '关闭任务书', en: 'Close matter' }, enabled: true, priority: 60 },
    ],
  };
  const pres59 = {
    phase: 'done',
    tone: 'good',
    badgeLabel: { zh: '已完成', en: 'Done' },
    detailLine: { zh: '非 Git 本地清理与迁移脚本均已完成', en: 'Local cleanup and script migration completed' },
    attentionFlags: [],
    durationMs: 35_000,
    actions: [
      { actionId: 'open-59', kind: 'open_detail', label: { zh: '查看详情', en: 'Details' }, enabled: true, priority: 40 },
    ],
  };
  const pres60 = {
    phase: 'needs_user',
    tone: 'warn',
    badgeLabel: { zh: '有未提交改动', en: 'Uncommitted changes' },
    detailLine: { zh: '工作树有 2 处未提交改动，暂不能合回', en: 'Worktree has 2 uncommitted changes; cannot merge yet' },
    attentionFlags: ['uncommitted_worktree_changes'],
    durationMs: 125_000,
    actions: [
      { actionId: 'inspect-60', kind: 'inspect_dirty_worktree', label: { zh: '查看未提交差异', en: 'Inspect uncommitted diff' }, enabled: true, priority: 10 },
      { actionId: 'commit-60', kind: 'ask_worker_commit', label: { zh: '让 Worker 补提交', en: 'Ask worker to commit' }, enabled: true, priority: 15 },
      { actionId: 'discard-60', kind: 'discard_worktree', label: { zh: '丢弃工作树', en: 'Discard worktree' }, enabled: true, priority: 25 },
      {
        actionId: 'merge-60',
        kind: 'merge_worktree',
        label: { zh: '合回分支', en: 'Merge branch' },
        enabled: false,
        blockedReason: { zh: '工作树有 2 处未提交改动，暂不能合回', en: 'Worktree has 2 uncommitted changes; cannot merge yet' },
        priority: 20,
      },
    ],
  };
  const pres61 = {
    phase: 'done',
    tone: 'warn',
    badgeLabel: { zh: '部分已执行', en: 'Partially executed' },
    detailLine: { zh: '已执行 3 项，1 项审批被拒', en: 'Executed 3 items, 1 approval denied' },
    attentionFlags: ['partial_execution_with_denials'],
    durationMs: 18_500,
    actions: [
      { actionId: 'open-61', kind: 'open_detail', label: { zh: '查看详情', en: 'Details' }, enabled: true, priority: 40 },
    ],
  };

  const session58 = {
    sessionId: 'sess-58',
    matterId: 'm58',
    title: '检查日志归档与零提交核查',
    status: 'accepted',
    spawnedAt: at(1),
    startedAt: at(1),
    endedAt: at(2),
    updatedAt: at(2),
    followUp: { owner: 'none', inCurrentList: false, reason: 'accepted' },
    presentation: pres58,
    workspaceBinding: 'git_worktree',
  };
  const session59 = {
    sessionId: 'sess-59',
    matterId: 'm59',
    title: '磁盘缓存清理与脚本巡检',
    status: 'accepted',
    spawnedAt: at(3),
    startedAt: at(3),
    endedAt: at(4),
    updatedAt: at(4),
    followUp: { owner: 'none', inCurrentList: false, reason: 'accepted' },
    presentation: pres59,
    workspaceBinding: 'in_place',
  };
  const session60 = {
    sessionId: 'sess-60',
    matterId: 'm60',
    title: '修复缓存清理策略（脏工作树待提交）',
    status: 'waiting_user',
    spawnedAt: at(5),
    startedAt: at(5),
    endedAt: at(7),
    updatedAt: at(7),
    followUp: { owner: 'user', inCurrentList: true, reason: 'waiting_user' },
    presentation: pres60,
    workspaceBinding: 'git_worktree',
  };

  const matter58 = {
    matterId: 'm58',
    number: 58,
    title: '检查日志归档与零提交核查',
    goal: '核查日志目录是否存在异常堆积并确认无需改动代码',
    doneMeans: [{ id: 'c1', text: '给出日志归档核查结论', status: 'met' }],
    status: 'in_progress',
    needsYou: false,
    waitReason: null,
    cancelReason: null,
    cancelSettling: false,
    revision: 3,
    briefRevision: 1,
    lastEffectiveChangeAt: at(2),
    origin: { kind: 'bot_chat' },
    latestSeq: 5,
    deliveryHistory: [],
    workspaceBinding: 'git_worktree',
    presentation: pres58,
    evidenceFacts: {
      evidenceCaptured: true,
      toolCallCount: 3,
      failedToolCount: 0,
      deniedToolCount: 0,
      touchedPathCount: 0,
      commandSamples: [],
    },
    worktreeFacts: {
      baseCommit: '459068e5',
      headCommit: '459068e5',
      aheadCommits: 0,
      dirtyCount: 0,
      untrackedCount: 0,
      unfinishedGitOp: null,
      changedFiles: [],
      diffStat: { files: 0, insertions: 0, deletions: 0 },
    },
    attentionFlags: [],
    delivery: {
      summary: '已完成全部日志归档核查，托管工作树与基线一致（无新增代码提交），直接正常回报即可。',
    },
  };
  const matter59 = {
    matterId: 'm59',
    number: 59,
    title: '磁盘缓存清理与脚本巡检',
    goal: '清理过期构建缓存并整理磁盘空间报告',
    doneMeans: [{ id: 'c1', text: '释放构建缓存并记录清理明细', status: 'met' }],
    status: 'delivered',
    needsYou: false,
    waitReason: null,
    cancelReason: null,
    cancelSettling: false,
    revision: 4,
    briefRevision: 1,
    lastEffectiveChangeAt: at(4),
    origin: { kind: 'bot_chat' },
    latestSeq: 8,
    deliveryHistory: [],
    workspaceBinding: 'in_place',
    presentation: pres59,
    evidenceFacts: {
      evidenceCaptured: true,
      toolCallCount: 4,
      failedToolCount: 0,
      deniedToolCount: 0,
      touchedPathCount: 2,
      commandSamples: [],
    },
    attentionFlags: [],
    delivery: {
      summary: '### #59 磁盘清理完成\n\n已释放 **3.4 GB** 构建缓存，目标目录运行健康。',
    },
  };
  const matter60 = {
    matterId: 'm60',
    number: 60,
    title: '修复缓存清理策略',
    goal: '修复缓存过期判定并补充单元测试',
    doneMeans: [{ id: 'c1', text: '补齐边界修复并提交到任务分支', status: 'open' }],
    status: 'in_progress',
    needsYou: true,
    waitReason: null,
    cancelReason: null,
    cancelSettling: false,
    revision: 5,
    briefRevision: 1,
    lastEffectiveChangeAt: at(7),
    origin: { kind: 'bot_chat' },
    latestSeq: 12,
    deliveryHistory: [],
    workspaceBinding: 'git_worktree',
    presentation: pres60,
    evidenceFacts: {
      evidenceCaptured: true,
      toolCallCount: 5,
      failedToolCount: 0,
      deniedToolCount: 0,
      touchedPathCount: 2,
      commandSamples: [],
    },
    worktreeFacts: {
      baseCommit: '459068e5',
      headCommit: '459068e5',
      aheadCommits: 0,
      dirtyCount: 1,
      untrackedCount: 1,
      unfinishedGitOp: null,
      changedFiles: ['src/cache/policy.ts', 'src/cache/policy.test.ts'],
      diffStat: { files: 2, insertions: 48, deletions: 12 },
    },
    attentionFlags: ['uncommitted_worktree_changes'],
    specArtifact: { kind: 'spec', relativePath: 'spec.md', sha256: 'abc', bytes: 320, version: 1, createdAt: at(5) },
    latestReportArtifact: { kind: 'report', relativePath: 'runs/sess-60/report.md', sha256: 'def', bytes: 480, version: 1, createdAt: at(7) },
    diffSummary: { diffStatus: 'ready', filesChanged: 2, insertions: 48, deletions: 12, truncated: false },
  };
  const matter61 = {
    matterId: 'm61',
    number: 61,
    title: '运维脚本批量巡检',
    goal: '执行本机健康检查并记录受限命令',
    doneMeans: [{ id: 'c1', text: '汇总可执行项并记录被拒审批项', status: 'met' }],
    status: 'in_progress',
    needsYou: false,
    waitReason: null,
    cancelReason: null,
    cancelSettling: false,
    revision: 2,
    briefRevision: 1,
    lastEffectiveChangeAt: at(6),
    origin: { kind: 'bot_chat' },
    latestSeq: 4,
    deliveryHistory: [],
    workspaceBinding: 'in_place',
    presentation: pres61,
    evidenceFacts: {
      evidenceCaptured: true,
      toolCallCount: 4,
      failedToolCount: 0,
      deniedToolCount: 1,
      touchedPathCount: 0,
      commandSamples: [],
    },
    attentionFlags: ['partial_execution_with_denials'],
  };

  const mattersById = { m58: matter58, m59: matter59, m60: matter60, m61: matter61 };

  const profile = {
    workspaceId: 'dev',
    displayName: 'peer-dev',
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
    state: { running: 1, needsYou: 9, unread: 0 }, // deliberately stale legacy count 9; S8 badge MUST sync to projection count 1!
    activeSessions: [session60],
    preview: '正在实时查看内存占用…',
    lastActiveAt: at(11),
  };

  const reply59Content = [
    '### #59 磁盘清理与迁移汇报',
    '',
    '| 任务 | 状态 | 耗时 | 说明 |',
    '| --- | --- | --- | --- |',
    '| [#58 检查日志归档](matter:m58) | 已汇报 · 无新增提交 | 42s | 工作树干净，无多余红点 |',
    '| [#59 磁盘缓存清理](matter:m59) | 已完成 | 35s | 释放 3.4 GB 构建缓存 |',
    '| [#60 修复缓存清理策略](matter:m60) | 有未提交改动 | 2m 05s | 待补做 Git commit 后合回 |',
  ].join('\n');

  const messages = [
    {
      id: 'u-1',
      inputId: 'in-1',
      role: 'user',
      kind: 'user_input',
      createdAt: at(1),
      content: '帮我核查 #58 日志归档、做一下 #59 磁盘缓存清理，并同步 #60 缓存策略进展',
    },
    {
      id: 'reply-59',
      role: 'assistant',
      kind: 'agent_reply',
      createdAt: at(7),
      replyTo: ['u-1'],
      sources: ['sess-58', 'sess-59', 'sess-60'],
      content: reply59Content,
      meta: { modelLabel: 'GPT-5.4', matterId: 'm59' },
    },
    // Resolved question shell — MUST be pre-filtered (zero empty rounded box!).
    {
      id: 'resolved-empty-shell',
      role: 'assistant',
      kind: 'system_card',
      createdAt: at(8),
      content: '',
      cards: [{ cardId: 'q-done', kind: 'question', content: '已回答的问题', resolvedState: 'resolved', actions: [] }],
    },
    {
      id: 'u-2',
      inputId: 'in-2',
      role: 'user',
      kind: 'user_input',
      createdAt: at(10),
      content: '太好了，顺便帮我实时查一下本机当前的内存占用和剩余磁盘空间',
    },
    {
      id: 'reply-live',
      role: 'assistant',
      kind: 'agent_reply',
      createdAt: at(11),
      replyTo: ['u-2'],
      content: '正在采集本机内存压力与卷容量指标，稍候把结构化结果直接附在当前回复中…',
      meta: { modelLabel: 'GPT-5.4' },
    },
  ];

  const liveActivity = {
    status: 'running',
    phase: 'thinking',
    startedAt: at(11),
    updatedAt: at(11),
    replyMessageId: 'reply-live',
    inputId: 'in-2',
    summary: '正在读取本机内存与磁盘指标…',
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
      repos: [{ repoKey: '.', name: 'peer-dev', defaultRef: 'origin/main' }],
      defaultBases: {},
    }),
    projectAgentReadAccessPolicy: async () => ({
      ok: true,
      policy: { workspaceId: 'dev', conversationId: 'thread', revision: 1, accessLevel: 'full_local' },
    }),
    projectAgentReadInputDraft: async () => ({ ok: true, snapshot: { revision: 0, draft: { text: '', attachments: [] }, pending: [] } }),
    projectAgentListObligationGrants: async () => ({ ok: true, grants: [] }),
    projectAgentListSessions: async () => ({ ok: true, sessions: [session60, session59, session58] }),
    projectAgentListApprovals: async () => ({ ok: true, directCards: [], approvals: [] }),
    projectAgentListAttention: async () => ({ ok: true, items: [] }),
    projectMatter: async ({ method, matterId }) => {
      if (method === 'list') {
        return {
          ok: true,
          needsYou: [matter60],
          active: [matter58, matter61],
          delivered: [matter59],
          cancelled: [],
          activeCount: 3,
          cancelledCount: 0,
        };
      }
      if (method === 'events') return { ok: true, events: [], latestSeq: 0 };
      if (method === 'read_artifact') {
        const text = '### 交付摘要\n\n已修改 `src/cache/policy.ts` 并补充边界测试，等待补做 Git commit 后合回主分支。';
        return { ok: true, relativePath: 'runs/sess-60/report.md', text, totalBytes: text.length, nextOffset: null, truncated: false, sha256: 'def' };
      }
      const m = mattersById[matterId] || matter60;
      return {
        ok: true,
        matter: m,
        runs: [],
        activities: [
          {
            activityId: 'act-1',
            seq: 1,
            kind: 'created',
            actorKind: 'user',
            body: m.goal,
            payload: {},
            createdAt: at(5),
          },
        ],
        nextActivitySeq: null,
        nextRunOffset: null,
      };
    },
    projectAgentReadConversation: async () => ({
      ok: true,
      messages,
      activity: liveActivity,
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
          matterId: 'm58',
          number: 58,
          briefRevision: 1,
          resultId: 'res-58',
          version: 3,
          executionOutcome: 'completed',
          verification: { status: 'passed', deliveryValidity: 'valid', l1: 'passed', l2: 'skipped', reasonCodes: [] },
          finalization: { status: 'completed', summary: '工作树无新增提交，已正常汇报。' },
          timeline: { status: 'acked', messageId: 'reply-59' },
          resourceAvailability: 'available',
          semanticCode: 'delivered',
          display: { zh: '#58 检查日志归档与零提交核查', en: '#58 Check log archive' },
          presentation: pres58,
          actionIds: [],
        },
        {
          matterId: 'm59',
          number: 59,
          briefRevision: 1,
          resultId: 'res-59',
          version: 4,
          executionOutcome: 'completed',
          verification: { status: 'passed', deliveryValidity: 'valid', l1: 'passed', l2: 'skipped', reasonCodes: [] },
          finalization: { status: 'completed', summary: reply59Content },
          timeline: { status: 'acked', messageId: 'reply-59' },
          resourceAvailability: 'available',
          semanticCode: 'delivered',
          display: { zh: '#59 磁盘缓存清理与脚本巡检', en: '#59 Disk cleanup' },
          presentation: pres59,
          actionIds: [],
        },
        {
          matterId: 'm60',
          number: 60,
          briefRevision: 1,
          resultId: 'res-60',
          version: 5,
          executionOutcome: 'completed',
          verification: { status: 'passed', deliveryValidity: 'valid', l1: 'passed', l2: 'skipped', reasonCodes: [] },
          finalization: { status: 'completed', summary: '已修复 `src/cache/policy.ts` 与 `src/cache/policy.test.ts`，工作树尚有 **2 处未提交改动**，请先检查并补做提交后再合回分支。' },
          timeline: { status: 'acked', messageId: 'reply-59' },
          resourceAvailability: 'available',
          semanticCode: 'needs_you',
          display: { zh: '#60 修复缓存清理策略', en: '#60 Fix cache cleanup policy' },
          presentation: pres60,
          actionIds: ['act-dirty-60'],
        },
        {
          matterId: 'm61',
          number: 61,
          briefRevision: 1,
          resultId: 'res-61',
          version: 2,
          executionOutcome: 'completed',
          verification: { status: 'passed', deliveryValidity: 'valid', l1: 'passed', l2: 'skipped', reasonCodes: [] },
          finalization: { status: 'completed', summary: '已执行 3 项检查，1 项审批被拒。' },
          timeline: { status: 'acked', messageId: 'reply-59' },
          resourceAvailability: 'available',
          semanticCode: 'delivered',
          display: { zh: '#61 运维脚本批量巡检', en: '#61 Ops script check' },
          presentation: pres61,
          actionIds: [],
        },
      ],
      attempts: [],
      // Backend already omits acked/folded Matter events from rail; include one folded Matter row
      // to ALSO prove frontend defense-in-depth suppresses `> 已汇报的事件 (N)` completely!
      rail: [
        {
          eventId: 'ev-folded-59',
          sortKey: 10,
          source: 'matter',
          resultId: 'res-59',
          foldedIntoMessageId: 'reply-59',
          actorLabel: 'peer-dev',
          semanticCode: 'delivered',
          display: { zh: '#59 磁盘缓存清理', en: '#59 Disk cleanup' },
          deepLink: 'm59',
          pinned: false,
        },
      ],
      actions: [
        {
          actionId: 'act-dirty-60',
          kind: 'decision_gate',
          version: 5,
          priority: 1,
          enabled: true,
          target: 'm60',
          subject: { gateId: 'dirty-60' },
          display: { zh: '处理未提交改动', en: 'Handle uncommitted changes' },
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

function collectDomMetrics() {
  const thread = document.querySelector('.bot-thread');
  const bottomReceiptCount = document.querySelectorAll('.bot-thread .projection-entry[data-result]').length;
  const bottomRailCount = document.querySelectorAll('.bot-thread .projection-rail').length;
  const emptyBoxCount = [...document.querySelectorAll('.bot-thread .bot-system, .bot-thread .projection-actions')].filter(el => {
    const style = getComputedStyle(el);
    if (style.display === 'none' || style.visibility === 'hidden') return false;
    return el.textContent.trim().length === 0 && el.querySelectorAll('button, input, textarea, svg, img, table').length === 0;
  }).length;
  const rawMarkdownInParagraphs = [...document.querySelectorAll('.bot-thread p, .matter-detail p')].filter(p => {
    const text = p.textContent || '';
    return /(^|\n)#{2,4}\s|\*\*[^*\n]+\*\*|\|\s*---\s*\|/.test(text);
  }).length;
  const docHorizontalOverflow = Math.max(0, document.documentElement.scrollWidth - window.innerWidth);
  const reply59 = document.querySelector('#bot-msg-reply-59');
  const user2 = document.querySelector('#bot-msg-u-2');
  const replyLive = document.querySelector('#bot-msg-reply-live');
  const naturalOrderOk = Boolean(
    reply59 && user2 && replyLive
    && (reply59.compareDocumentPosition(user2) & Node.DOCUMENT_POSITION_FOLLOWING)
    && (user2.compareDocumentPosition(replyLive) & Node.DOCUMENT_POSITION_FOLLOWING),
  );
  const reply59HasTable = Boolean(reply59?.querySelector('table'));
  const reply59HasHeading = Boolean(reply59?.querySelector('h1, h2, h3, h4, h5, h6'));
  const threadText = thread?.innerText || '';
  const hasReportedEventsButton = threadText.includes('已汇报的事件');

  // Surface parity readouts
  const s2StatusTexts = [...document.querySelectorAll('.bot-inline-worker-row')].map(el => ({
    sessionId: el.getAttribute('data-session-id'),
    tone: el.getAttribute('data-tone'),
    status: el.querySelector('.bot-inline-worker-status')?.textContent?.trim(),
    elapsed: el.querySelector('.bot-inline-worker-elapsed')?.textContent?.trim() || null,
  }));
  const s4MatterRows = [...document.querySelectorAll('.bot-work-panel [data-matter-row]')].map(el => ({
    matterId: el.getAttribute('data-matter-row'),
    tone: el.getAttribute('data-tone'),
    status: el.querySelector('.bot-work-matter-status')?.textContent?.trim(),
    duration: el.querySelector('.bot-work-matter-duration')?.textContent?.trim() || null,
  }));
  const s5Header = document.querySelector('.matter-ledger-status');
  const s5Duration = document.querySelector('.matter-ledger-duration')?.textContent?.trim() || null;
  const s5Actions = [...document.querySelectorAll('[data-presentation-action]')].map(btn => ({
    kind: btn.getAttribute('data-presentation-action'),
    disabled: btn.disabled,
    label: btn.textContent?.trim(),
  }));
  const s6Rows = [...document.querySelectorAll('.bot-sidebar-task')].map(el => ({
    sessionId: el.getAttribute('data-session-id'),
    tone: el.getAttribute('data-task-tone'),
    title: el.getAttribute('title'),
    duration: el.querySelector('.bot-sidebar-task-duration')?.textContent?.trim() || null,
  }));
  const s8Badge = document.querySelector('.bot-badge')?.textContent?.trim() || null;
  const s8FooterText = document.querySelector('.bot-sidebar-attention')?.textContent?.trim() || null;
  const s4ActiveHeading = document.querySelector('[data-work-matters] .bot-work-panel-section-head')?.textContent?.trim() || null;
  const s5PrimaryButtons = document.querySelectorAll('.matter-presentation-actions .matter-role-go').length;
  const s5OwnerWaitCards = document.querySelectorAll('.matter-callout-card.is-owner').length;
  const projBar = document.querySelector('.needs-you-bar')?.textContent?.trim() || null;

  return {
    dpr: window.devicePixelRatio,
    innerWidth: window.innerWidth,
    innerHeight: window.innerHeight,
    bottomReceiptCount,
    bottomRailCount,
    emptyBoxCount,
    rawMarkdownInParagraphs,
    docHorizontalOverflow,
    naturalOrderOk,
    reply59HasTable,
    reply59HasHeading,
    hasReportedEventsButton,
    s2StatusTexts,
    s4MatterRows,
    s4ActiveHeading,
    s5: s5Header ? {
      tone: s5Header.getAttribute('data-tone'),
      phase: s5Header.getAttribute('data-phase'),
      text: s5Header.textContent?.trim(),
      duration: s5Duration,
      actions: s5Actions,
      primaryButtons: s5PrimaryButtons,
      ownerWaitCards: s5OwnerWaitCards,
    } : null,
    s6Rows,
    s8Badge,
    s8FooterText,
    projBar,
  };
}

test('ADR 164 Wave B dual-theme hidden Electron Retina visual evidence & E02-v2 DOM assertions', { timeout: 120_000 }, async t => {
  process.env.PEER_ELECTRON_SHOW_WINDOW = '0';
  process.env.PEER_ELECTRON_TEST_WINDOW = 'hidden';
  if (SHOT_DIR) {
    await mkdir(SHOT_DIR, { recursive: true });
  }

  const { app, page, open } = await openCraftFixture(
    t,
    "import './renderer/src/main.tsx';",
    installWaveBParityFixture,
    { width: 1440, height: 900, focusable: false, useContentSize: true },
  );

  // Ensure strictly hidden, non-focused window
  assert.equal(
    await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows().some(w => w.isVisible() || w.isFocused())),
    false,
  );

  const consoleErrors = [];
  const pageErrors = [];
  page.on('console', msg => {
    if (msg.type() === 'error') consoleErrors.push(msg.text());
  });
  page.on('pageerror', err => pageErrors.push(err.message));

  await page.emulateMedia({ reducedMotion: 'reduce' });

  for (const [theme, suffix] of [['light', 'paper'], ['dark', 'obsidian']]) {
    await open('wave-b-parity', theme, 'zh-CN');
    await page.locator('.brand-startup-loader').waitFor({ state: 'detached' });
    await page.getByText('peer-dev', { exact: true }).first().evaluate(b => b.click());
    await page.locator('#bot-msg-reply-59').waitFor();
    await page.locator('#bot-msg-reply-live').waitFor();
    await page.locator('.needs-you-bar').waitFor();

    // Expand left sidebar subtasks (S6) if collapsed
    const subtaskToggle = page.locator('.bot-subtask-toggle').first();
    if (await subtaskToggle.count() > 0 && await subtaskToggle.getAttribute('aria-expanded') === 'false') {
      await subtaskToggle.click();
    }

    // Open right-hand Work Panel overview (S4) if not already open
    const workPanel = page.locator('.bot-work-panel');
    if (await workPanel.getAttribute('aria-hidden') === 'true') {
      await page.locator('.bot-work-panel-toggle').first().click();
      await page.locator('.bot-work-panel[aria-hidden="false"]').waitFor();
    }
    await page.locator('.bot-work-panel [data-matter-row="m60"]').waitFor();
    // Expand archived/completed matters so #58 (0-commit neutral), #59 (done), and #61 (partial) are visible alongside #60!
    const archiveSummary = page.locator('.bot-work-panel-archive > summary').first();
    if (await archiveSummary.count() > 0 && !(await page.locator('.bot-work-panel-archive').first().getAttribute('open') !== null)) {
      await archiveSummary.click();
    }
    await page.locator('.bot-work-panel [data-matter-row="m58"]').waitFor();
    await page.waitForFunction(() => !document.getAnimations().some(a => a.effect?.getTiming().iterations !== Infinity && a.playState === 'running'));

    // 1. Capture Main Chat + S4 Work Panel Overview
    const mainMetrics = await page.evaluate(collectDomMetrics);
    console.log(`[wave-b-main-chat-${suffix}]`, JSON.stringify(mainMetrics));

    assert.equal(mainMetrics.bottomReceiptCount, 0, `${suffix}: bottomReceiptCount must be 0`);
    assert.equal(mainMetrics.bottomRailCount, 0, `${suffix}: bottomRailCount must be 0`);
    assert.equal(mainMetrics.emptyBoxCount, 0, `${suffix}: emptyBoxCount must be 0`);
    assert.equal(mainMetrics.rawMarkdownInParagraphs, 0, `${suffix}: rawMarkdownInParagraphs must be 0`);
    assert.equal(mainMetrics.docHorizontalOverflow, 0, `${suffix}: docHorizontalOverflow must be 0`);
    assert.equal(mainMetrics.naturalOrderOk, true, `${suffix}: #59 must stay naturally above u-2 and live streaming reply`);
    assert.equal(mainMetrics.reply59HasTable, true, `${suffix}: #59 must render real Markdown <table>`);
    assert.equal(mainMetrics.reply59HasHeading, true, `${suffix}: #59 must render real Markdown <h3>`);
    assert.equal(mainMetrics.hasReportedEventsButton, false, `${suffix}: zero 已汇报的事件 button`);

    // S2 / S4 / S6 / S8 exact parity checks!
    const s2m58 = mainMetrics.s2StatusTexts.find(r => r.sessionId === 'sess-58');
    const s2m60 = mainMetrics.s2StatusTexts.find(r => r.sessionId === 'sess-60');
    const s4m58 = mainMetrics.s4MatterRows.find(r => r.matterId === 'm58');
    const s4m60 = mainMetrics.s4MatterRows.find(r => r.matterId === 'm60');
    assert.equal(s2m58?.status, '已汇报 · 无新增提交');
    assert.equal(s2m58?.elapsed, '42s');
    assert.equal(s4m58?.tone, 'neutral');
    assert.match(s4m58?.status || '', /已汇报 · 无新增提交/);
    assert.doesNotMatch(s4m58?.status || '', /核对未通过/);
    assert.equal(s4m58?.duration, '42s');
    assert.equal(s2m60?.status, '有未提交改动');
    assert.equal(s2m60?.elapsed, '2m 05s');
    assert.equal(s4m60?.tone, 'warn');
    assert.match(s4m60?.status || '', /有未提交改动/);
    assert.equal(s4m60?.duration, '2m 05s');
    assert.equal(mainMetrics.s8Badge, '1', `${suffix}: S8 badge must sync to snapshot.actions count (1), not stale 9`);
    assert.match(mainMetrics.s8FooterText || '', /1/, `${suffix}: S8 sidebar footer must sync to 1, not stale 9`);
    assert.doesNotMatch(mainMetrics.s8FooterText || '', /9/, `${suffix}: S8 sidebar footer must not leak stale 9`);
    assert.match(mainMetrics.s4ActiveHeading || '', /1/, `${suffix}: S4 active matters header must match visible active count 1`);

    if (SHOT_DIR) {
      const mainShotPath = path.join(SHOT_DIR, `wave-b-main-chat-${suffix}.png`);
      await page.screenshot({ path: mainShotPath, animations: 'disabled' });
      assert.ok((await stat(mainShotPath)).size > 10_000);
    }

    // 2. Verify #58 (0-commit) MatterDetailView has neutral tone, zero red dot, zero Merge button
    await page.locator('.bot-work-panel [data-matter-row="m58"]').first().click();
    await page.locator('.matter-ledger-bar nav').filter({ hasText: '#58' }).waitFor();
    const m58Detail = await page.evaluate(collectDomMetrics);
    assert.equal(m58Detail.s5?.tone, 'neutral');
    assert.equal(m58Detail.s5?.text, '已汇报 · 无新增提交');
    assert.equal(m58Detail.s5?.duration, '42s');
    assert.equal(m58Detail.s5?.actions.some(a => a.kind === 'merge_worktree'), false, '#58 0-commit must NOT offer merge_worktree');

    // 3. Open #60 (dirty worktree) MatterDetailView for parity screenshot!
    await page.locator('.matter-ledger-bar nav button').first().click();
    await page.locator('.bot-work-panel[data-matter-phase="overview"]').waitFor();
    await page.locator('.bot-work-panel [data-matter-row="m60"]').first().click();
    await page.locator('.matter-ledger-bar nav').filter({ hasText: '#60' }).waitFor();
    await page.locator('.matter-presentation-card[data-tone="warn"]').waitFor();
    await page.waitForFunction(() => !document.getAnimations().some(a => a.effect?.getTiming().iterations !== Infinity && a.playState === 'running'));

    const parityMetrics = await page.evaluate(collectDomMetrics);
    console.log(`[wave-b-surfaces-parity-${suffix}]`, JSON.stringify(parityMetrics));

    assert.equal(parityMetrics.bottomReceiptCount, 0);
    assert.equal(parityMetrics.bottomRailCount, 0);
    assert.equal(parityMetrics.emptyBoxCount, 0);
    assert.equal(parityMetrics.rawMarkdownInParagraphs, 0);
    assert.equal(parityMetrics.docHorizontalOverflow, 0);
    assert.equal(parityMetrics.s5?.tone, 'warn');
    assert.equal(parityMetrics.s5?.text, '有未提交改动');
    assert.equal(parityMetrics.s5?.duration, '2m 05s');
    const actionKinds = parityMetrics.s5?.actions.map(a => a.kind) ?? [];
    assert.ok(actionKinds.includes('inspect_dirty_worktree'));
    assert.ok(actionKinds.includes('ask_worker_commit'));
    assert.ok(actionKinds.includes('discard_worktree'));
    const mergeBtn = parityMetrics.s5?.actions.find(a => a.kind === 'merge_worktree');
    assert.equal(mergeBtn?.disabled, true, 'dirty worktree merge button must be disabled');
    assert.equal(parityMetrics.s5?.primaryButtons, 1, 'Frost v2: at most one primary button on presentation card');
    assert.equal(parityMetrics.s5?.ownerWaitCards, 0, 'no duplicate ownerWait amber card when presentation owns dirty-worktree needs_user');

    if (SHOT_DIR) {
      const parityShotPath = path.join(SHOT_DIR, `wave-b-surfaces-parity-${suffix}.png`);
      await page.screenshot({ path: parityShotPath, animations: 'disabled' });
      assert.ok((await stat(parityShotPath)).size > 10_000);
    }
  }

  assert.deepEqual(consoleErrors, [], `Console errors: ${consoleErrors.join('; ')}`);
  assert.deepEqual(pageErrors, [], `Page errors: ${pageErrors.join('; ')}`);
});
