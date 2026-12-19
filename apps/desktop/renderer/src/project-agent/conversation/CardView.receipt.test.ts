import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import ts from 'typescript';
import { createI18n } from '@peer-agent/i18n';
import { accessLevelMenuDescription, accessLevelTitle } from '../../chat/state/preferences.ts';
import { PROJECT_CREATION_CAPABILITY, isProjectCreationCapability } from '../state/globalConcierge.ts';
import { approvalPresentation } from './approvalPresentation.ts';
import { approvalCardReceipt, cardDecisionKey } from '../state/cardDecisionReceipt.ts';
import * as recoveryPresentation from '../state/recoveryPresentation.ts';
import type { BotChatCard } from '../state/botConversationState.ts';

type Element = { type: unknown; props: Record<string, unknown> };
const jsx = { jsx: (type: unknown, props: Record<string, unknown>): Element => ({ type, props }),
  jsxs: (type: unknown, props: Record<string, unknown>): Element => ({ type, props }) };
const source: BotChatCard = { cardId: 'card:approval:a', kind: 'approval', content: 'read image',
  resolvedState: 'open', refs: { approvalId: 'a', capabilityId: 'local.image.read' },
  actions: ['allow', 'task', 'deny', 'cancel'].map(id => ({ id })) };
const i18n = createI18n('zh-CN');
const output: { CardView?: (props: Record<string, unknown>) => Element } = {};
let hook = 0;
let states: unknown[] = [];
const modules: Record<string, unknown> = {
  react: { useId: () => 'disclosure', useState: () => [states[hook++], () => {}], useRef: () => ({ current: false }), useContext: () => null },
  'react/jsx-runtime': jsx,
  '../ExecutorIcon': { FrozenExecutorBadge: 'frozen-executor' },
  '../state/globalConcierge': { PROJECT_CREATION_CAPABILITY, isProjectCreationCapability },
  '../state/cardDecisionReceipt': { approvalCardReceipt, cardDecisionKey },
  '../state/recoveryPresentation': recoveryPresentation,
  '../../ui/resources/useResourceState': { useResourceRead: () => ({}) },
  '../state/useTaskReport': { useTaskReport: () => ({ detail: null }) },
  '../state/useInputRecovery': {}, '../../clientApi': {},
  '../../chat/components/markdown/MarkdownMessage': { MarkdownMessage: 'markdown' },
  '../../ui/icons': { PeerIcon: 'icon' },
  '../state/botConversationState': {}, '../state/replyRecoveryState': { budgetFailureDetail: () => null }, '../state/cardActionError': {},
  './HandoffCardView': { HandoffCardView: 'handoff' },
  './CompletionReview': { CompletionReview: 'review' }, './BotInputContext': { BotInputContext: {} },
  './useQuestionDismissal': { useQuestionDismissal: () => ({ present: true }) },
  './useCardPresence': { useCardPresence: (cards: BotChatCard[]) => ({ visible: cards, close() {} }) },
  '../workspace/VaultApproval': { ApprovalRuleLink: 'rule-link', VaultApproval: 'vault-approval' },
  './approvalPresentation': { approvalPresentation },
  './ApprovalCardChrome': { ApprovalCardFooter: 'approval-footer', allowOnceLabel: (_: boolean, highRisk: boolean) => highRisk ? '确认并允许这一次' : '仅允许这一次',
    singleApprovalScope: () => '仅本次操作生效' },
  './ApprovalReceipt': { ApprovalReceipt: 'receipt' },
  './DirectApprovalReview': { DirectApprovalReview: 'direct-review', ProjectCreationReview: 'creation-review',
    projectCreationReview: (review: string | undefined) => review ? { path: '/tmp/project' } : null },
};
runInNewContext(ts.transpileModule(readFileSync(new URL('./CardView.tsx', import.meta.url), 'utf8'), {
  compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
}).outputText, { exports: output, require(id: string) {
  if (id in modules) return modules[id]; throw new Error(id);
} });
function render(card: BotChatCard, workspaceId = 'w', result: unknown = {
  approval: { workspaceId: 'w', approvalId: 'a', state: 'approved' },
}, actionsReady = true): Element {
  const factual = approvalCardReceipt('w', source, result);
  states = [false, '', '', false, factual ? { key: `w:${cardDecisionKey(source)}`, source, card: factual } : null, null, null];
  hook = 0;
  assert.ok(output.CardView);
  const list = output.CardView({ workspaceId, cards: [card], i18n, actionsReady });
  const children = list.props.children as Element[];
  const item = children[0]; assert.ok(typeof item.type === 'function');
  return item.type(item.props) as Element;
}
function buttons(node: unknown): number {
  if (Array.isArray(node)) return node.reduce((sum, child) => sum + buttons(child), 0);
  if (!node || typeof node !== 'object') return 0;
  const element = node as Element;
  return (element.type === 'button' ? 1 : 0) + buttons(element.props?.children);
}

