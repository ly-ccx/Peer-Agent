import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import ts from 'typescript';
import { createI18n } from '@peer-agent/i18n';
import { readDrawerSession } from '../state/drawerState.ts';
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
});
const { TaskWorkingPlanStrip } = loadComponent('./TaskWorkingPlanStrip.tsx', {
  react, 'react/jsx-runtime': jsx, '../../ui/icons': icon, '../styles/task-working-plan-strip.css': {},
  '../../app/hooks/useMotionAllowed': { useMotionAllowed: () => true },
});
const { TaskWorkspaceView } = loadComponent('./TaskWorkspaceView.tsx', {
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
  '../drawer/ConversationScene': { ConversationSceneDrawer: nothing },
  './TaskEvidenceInspector': { TaskEvidenceInspector },
  '../coordination/CoordinationDecision': { CoordinationDecision: () => null },
  '../coordination/CoordinationLog': { CoordinationLog: () => null },
  '../matter/MatterPrimitives': { MatterLineage: nothing },
  '../matter/matterState': { createMatterOperationIds: () => ({}) },
  './TaskBranchLineage': lineage,
  './TaskWorkingPlanStrip': { TaskWorkingPlanStrip },
  './frozenTaskModel': { frozenTaskModel },
  '../styles/bot-task-workspace.css': {}, '../styles/bot-touchbar.css': {},
});

const plan = {
  epoch: 1, revision: 2, updatedAt: '2026-11-27T00:00:00Z', total: 1, completed: 0, blocked: 0,
  steps: [{ title: 'Verify', status: 'in_progress' }],
};
const models = [{ id: 'worker-option', model: 'opus-4-6', label: 'Claude Opus 4.6', defaultReasoningEffort: 'medium' }];
function render(epoch = 1, worker?: Record<string, string>, locale = 'en-US', deliveryBinding?: object,
  failure?: { code: string; message?: string }) {
  const session = readDrawerSession({
    sessionId: 'task', conversationId: 'worker', followUpEpoch: epoch, status: failure ? 'failed' : 'running', workingPlan: plan, deliveryBinding,
    origin: { modelSelection: { worker } }, report: { taskBrief: 'Verify the release', failure },
  });
  return renderToStaticMarkup(createElement(TaskWorkspaceView, {
    workspaceId: 'project', workspacePath: '/workspace', sessionId: 'task', session, title: 'Release task', titleId: 'task-title',
    taskReport: { detail: session, state: 'ready' }, profile: { displayName: 'Bot' }, models,
    inspectorId: 'inspector', inspectorTab: failure ? 'brief' : 'coordination', i18n: createI18n(locale), isZh: locale === 'zh-CN',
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
  for (const [locale, label] of [
    ['zh-CN', 'Git 查询路径不存在或无法读取'],
    ['en-US', 'Git query path does not exist or cannot be read'],
  ]) {
    const markup = render(1, undefined, locale, undefined, failure);
    assert.ok(markup.includes(`class="bot-task-notice-text">${label}</span>`));
    assert.ok(markup.includes(`class="bot-inspector-brief-text">${failure.message}</p>`));
    assert.ok(markup.includes(`class="bot-inspector-code">${failure.code}</code>`));
  }
});

test('unknown failure codes get a localized banner and preserve the original diagnostic in Details', () => {
  for (const [code, message] of [
    ['legacy_worker_error', 'The delegated task ended before the host could confirm completion.'],
    ['constructor', 'Original diagnostic message'],
  ]) {
    for (const [locale, label] of [
      ['zh-CN', '子任务在完成确认前中断，请点击「详情」查看失败码与记录'],
      ['en-US', 'The delegated task ended before completion could be confirmed. Open Details for the failure code and diagnostic message.'],
    ]) {
      const markup = render(1, undefined, locale, undefined, { code, message });
      assert.ok(markup.includes(`class="bot-task-notice-text">${label}</span>`));
      assert.ok(markup.includes(`class="bot-inspector-brief-text">${message}</p>`));
      assert.ok(markup.includes(`class="bot-inspector-code">${code}</code>`));
    }
  }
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
  });
  assert.match(markup, /class="task-branch-lineage-trigger".*PeerAgent\/dev\/0\.1\.0@1bf19de8.*feat\/git-pill.*bot-task-conversation-stage/s);
  assert.match(markup, /<dt>Branching baseline<\/dt>.*title="1bf19de88496bddb5715286d98a8813964db8ff7"/s);
  assert.match(markup, /<dt>Worktree path<\/dt><dd><code title="\/tmp\/worker">\/tmp\/worker<\/code>/);
});

test('task failures report concurrent state changes and show the details action', () => {
  const failure = { code: 'BACKGROUND_VERSION_CHANGED' };
  const en = render(1, undefined, 'en-US', undefined, failure);
  assert.match(en, /State changed concurrently during execution.*>Details<\/button>/);
  const zh = render(1, undefined, 'zh-CN', undefined, failure);
  assert.match(zh, /执行期间状态发生并发变更.*>详情<\/button>/);
});
