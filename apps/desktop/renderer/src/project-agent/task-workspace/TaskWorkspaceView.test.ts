import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import ts from 'typescript';
import type { WorkSessionFailure } from '@peer-agent/protocol';
import { conversationStore } from '../../chat/state/conversationStore.ts';
import { createI18n } from '@peer-agent/i18n';
import { hasCompletedReport, readDrawerSession } from '../state/drawerState.ts';
import { frozenTaskModel } from './frozenTaskModel.ts';
import { verdictStrip } from './verdictStrip.ts';

function loadComponent(name: string, imports: Record<string, unknown>) {
  const exports: Record<string, React.ComponentType<Record<string, unknown>>> = {};
  runInNewContext(ts.transpileModule(readFileSync(new URL(name, import.meta.url), 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
  }).outputText, { exports, require(id: string) { assert.ok(Object.hasOwn(imports, id), id); return imports[id]; } });
  return exports;
}

const react = await import('react');
const jsx = await import('react/jsx-runtime');
const icon = { PeerIcon: () => null };
const nothing = () => null;
const lineage = loadComponent('./TaskBranchLineage.tsx', {
  '@peer-agent/protocol': await import('@peer-agent/protocol'),
  'react/jsx-runtime': jsx, '../../ui/icons': icon, '../styles/task-branch-lineage.css': {},
});
const { TaskEvidenceInspector } = loadComponent('./TaskEvidenceInspector.tsx', {
  '../../ui/CopyButton': { CopyButton: nothing },
  react, 'react/jsx-runtime': jsx, '../../ui/icons': icon,
  '../../app/hooks/useInteractionLayer': { useInteractionLayer: nothing },
  '../drawer/CoordinationDetails': { CoordinationDetails: nothing },
  '../drawer/EvidencePreview': { EvidencePreview: nothing },
  '../drawer/TaskVerification': { TaskVerification: nothing },
  '../styles/bot-task-detail.css': {},
  './verdictStrip': { verdictStrip },
  './TaskBranchLineage': lineage,
  './taskFailureReason': await import('./taskFailureReason.ts'),
});
const { TaskWorkingPlanStrip } = loadComponent('./TaskWorkingPlanStrip.tsx', {
  '@peer-agent/i18n': { createI18n }, react, 'react/jsx-runtime': jsx, '../../ui/icons': icon, '../styles/task-working-plan-strip.css': {},
  '../../app/hooks/useMotionAllowed': { useMotionAllowed: () => true },
});
const capturedSceneCalls: Record<string, unknown>[] = [];
const { TaskWorkspaceView } = loadComponent('./TaskWorkspaceView.tsx', {
  './useParentActivity': { useParentActivity: () => false },
  './taskFollowUpDraft': await import('./taskFollowUpDraft.ts'),
  react, 'react/jsx-runtime': jsx, '../../ui/icons': icon,
  '../../clientApi': { clientApi: {} },
  '../../app/hooks/useCompositionGuard': { useCompositionGuard: () => ({}) },
  '../BotAccessControl': { BotAccessControl: () => createElement('span', { className: 'access' }) },
  '../state/drawerState': await import('../state/drawerState.ts'),
  '../state/TaskCancellation': { useTaskCancellation: nothing },
  '../state/taskCancellationFocus': {},
  '../state/botWorkState': await import('../state/botWorkState.ts'),
  '../conversation/ComposerTouchBar': { ComposerTouchBar: () => createElement('div', { className: 'bot-touchbar-strip' }) },
  '../drawer/ConversationScene': {
    ConversationSceneDrawer: (props: Record<string, unknown>) => {
      capturedSceneCalls.push(props);
      return null;
    },
  },
  './TaskEvidenceInspector': { TaskEvidenceInspector },
  '../coordination/CoordinationDecision': { CoordinationDecision: ({ card }: { card?: { question?: string } }) => card ? createElement('div', { className: 'bot-coordination-decision' }, card.question) : null },
  '../matter/matterState': { createMatterOperationIds: () => ({}) },
  './TaskBranchLineage': lineage,
  './TaskWorkingPlanStrip': { TaskWorkingPlanStrip },
  '../matter/Finalization': loadComponent('../matter/Finalization.tsx', {
    '../../chat/state/conversationStore': { conversationStore },
    react, 'react/jsx-runtime': jsx, '../../clientApi': { clientApi: {} },
    '@peer-agent/protocol': await import('@peer-agent/protocol'),
    '../../app/state/visibleClock': await import('../../app/state/visibleClock.ts'),
    '../../chat/components/markdown/MarkdownMessage': { MarkdownMessage: ({ content }: { content: string }) => createElement('div', { className: 'markdown-content' }, content) },
    '../state/taskExecutionDuration': await import('../state/taskExecutionDuration.ts'),
    './collaboration': {}, '../styles/finalization.css': {},
  }),
  './frozenTaskModel': { frozenTaskModel },
  './taskFailureReason': await import('./taskFailureReason.ts'),
  '../styles/bot-task-workspace.css': {}, '../styles/bot-touchbar.css': {},
});