test('a factual approval receipt survives an equal pending projection with a new object identity', () => {
  const card = structuredClone(source);
  assert.notEqual(card, source);
  const tree = render(card);
  assert.equal(tree.type, 'receipt');
  assert.equal(buttons(tree), 0);
});
test('changed challenge, changed scope and missing host proof cannot reuse a cached receipt', () => {
  assert.equal(buttons(render({ ...source, refs: { ...source.refs, approvalId: 'new' } })), 4);
  assert.equal(buttons(render(structuredClone(source), 'another-workspace')), 4);
  assert.equal(buttons(render(structuredClone(source), 'w', { ok: true })), 4);
});
test('new terminal source facts win over the local receipt', () => {
  const tree = render({ ...source, resolvedState: 'resolved', resolution: { state: 'denied' }, actions: [] });
  assert.equal(tree.type, 'receipt');
  assert.equal((tree.props.card as BotChatCard).resolution?.state, 'denied');
});


test('cached pending actions retain their presentation and are disabled until a live read', () => {
  const tree = render(source, 'w', { ok: true }, false);
  assert.equal(buttons(tree), 4);
  const controls = (node: unknown): Element[] => Array.isArray(node)
    ? node.flatMap(controls)
    : node && typeof node === 'object' && 'props' in node
      ? (node as Element).type === 'button' ? [node as Element] : controls((node as Element).props.children)
      : [];
  assert.equal(controls(tree).every(button => button.props.disabled), true);
});


test('project creation exposes only the single-use decisions and retains its read-only review', () => {
  const creation: BotChatCard = {
    ...source, cardId: 'card:approval:creation', approvalReview: '{}',
    refs: { approvalId: 'creation', capabilityId: PROJECT_CREATION_CAPABILITY, turnId: 'turn', toolCallId: 'tool' },
    actions: ['allow', 'allow_task', 'reject', 'cancel'].map(id => ({ id })),
  };
  assert.equal(buttons(render(creation)), 3);
  const settled = render({ ...creation, resolvedState: 'resolved', resolution: { state: 'approved' }, actions: [] });
  assert.equal(settled.type, 'section');
  assert.equal(buttons(settled), 0);
});

test('an external engine creation approval uses the same bind card and open review', () => {
  assert.equal(isProjectCreationCapability('local.peer_control.global_bot_create'), true);
  assert.equal(isProjectCreationCapability('local.shell.exec'), false);
  const creation: BotChatCard = {
    ...source, cardId: 'card:approval:external', content: 'local.peer_control.global_bot_create', approvalReview: '{}',
    refs: { approvalId: 'external', capabilityId: 'local.peer_control.global_bot_create', turnId: 'turn', toolCallId: 'tool' },
    actions: ['allow', 'allow_task', 'reject', 'cancel'].map(id => ({ id })),
  };
  const tree = render(creation);
  const serialized = JSON.stringify(tree);
  assert.equal(buttons(tree), 3);
  assert.match(serialized, /bot-project-creation-approval/);
  assert.match(serialized, /creation-review/);
  assert.match(serialized, /仅此一次批准/);
  assert.match(serialized, /拒绝/);
  assert.doesNotMatch(serialized, /local\.peer_control\.global_bot_create/);
});

test('worker approval uses the legacy decision route with only the host-supported actions', () => {
  const review = JSON.stringify({ tool: 'bash', arguments: { command: 'pwd', cwd: '/task/worktree' },
    riskLevel: 'L1_local_read', reasonCode: 'approval_required_no_os_sandbox' });
  const worker: BotChatCard = {
    ...source, content: 'Check worktree', approvalReview: review, policyRevision: 'bot:w:c:2',
    refs: { approvalId: 'worker', sessionId: 'session', toolCallId: 'call', capabilityId: 'local.shell.exec' },
    actions: [
      { id: 'allow', channel: 'project-agent:decide-approval', payload: { approvalId: 'worker', decision: 'approve', duration: 'once' } },
      { id: 'allow_task', channel: 'project-agent:decide-approval', payload: { approvalId: 'worker', decision: 'approve', duration: 'task' } },
      { id: 'reject', channel: 'project-agent:decide-approval', payload: { approvalId: 'worker', decision: 'reject', duration: 'denied' } },
    ],
    allowedDecisions: ['allow_once', 'deny'],
  };
  const tree = render(worker);
  const serialized = JSON.stringify(tree);
  assert.equal(buttons(tree), 2);
  assert.ok(serialized.includes('仅允许这一次'));
  assert.ok(serialized.includes('拒绝'));
  assert.ok(serialized.includes('direct-review'));
  assert.ok(serialized.includes('运行本地终端命令'));
  assert.ok(serialized.includes('无 OS 沙箱'));
  assert.ok(serialized.includes('仅本次操作生效'));
  assert.ok(serialized.indexOf('data-action":"reject"') < serialized.indexOf('data-action":"allow"'));
  assert.ok(serialized.includes('/task/worktree'));
  assert.ok(serialized.includes('L1_local_read'));
  assert.ok(serialized.includes('approval_required_no_os_sandbox'));
  assert.ok(!serialized.includes('vault-approval'));
  assert.ok(!serialized.includes('本任务重复此操作'));

  const repeatable = render({ ...worker, allowedDecisions: ['allow_once', 'allow_task', 'deny'] });
  assert.equal(buttons(repeatable), 3);
  assert.match(JSON.stringify(repeatable), /本任务重复此操作/);
  assert.doesNotMatch(JSON.stringify(repeatable), /仅本次操作生效/);

  const legacy = render({ ...worker, content: 'local.shell.exec', approvalReview: undefined, allowedDecisions: ['deny'] });
  assert.equal(buttons(legacy), 1);
  assert.match(JSON.stringify(legacy), /缺少可审核命令详情/);
});