const plan = {
  epoch: 1, revision: 2, updatedAt: '2026-11-27T00:00:00Z', total: 1, completed: 0, blocked: 0,
  steps: [{ title: 'Verify', status: 'in_progress' }],
};
const models = [
  { id: 'worker-option', model: 'opus-4-6', label: 'Claude Opus 4.6', defaultReasoningEffort: 'medium' },
  { id: 'uuid-glm', groupId: 'glm-coding-plan-cn', model: 'glm-5.4', label: 'GLM-5.4' },
];
function render(epoch = 1, worker?: Record<string, string>, locale = 'en-US', deliveryBinding?: object,
  failure?: WorkSessionFailure,
  extra?: {
    tab?: 'brief' | 'coordination' | 'verdict' | null;
    status?: string;
    followUp?: { owner: string; inCurrentList: boolean; reason: string };
    taskBrief?: string;
    coordinationDecision?: object;
    context?: { question: { content: string; cardId: string } | null; messageId?: string; content?: string } | null;
    matterRun?: Record<string, unknown>;
    matterId?: string;
    workspacePath?: string;
    workerPhase?: object;
  }) {
  const session = readDrawerSession({
    sessionId: 'task', conversationId: 'worker', followUpEpoch: epoch,
    status: extra?.status ?? (failure ? 'failed' : 'running'), workingPlan: plan, deliveryBinding, workerPhase: extra?.workerPhase,
    ...(extra?.followUp ? { followUp: extra.followUp } : {}),
    ...(extra?.coordinationDecision ? { coordinationDecision: extra.coordinationDecision } : {}),
    origin: { modelSelection: { worker } }, report: { taskBrief: extra?.taskBrief ?? 'Verify the release', failure },
  });
  return renderToStaticMarkup(createElement(TaskWorkspaceView, {
    workspaceId: 'project', workspacePath: extra?.workspacePath ?? '/workspace', sessionId: 'task', session, title: 'Release task', titleId: 'task-title',
    ...(extra?.matterRun ? { matterRun: extra.matterRun } : {}),
    ...(extra?.matterId ? { matterId: extra.matterId } : {}),
    taskReport: { detail: session, state: 'ready' }, profile: { displayName: 'Bot' }, models,
    context: extra?.context ?? null,
    inspectorId: 'inspector', inspectorTab: extra?.tab ?? (failure ? 'brief' : 'coordination'), i18n: createI18n(locale), isZh: locale === 'zh-CN',
  }));
}

test('the task stage floats a current plan over the composer and retains the Touch Bar for a stale plan', () => {
  const markup = render();
  assert.match(markup, /aria-labelledby="task-title"/);
  assert.doesNotMatch(markup, /bot-task-strip|View task brief|class="bot-task-notice-action"[^>]*>Brief<\/button>/);
  assert.match(markup, /bot-task-conversation-stage.*bot-composer-unit bot-task-composer-unit"><section class="bot-working-plan".*bot-working-plan-preview" title="Verify">Verify<\/span>.*bot-task-composer-frame/s);
  assert.doesNotMatch(markup, /bot-touchbar-strip/);
  const stalePlan = render(2);
  assert.doesNotMatch(stalePlan, /bot-working-plan/);
  assert.match(stalePlan, /bot-touchbar-strip/);
});

test('localizes a historical Git path failure while keeping its diagnostic in Details', () => {
  const failure = {
    code: 'git_path_not_found',
    message: 'The delegated task ended before the host could confirm completion.',
  };
  for (const [locale, label, diagnostics] of [
    ['zh-CN', 'Git 查询路径不存在或无法读取', '诊断信息'],
    ['en-US', 'Git query path does not exist or cannot be read', 'Diagnostics'],
  ] as const) {
    const markup = render(1, undefined, locale, undefined, failure);
    assert.match(markup, new RegExp(`class="bot-task-notice-text">[^<]*${label.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}[^<]*</span>`));
    assert.ok(markup.includes(`class="bot-inspector-brief-text">`) && markup.includes(label));
    assert.ok(markup.includes(`<summary>${diagnostics}</summary>`));
    assert.ok(markup.includes(`class="bot-inspector-code">${failure.code}</code>`));
    assert.ok(markup.includes(`class="bot-inspector-diagnostic">${failure.message}</p>`));
    assert.equal(markup.includes(`class="bot-inspector-brief-text">${failure.message}</p>`), false);
  }
});

test('artifact_invalid explains the missing delivery report', () => {
  for (const [locale, label] of [
    ['zh-CN', '子任务结束时未产出有效交付报告，可点击详情查看执行轨迹或重新派发。'],
    ['en-US', 'The delegated task ended without a valid delivery report. Open Details for the trace, or dispatch it again.'],
  ] as const) {
    const markup = render(1, undefined, locale, undefined, {
      code: 'artifact_invalid',
      message: 'host detail',
    });
    assert.match(markup, new RegExp(`class="bot-task-notice-text">[^<]*${label.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}[^<]*</span>`));
    assert.ok(markup.includes('host detail'));
    const noticeText = markup.match(/class="bot-task-notice-text">([^<]*)<\/span>/)?.[1];
    assert.equal(noticeText?.includes('artifact_invalid'), false);
    const noticeCode = markup.match(/class="bot-task-notice-code">([^<]*)<\/code>/)?.[1];
    assert.equal(noticeCode, 'artifact_invalid');
  }
});

test('every localized failure reason prints its code once', async () => {
  const { matterFailureCopy, matterFailureReasonKeys } = await import('../state/matterFailurePresentation.ts');
  for (const locale of ['zh-CN', 'en-US'] as const) {
    const i18n = createI18n(locale);
    for (const code of Object.keys(matterFailureReasonKeys)) {
      assert.equal(matterFailureCopy(i18n, { failureCode: code }).reason.split(code).length, 2, `${locale}: ${code}`);
    }
    const denied = matterFailureCopy(i18n, {
      failureCode: 'permission_denied',
      workerDenial: { deniedTool: 'file_read', denialReasonCode: 'protected_tool_target_denied' },
    });
    assert.match(denied.reason, locale === 'zh-CN' ? /文件读取.*受保护/ : /file read.*protected/);
    assert.equal(denied.reason.split('permission_denied').length, 2);
  }
});

test('unknown failure codes get a localized banner and preserve the original diagnostic in Details', () => {
  for (const [code, message] of [
    ['legacy_worker_error', 'The delegated task ended before the host could confirm completion.'],
    ['constructor', 'Original diagnostic message'],
  ]) {
    for (const [locale, label, diagnostics] of [
      ['zh-CN', '执行未能完成，请查看执行记录。', '诊断信息'],
      ['en-US', 'Execution did not complete. Open the run for details.', 'Diagnostics'],
    ] as const) {
      const markup = render(1, undefined, locale, undefined, { code, message });
      assert.match(markup, new RegExp(`class="bot-task-notice-text">[^<]*${label.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}[^<]*</span>`));
      assert.ok(markup.includes(`class="bot-inspector-brief-text">`) && markup.includes(label));
      assert.ok(markup.includes(`<summary>${diagnostics}</summary>`));
      assert.ok(markup.includes(`class="bot-inspector-code">${code}</code>`));
      assert.ok(markup.includes(`class="bot-inspector-diagnostic">${message}</p>`));
      assert.equal(markup.includes(`class="bot-inspector-brief-text">${message}</p>`), false);
    }
  }
});