test('full access discloses the worktree and OS isolation boundary in both locales', () => {
  assert.match(accessLevelTitle('full_local', true), /符合规则.*工作目录.*重新签署后的复核.*没有操作系统级的文件隔离保护/);
  assert.match(accessLevelTitle('full_local', false), /admitted.*worktree.*reissue checks.*lack OS filesystem isolation/);
});

test('full access dropdown menu description stays compact with OS isolation disclosure while segments keep full copy', () => {
  const zhMenu = accessLevelMenuDescription('full_local', true);
  const enMenu = accessLevelMenuDescription('full_local', false);
  assert.match(zhMenu, /无系统级隔离/);
  assert.match(enMenu, /no OS isolation/i);
  assert.ok(zhMenu.length < accessLevelTitle('full_local', true).length);
  assert.ok(enMenu.length < accessLevelTitle('full_local', false).length);
  assert.equal(accessLevelMenuDescription('ask_before_local', true), accessLevelTitle('ask_before_local', true));
  assert.equal(accessLevelMenuDescription('session_local', false), accessLevelTitle('session_local', false));

  const controlSource = readFileSync(new URL('../BotAccessControl.tsx', import.meta.url), 'utf8');
  assert.match(controlSource, /description:\s*accessLevelMenuDescription\(level,\s*isZh\)/);
  assert.match(controlSource, /<p>\{level \? accessLevelTitle\(level,\s*isZh\) :/);

  const styleSource = readFileSync(new URL('../styles/bot-access-control.css', import.meta.url), 'utf8');
  assert.match(styleSource, /\.bot-access-picker \.pa-dropdown-list\s*\{[^}]*max-height:\s*none;[^}]*overflow:\s*visible;/);
});

test('the managed-worktree card renders one reason and one next action without spilling host prose', () => {
  const tree = render({
    cardId: 'card:agent_unavailable:acp', kind: 'agent_unavailable', content: 'permission denied: /private/fixture',
    meta: { errorCode: 'acp_permission_interrupted', diagnostic: { denialReasonCode: 'managed_worktree_write_denied' } },
    actions: [{ id: 'retry' }],
  });
  const visible = JSON.stringify(tree);
  assert.equal(visible.match(/受管工作树的直接写入已被阻止/g)?.length, 1);
  assert.match(visible, /请通过任务书与其执行者继续协作/);
  assert.match(visible, /继续尝试/);
  assert.doesNotMatch(visible, /\/private\/fixture|主机器人本次回复未完成|代理暂时无法处理这条消息/);
});

test('ACP payload card shows the tool and verified relative target with no raw engine content', () => {
  const tree = render({
    cardId: 'payload', kind: 'agent_unavailable', content: 'engine details: /tmp/private.md',
    meta: { errorCode: 'acp_permission_interrupted', diagnostic: {
      denialReasonCode: 'protected_payload_denied', deniedTool: 'file_edit', deniedToolName: 'write_file',
      deniedTargetCategory: 'credential_payload', deniedTargetSummary: 'docs/guide.md',
    } },
  });
  const visible = JSON.stringify(tree);
  assert.match(visible, /高置信凭据/);
  assert.match(visible, /write_file/);
  assert.match(visible, /docs\/guide\.md/);
  assert.doesNotMatch(visible, /protected_payload_denied|\/tmp\/private\.md|engine details/);
});

test('session handoff cards cannot use the generic chat answer renderer, even with a legacy action', () => {
  const card: BotChatCard = { kind: 'question', cardId: 'card:question:s:handoff_conflict-old', content: 'legacy',
    actions: [{ id: 'answer', channel: 'project-agent:submit-input', payload: { text: '合回改动' } }] };
  assert.equal(render(card).type, 'handoff');
});