test('the details drawer hides the repeated follow-up and keeps the dispatch brief collapsed', () => {
  const brief = 'Matter goal: 核对发布 Constraints: ["不要改契约", "保留证据"]';
  const zh = render(1, undefined, 'zh-CN', undefined, {
    code: 'legacy_worker_error',
    message: 'The delegated task ended before the host could confirm completion.',
  }, { taskBrief: brief });
  assert.match(zh, /<details><summary>原始委派说明<\/summary><p class="bot-inspector-brief-text">Matter goal: 核对发布/);
  assert.doesNotMatch(zh, /<details open/);
  assert.doesNotMatch(zh, /继续追问|向 Bot 追问|点击后准备消息|>Evidence</);
  const en = render(1, undefined, 'en-US', undefined, undefined, { tab: 'brief', taskBrief: brief });
  assert.match(en, /<details><summary>Original dispatch brief<\/summary>/);
  assert.doesNotMatch(en, />Ask a follow-up<|Follow up with|Prepares a message|>Evidence</);
  const asked = render(1, undefined, 'zh-CN', undefined, undefined, {
    tab: 'brief',
    status: 'waiting_user',
    followUp: { owner: 'user', inCurrentList: true, reason: 'human_request' },
    context: { question: { content: '要不要继续发布？', cardId: 'q1' }, messageId: 'm1', content: '进展说明' },
    taskBrief: brief,
  });
  assert.match(asked, /待你回复的问题/);
  assert.match(asked, /要不要继续发布？/);
  assert.match(asked, /去回复/);
  assert.doesNotMatch(asked, /继续追问|点击后准备消息/);
});

test('inspector disclosure summaries keep the chevron on the same line', () => {
  const css = readFileSync(new URL('../styles/bot-task-detail.css', import.meta.url), 'utf8');
  assert.match(css, /\.bot-inspector-section details > summary \{[^}]*display:\s*inline-flex;[^}]*align-items:\s*center;[^}]*gap:\s*4px;[^}]*list-style:\s*none;[^}]*cursor:\s*pointer;/);
  assert.match(css, /\.bot-inspector-section details > summary::-webkit-details-marker \{ display: none; \}/);
  assert.match(css, /\.bot-inspector-section details\[open\] > summary \.peer-icon \{ transform: rotate\(90deg\); \}/);
  const inspector = readFileSync(new URL('./TaskEvidenceInspector.tsx', import.meta.url), 'utf8');
  assert.match(inspector, /<summary><PeerIcon name="chevronRight" size=\{13\} \/>\{i18n\.t\('projectAgent\.matterFailure\.diagnostics'\)\}<\/summary>/);
  assert.match(inspector, /<summary><PeerIcon name="chevronRight" size=\{13\} \/>\{isZh \? '原始委派说明' : 'Original dispatch brief'\}<\/summary>/);
});

test('the composer and inspector use the same frozen model name and localized effort', () => {
  const worker = { modelId: 'opus-4-6', modelProviderId: 'worker-option', reasoningEffort: 'high' };
  const en = render(1, worker);
  assert.match(en, /class="access".*class="bot-task-frozen-model"[^>]*title="Frozen execution model for this task: Claude Opus 4.6 \(Thinking effort: High\)"[^>]*aria-label="[^"]*Thinking effort: High[^"]*"/);
  assert.match(en, /bot-task-frozen-model-name">Claude Opus 4.6<\/span><span class="bot-task-frozen-model-effort"> · High<\/span>/);
  assert.match(en, /<dt>Execution model<\/dt><dd[^>]*>Claude Opus 4.6 · High<\/dd>/);
  const zh = render(1, worker, 'zh-CN');
  assert.match(zh, /思考强度：高/);
  assert.match(zh, /Claude Opus 4.6 · 高<\/dd>/);
});

test('history uses only the frozen model name even when the catalog has an effort default', () => {
  const worker = { modelId: 'opus-4-6', modelProviderId: 'worker-option' };
  const markup = render(1, worker);
  assert.match(markup, /bot-task-frozen-model-name">Claude Opus 4.6<\/span><\/span>/);
  assert.match(markup, /<dt>Execution model<\/dt><dd[^>]*>Claude Opus 4.6<\/dd>/);
  assert.doesNotMatch(markup, /Thinking effort|bot-task-frozen-model-effort/);
  assert.match(render(1, { ...worker, modelId: 'historical-model' }), /bot-task-frozen-model-name">historical-model<\/span>/);
  assert.doesNotMatch(render(), /bot-task-frozen-model|<dt>Execution model<\/dt>/);
});

test('stored branch lineage appears in the unified stage and its scope tab', () => {
  const markup = render(1, undefined, 'en-US', {
    targetBranch: 'PeerAgent/dev/0.1.0', baseCommit: '1bf19de88496bddb5715286d98a8813964db8ff7',
    taskBranch: 'feat/git-pill', executionIsolation: 'worktree', worktreePath: '/tmp/worker',
    targetWorkspacePath: '/workspace/Peer-Agent',
    deliveryHandoff: { status: 'stopped', reason: 'merge_conflict' },
  });
  assert.match(markup, /class="task-branch-lineage-trigger".*PeerAgent\/dev\/0\.1\.0@1bf19de8.*feat\/git-pill.*bot-task-conversation-stage/s);
  assert.match(markup, /<dt>Branching baseline<\/dt>.*title="1bf19de88496bddb5715286d98a8813964db8ff7"/s);
  assert.match(markup, /<dt>Worktree path<\/dt><dd><code title="\/tmp\/worker">\/tmp\/worker<\/code>/);
  assert.match(markup, /<dt>Handoff<\/dt><dd>Handoff blocked · Merge conflict<\/dd>/);
  assert.doesNotMatch(markup, /merge_conflict/);
});

test('task failures report concurrent state changes and show the details action', () => {
  const failure = { code: 'BACKGROUND_VERSION_CHANGED' };
  const en = render(1, undefined, 'en-US', undefined, failure);
  assert.match(en, /State changed concurrently during execution.*>Details<\/button>/);
  const zh = render(1, undefined, 'zh-CN', undefined, failure);
  assert.match(zh, /执行期间状态发生并发变更.*>详情<\/button>/);
});

const originBinding = {
  targetBranch: 'PeerAgent/rc-55-train', baseCommit: 'e81be11b1c86cce74fd1cd905b740b637e14dc4a',
  taskBranch: 'PeerAgent/fix-item-311', executionIsolation: 'worktree',
};

test('a placeholder worker model is never shown as the word default', () => {
  for (const worker of [
    { modelId: 'default', modelProviderId: 'native' },
    { modelId: 'Default', modelProviderId: 'native', reasoningEffort: 'default' },
    { modelProviderId: 'native' },
  ]) {
    const markup = render(1, worker as Record<string, string>, 'zh-CN');
    assert.doesNotMatch(markup, /bot-task-frozen-model/);
    assert.doesNotMatch(markup, /bot-task-frozen-model-name">default/i);
  }
  const named = render(1, { modelId: 'glm-5.4', modelProviderId: 'glm-coding-plan-cn', reasoningEffort: 'default' }, 'zh-CN');
  assert.match(named, /bot-task-frozen-model-name">GLM-5.4<\/span>/);
  assert.doesNotMatch(named, /bot-task-frozen-model-effort|· 默认|· Default/);
  const composite = render(1, { modelProviderId: 'glm-coding-plan-cn::glm-5.4' }, 'en-US');
  assert.match(composite, /bot-task-frozen-model-name">GLM-5.4<\/span>/);
  assert.doesNotMatch(composite, /default/i);
});

test('the origin jump sits in the lineage row and still targets the originating message', () => {
  const binding = originBinding;
  const zh = render(1, { modelId: 'glm-5.4', modelProviderId: 'glm-coding-plan-cn' }, 'zh-CN', binding, undefined, {
    context: { question: null, messageId: 'msg-origin', content: '' },
  });
  assert.match(zh, /class="task-branch-lineage">.*class="task-origin-jump".*定位发起消息.*class="bot-task-conversation-stage"/s);
  assert.doesNotMatch(zh, /bot-task-coordination-facts|bot-coordination-log/);
  assert.doesNotMatch(zh, /回到发起消息|matter-text-button/);
  const en = render(1, undefined, 'en-US', binding, undefined, {
    context: { question: null, messageId: 'msg-origin', content: '' },
  });
  assert.match(en, /class="task-origin-jump"[^>]*>.*Jump to origin/);
  const bare = render(1, undefined, 'zh-CN', undefined, undefined, {
    context: { question: null, messageId: 'msg-origin', content: '' },
  });
  assert.match(bare, /class="task-origin-bar".*class="task-origin-jump".*定位发起消息/s);
  assert.doesNotMatch(render(1, undefined, 'zh-CN', originBinding), /task-origin-jump|回到发起消息/);
  const source = readFileSync(new URL('./TaskWorkspaceView.tsx', import.meta.url), 'utf8');
  assert.match(source, /className="task-origin-jump"[\s\S]*onClick=\{handleBackFromScene\}/);
  assert.match(source, /onBackToBot\(originMessageId\)/);
});

test('the same structured startup failure is shown in the banner and inspector', () => {
  const markup = render(1, undefined, 'zh-CN', undefined, {
    code:'runtime_checkout_unverified', failureStage:'preflight', failureReasonCode:'lease_changed',
    failureSummary:'The host execution lease expired or changed.',
  });
  const fact = '执行启动失败 · 宿主执行租约已过期或发生变化。';
  assert.ok(markup.includes(`class="bot-task-notice-text">${fact}</span>`));
  assert.ok(markup.includes('class="bot-task-notice-code">runtime_checkout_unverified</code>'));
  assert.match(markup, /<h3>执行启动失败<\/h3><p class="bot-inspector-brief-text">宿主执行租约已过期或发生变化。/);
  assert.doesNotMatch(markup, /子任务在完成确认前中断/);
});

test('an interrupted episode preserves the unknown outcome presentation', () => {
  const markup = render(1, undefined, 'en-US', undefined, undefined, {
    status:'awaiting_outcome', tab:'brief',
  });
  assert.match(markup, /The last run stopped before completion.*The execution outcome is unconfirmed/);
  assert.match(markup, /execution_outcome_unknown/);
});

test('TaskWorkspaceView omits coordination chrome without a pending decision and never mounts CoordinationLog at top', () => {
  const source = readFileSync(new URL('./TaskWorkspaceView.tsx', import.meta.url), 'utf8');
  assert.doesNotMatch(source, /CoordinationLog/);
  const plain = render(1, undefined, 'zh-CN');
  assert.doesNotMatch(plain, /bot-task-coordination-facts|bot-coordination-log/);
  const withDecision = render(1, undefined, 'zh-CN', undefined, undefined, {
    status: 'waiting_user',
    coordinationDecision: {
      kind: 'needs-you',
      requestId: 'req-1',
      revision: 1,
      question: '继续修改现有分支吗？',
      parentRationale: '需要确认分支策略',
      freeText: true,
      options: [
        { actionKind: 'answer', id: 'yes', label: '继续', summary: '在当前分支继续修改', recommended: true },
        { actionKind: 'cancel', label: '取消任务' },
      ],
    },
  });
  assert.match(withDecision, /class="bot-task-coordination-facts".*class="bot-coordination-decision">继续修改现有分支吗？/);
});

test('matterRun renders a compact single-line Git lineage bar with short repo name and embedded failure diagnostic card', () => {
  const matterRun = {
    sessionId: 'task',
    followUpEpoch: 1,
    role: 'worker',
    state: 'failed',
    hostStatus: 'failed',
    engine: 'antigravity_acp',
    failureStage: 'preflight',
    failureCode: 'runtime_capability_mismatch',
    git: {
      repo: '/Users/dev/work/Peer-Agent',
      baseBranch: 'PeerAgent/dev/0.1.0',
      baseSha: '13de9e28e898b40e0d2cbcfed732306426c8abe6',
      taskBranch: 'PeerAgent/task/Git-e373e8dd',
      isolation: 'worktree',
    },
  };
  const zh = render(1, undefined, 'zh-CN', undefined, undefined, {
    status: 'failed',
    tab: 'coordination',
    workspacePath: '/Users/dev/work',
    matterId: 'm-36',
    matterRun,
  });
  assert.doesNotMatch(zh, /class="matter-lineage"|Git 分支来源/);
  assert.match(zh, /class="task-branch-lineage-trigger"[^>]*title="\/Users\/dev\/work\/Peer-Agent · PeerAgent\/dev\/0\.1\.0@13de9e28 → PeerAgent\/task\/Git-e373e8dd · worktree"/);
  assert.match(zh, /class="task-branch-lineage-repo">Peer-Agent<\/bdi>/);
  assert.match(zh, /class="task-branch-lineage-ref">PeerAgent\/dev\/0\.1\.0@13de9e28<\/bdi>.*class="task-branch-lineage-ref">PeerAgent\/task\/Git-e373e8dd<\/bdi>.*class="task-branch-lineage-isolation"[^>]*>worktree<\/span>/);
  assert.match(zh, /<dt>目标仓库<\/dt><dd><code title="\/Users\/dev\/work\/Peer-Agent">\/Users\/dev\/work\/Peer-Agent<\/code><\/dd>/);
  assert.match(zh, /class="bot-task-notice" data-tone="danger"[^>]*>.*class="bot-task-notice-text">执行启动失败 · 宿主未通过启动校验，请查看执行记录。<\/span><code class="bot-task-notice-code">runtime_capability_mismatch<\/code>.*class="bot-task-notice-action"[^>]*>详情<\/button>/);
  assert.doesNotMatch(zh, /请查看执行记录。[\s（(]+runtime_capability_mismatch/);

  // Same repo as workspacePath omits the redundant repo prefix while preserving the full path in title
  const sameRoot = render(1, undefined, 'zh-CN', undefined, undefined, {
    status: 'failed',
    workspacePath: '/Users/dev/work/Peer-Agent/',
    matterId: 'm-36',
    matterRun,
  });
  assert.doesNotMatch(sameRoot, /class="task-branch-lineage-repo"/);
  assert.match(sameRoot, /title="\/Users\/dev\/work\/Peer-Agent · PeerAgent\/dev\/0\.1\.0@13de9e28 → PeerAgent\/task\/Git-e373e8dd · worktree"/);
});

test('TaskWorkspaceView passes subtask transcriptContext with leadBotName and localized workerLabel', () => {
  const latestContext = () => JSON.parse(JSON.stringify(capturedSceneCalls.at(-1)?.transcriptContext));

  capturedSceneCalls.length = 0;
  render(1, { modelId: 'opus-4-6', modelProviderId: 'worker-option' }, 'zh-CN');
  assert.deepEqual(latestContext(), {
    kind: 'subtask',
    leadBotName: 'Bot',
    workerLabel: '子 Agent · Claude Opus 4.6',
    taskTitle: 'Release task',
  });

  capturedSceneCalls.length = 0;
  render(1, { modelId: 'opus-4-6', modelProviderId: 'worker-option' }, 'en-US');
  assert.deepEqual(latestContext(), {
    kind: 'subtask',
    leadBotName: 'Bot',
    workerLabel: 'Sub-agent · Claude Opus 4.6',
    taskTitle: 'Release task',
  });

  capturedSceneCalls.length = 0;
  render(1, undefined, 'zh-CN');
  assert.deepEqual(latestContext(), {
    kind: 'subtask',
    leadBotName: 'Bot',
    workerLabel: '子 Agent',
    taskTitle: 'Release task',
  });

  capturedSceneCalls.length = 0;
  render(1, undefined, 'en-US');
  assert.deepEqual(latestContext(), {
    kind: 'subtask',
    leadBotName: 'Bot',
    workerLabel: 'Sub-agent',
    taskTitle: 'Release task',
  });
});

test('waiting for a parent leaves the Worker transcript idle and disables the revision timer', () => {
  render(1, undefined, 'zh-CN', undefined, undefined, { status: 'waiting_agent' });
  assert.equal(capturedSceneCalls.at(-1)?.isLive, false);
  const source = readFileSync(new URL('./TaskWorkspaceView.tsx', import.meta.url), 'utf8');
  assert.match(source, /if \(!isLiveSession\) return;\s*const timer = window.setInterval/);
  render();
  assert.equal(capturedSceneCalls.at(-1)?.isLive, true);
});

test('only live activity on the matching Matter thread marks its parent active', async () => {
  let notify!: (event: Record<string, unknown>) => void;
  let cleanup!: () => void;
  let active: string | null = null;
  let unsubscribed = false;
  const hook = loadComponent('./useParentActivity.ts', {
    react: {
      useState: () => [active, (value: string | null) => { active = value; }],
      useEffect: (run: () => () => void) => { cleanup = run(); },
    },
    '../../clientApi': { clientApi: {
      onProjectAgentActivity: (listener: typeof notify) => { notify = listener; return () => { unsubscribed = true; }; },
      projectAgentReadConversation: async () => ({ ok: true, activity: null }),
    } },
    '../state/botActivityState': await import('../state/botActivityState.ts'),
  }) as unknown as { useParentActivity: (workspace: string, thread: string) => boolean };
  assert.equal(hook.useParentActivity('workspace', 'matter'), false);
  const turn = { workspaceId: 'workspace', conversationId: 'matter', turnId: 'parent', revision: 1, phase: 'thinking' };
  notify({ ...turn, conversationId: 'main' });
  assert.equal(active, null);
  notify(turn);
  assert.equal(active, 'matter');
  notify({ ...turn, revision: 2, phase: 'done' });
  notify(turn);
  assert.equal(active, null);
  cleanup();
  assert.ok(unsubscribed);
});

test('worker progress yields only to visible output in the selected child conversation', () => {
  const workerPhase = { phase: 'streaming', chars: 9379, elapsedMs: 83000 };
  const markup = () => render(1, undefined, 'zh-CN', undefined, undefined, { workerPhase });
  const live = {
    streamId: 'worker-stream', isStreaming: true,
    messages: [{ id: 'worker-stream', role: 'assistant' as const, content: '报告' }],
  };
  try {
    conversationStore.setState('other', live);
    assert.match(markup(), /9,379 字/);
    conversationStore.setState('worker', live);
    assert.doesNotMatch(markup(), /worker-progress|9,379 字/);
  } finally {
    conversationStore.reset('worker');
    conversationStore.reset('other');
  }
});

test('worker progress expires with the running session and partial blockers remain local', () => {
  const workerPhase = { phase: 'streaming', chars: 1840, elapsedMs: 24000 };
  assert.match(render(1, undefined, 'zh-CN', undefined, undefined, { workerPhase }), /正在生成回复与报告….*1,840 字 · 24s/s);
  assert.doesNotMatch(render(1, undefined, 'zh-CN', undefined, undefined, { workerPhase, status: 'completed' }), /worker-progress/);
  const strip = renderToStaticMarkup(createElement(TaskWorkingPlanStrip, {
    workingPlan: { ...plan, total: 4, completed: 3, blocked: 1, steps: [{ title: 'Check', status: 'blocked' }] },
    isZh: true, executionState: 'running',
  }));
  assert.match(strip, /执行计划 · 进行中（1 步受阻）/);
  assert.match(strip, /3\/4/);
});

test('saved report and exhausted finalization are visible before a bot reply', () => {
  const markup = render(1, undefined, 'zh-CN', undefined, undefined, {
    status: 'completed', matterId: 'm', matterRun: {
      reportPath: 'runs/task/report.md', hostStatus: 'verification_failed',
      verificationV2: { deterministic_gate: { state: 'blocked', codes: ['no_code_changes'] } },
      exhaustedWake: { canRetry: true, attempts: 3, lastErrorCode: 'model_timeout' },
    },
  });
  assert.match(markup, /未产生代码提交.*验收唤醒异常.*重试收尾.*完整报告/s);
  assert.doesNotMatch(markup, /no_code_changes|model_timeout|verification_failed|核验未通过：/);
});

test('tool-only streaming shows elapsed time and a normal delivered report has no recovery bar', () => {
  const tool = render(1, undefined, 'zh-CN', undefined, undefined, {
    workerPhase: { phase: 'streaming', chars: 0, elapsedMs: 24800 },
  });
  assert.match(tool, /已耗时 24s/);
  assert.doesNotMatch(tool, /已接收 0 字/);
  const delivered = render(1, undefined, 'zh-CN', undefined, undefined, {
    status: 'completed', matterId: 'm', matterRun: { reportPath: 'runs/task/report.md', hostStatus: 'accepted' },
  });
  assert.doesNotMatch(delivered, /matter-finalization/);
});

test('report completion is scoped to the current candidate', () => {
  const session = readDrawerSession({ sessionId: 'task', status: 'result_ready', followUpEpoch: 2, resultRevision: 'new' })!;
  const completed = { sessionId: 'task', followUpEpoch: 2, resultRevision: 'new', finalizationState: { kind: 'completed' } };
  const matches = (changes: Record<string, unknown>) =>
    hasCompletedReport(session, { ...completed, ...changes } as import('@peer-agent/protocol').MatterRun);
  assert.ok(matches({}));
  assert.ok(matches({ resultRevision: undefined }));
  assert.ok(!matches({ sessionId: 'other' }));
  assert.ok(!matches({ followUpEpoch: 1 }));
  assert.ok(!matches({ resultRevision: 'old' }));
});
