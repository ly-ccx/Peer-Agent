import assert from 'node:assert/strict';
import test from 'node:test';
import type { ProjectAgentActivity, MatterList, MatterSummary, TaskOverviewItem } from '@peer-agent/protocol';
import { normalizeBotMessage } from './botConversationState.ts';
import { indexBotWork } from './botWorkState.ts';
import { readDrawerSession } from './drawerState.ts';
import {
  workPanelActivity,
  workPanelCards,
  workPanelGroups,
  workHistoryChains,
  canResumeArchivedSession,
  workPanelMaterialSections,
  workPanelMaterials,
  workPanelNeedsUser,
} from './botWorkPanelState.ts';

const session = (sessionId: string, parentSessionId?: string, status = 'running') => readDrawerSession({
  sessionId, planId: `plan-${sessionId}`, title: `Task ${sessionId}`, status,
  origin: { anchorMessageId: 'input-1', ...(parentSessionId ? { parentSessionId } : {}) },
})!;
const overview = (id: string, openPath?: string): TaskOverviewItem => ({
  taskId: `plan-${id}`, source: 'goal_plan', actionRight: 'peer_advancing', nextAction: 'none',
  title: `Task ${id}`, statusLabel: 'Running', actionLabel: '', planSteps: [{ taskId: 'step', title: 'Create file', status: 'completed',
    artifacts: [{ ref: `artifact-${id}`, kind: 'file', label: 'result.md', actionLabel: 'Open', ...(openPath ? { openPath } : {}) }] }],
});

const matter = (id: string, status: MatterSummary['status'], extra: Partial<MatterSummary> = {}): MatterSummary => ({
  matterId: id, title: id, number: 1, status, revision: 1, briefRevision: 1, needsYou: false,
  waitReason: null, cancelReason: null, cancelSettling: false, lastEffectiveChangeAt: '2026-12-02T10:00:00Z', ...extra,
});

const list = (extra: Partial<MatterList>): MatterList => ({
  needsYou: [], active: [], delivered: [], cancelled: [], activeCount: 0, cancelledCount: 0,
  needsYouCursor: null, activeCursor: null, deliveredCursor: null, cancelledCursor: null, ...extra,
});

test('scoped dispatch enters immediately and shares a lane with Matter; host-owned children stay in detail', () => {
  const item = matter('brief', 'in_progress');
  const dispatch = { ...session('plain'), title: item.title, updatedAt: '2026-12-02T10:00:01Z' };
  const child = { ...session('child'), matterId: item.matterId };
  const index = indexBotWork([dispatch, { ...dispatch }, child, session('queued', undefined, 'queued')], true);
  assert.deepEqual(workPanelGroups(list({ active: [item] }), index).doing.map(row => row.id),
    ['session:plain', 'matter:brief', 'session:queued']);
  assert.deepEqual(workPanelGroups(null, index).doing.map(row => row.sessionId), ['plain', 'queued']);
  assert.deepEqual(workPanelGroups(list({ active: [item] }), indexBotWork([], true)).doing.map(row => row.matterId), ['brief']);
  assert.deepEqual(workPanelGroups(null, { ...index, available: false }), { needsYou: [], doing: [], closed: [] });
});

test('deduplication and authoritative timestamps apply before preview and counts', () => {
  const stale = matter('brief', 'in_progress');
  const current = matter('brief', 'waiting', { needsYou: true, revision: 2 });
  const index = indexBotWork([
    { ...session('success', undefined, 'accepted'), updatedAt: '2026-12-02T10:00:02Z' },
    { ...session('failure', undefined, 'failed'), updatedAt: '2026-12-02T10:00:01Z' },
    session('cancel', undefined, 'cancelled'),
  ], true);
  const groups = workPanelGroups(list({
    active: [stale], needsYou: [current, current], delivered: [matter('delivery', 'delivered')],
  }), index);
  assert.deepEqual(groups.needsYou.map(row => [row.id, row.status]), [['matter:brief', 'attention']]);
  assert.deepEqual(groups.doing, []);
  assert.deepEqual(groups.closed.map(row => row.status), ['delivered', 'failed', 'delivered', 'cancelled']);
});

test('pending questions and approvals link back to their source; resolved cards disappear', () => {
  const card = (cardId: string, kind: string, sessionId?: string, resolvedState?: string) => ({
    cardId, kind, content: cardId, refs: { sessionId }, resolvedState, actions: [{ id: 'respond', kind: 'answer', label: 'Respond' }],
  });
  const messages = [normalizeBotMessage({ id: 'question-message', kind: 'agent_reply', role: 'assistant', cards: [
    card('question', 'question', 'child'), card('approval', 'approval'), card('settled', 'approval'),
  ] })!, normalizeBotMessage({ id: 'receipt', kind: 'agent_reply', role: 'assistant', cards: [card('settled', 'approval', undefined, 'resolved')] })!];
  const cards = workPanelCards(messages);
  assert.deepEqual(cards.map(({ cardId, messageId }) => [cardId, messageId]), [['question', 'question-message'], ['approval', 'question-message']]);
  const index = indexBotWork([session('parent'), session('child', 'parent'), session('old', undefined, 'failed')], true);
  const groups = workPanelGroups(null, index, cards, [{ grantId: 'grant', items: [{ sessionId: 'old' }] }]);
  assert.deepEqual(groups.needsYou.map(row => [row.id, row.target.kind]), [['card:approval', 'card'], ['session:child', 'card'], ['session:old', 'grant']]);
  assert.equal(groups.doing.length, 1);
  assert.equal(groups.closed.length, 0);
});

test('a linked decision stays reachable when its Matter page is unavailable', () => {
  const child = { ...session('child'), matterId: 'brief' };
  const index = indexBotWork([child], true);
  const card = { id: 'approval', messageId: 'message', cardId: 'approval', content: 'Approve?', timestamp: '', sessionId: child.sessionId };
  assert.deepEqual(workPanelGroups(null, index, [card]).needsYou.map(row => [row.id, row.target.kind]), [['session:child', 'card']]);
  const ready = workPanelGroups(list({ active: [matter('brief', 'in_progress')] }), index, [card]);
  assert.deepEqual(ready.needsYou.map(row => [row.id, row.target.kind]), [['session:child', 'card']]);
  assert.deepEqual(ready.doing.map(row => [row.id, row.target.kind]), [['matter:brief', 'matter']]);
});

test('only the host follow-up owner can turn a technical result into a human request', () => {
  const result = session('result', undefined, 'result_ready');
  assert.equal(workPanelNeedsUser({ ...result, followUp: { owner: 'bot', inCurrentList: true, reason: 'awaiting_acceptance_technical' } }), false);
  assert.equal(workPanelNeedsUser({ ...result, followUp: { owner: 'user', inCurrentList: true, reason: 'awaiting_human_gate' } }), true);
});

test('attention comes from running public activity rather than completed text', () => {
  const activity: ProjectAgentActivity = { workspaceId: 'bot', conversationId: 'conversation', turnId: 'turn',
    revision: 1, startedAt: '2026-11-01T00:00:00Z', phase: 'tool', replyTo: [], replyText: '', segments: [] };
  assert.equal(workPanelActivity([{ type: 'activity', activity }]), activity);
  assert.equal(workPanelActivity([{ type: 'activity', activity: { ...activity, phase: 'done', replyText: 'Still working' } }]), undefined);
  assert.equal(workPanelActivity([]), undefined);
});

test('material scope keeps identical paths in separate task contexts separate', () => {
  const index = indexBotWork([session('one'), session('two')], true);
  const materials = workPanelMaterials('bot', index, [overview('one', '/workspace/result.md'), overview('two', '/workspace/result.md')], []);
  assert.equal(materials.length, 2);
  assert.deepEqual(materials.map(row => row.reference?.task?.sessionId), ['one', 'two']);
  assert.equal(new Set(materials.map(row => row.id)).size, 2);
});

test('registered output survives later reads; prose paths never create materials', () => {
  const index = indexBotWork([], true);
  const written = normalizeBotMessage({ id: 'one', kind: 'agent_reply', role: 'assistant', content: '/workspace/imagined.png',
    resourceReferences: [{ path: '/workspace/result.md', tool: 'write_file' }] })!;
  const read = normalizeBotMessage({ id: 'two', kind: 'agent_reply', role: 'assistant',
    resourceReferences: [{ path: '/workspace/result.md', tool: 'read_file' }] })!;
  const materials = workPanelMaterials('bot', index, [], [written, read]);
  assert.equal(materials.length, 1);
  assert.equal(materials[0].source, 'output');
  assert.equal(materials[0].reference?.path, '/workspace/result.md');
});

test('formal artifacts and written files are separate from process-only reads', () => {
  const read = normalizeBotMessage({ id: 'files', kind: 'agent_reply', role: 'assistant', resourceReferences: [
    { path: 'notes.md', tool: 'read_file' }, { path: 'changed.md', tool: 'edit_file' },
  ] })!;
  const sections = workPanelMaterialSections(workPanelMaterials('bot', indexBotWork([session('one')], true), [overview('one')], [read]));
  assert.deepEqual(sections.outputs.map(item => item.source).sort(), ['artifact', 'output']);
  assert.deepEqual(sections.references.map(item => item.label), ['notes.md']);
});

test('artifacts without a confirmed path retain preview provenance without inventing a file', () => {
  const index = indexBotWork([session('one')], true);
  const material = workPanelMaterials('bot', index, [overview('one')], [])[0];
  assert.equal(material.reference, undefined);
  assert.equal(material.sessionId, 'one');
  assert.equal(material.source, 'artifact');
});

test('a local persistence blocker retains the host Bot responsibility through the drawer and current work projection', () => {
  const row = readDrawerSession({ sessionId: 'local', planId: 'plan', status: 'failed',
    followUp: { owner: 'bot', inCurrentList: true, reason: 'local_persistence_failed' }, origin: { anchorMessageId: 'input' } })!;
  assert.equal(row.followUp?.reason, 'local_persistence_failed');
  assert.equal(workPanelNeedsUser(row), false);
  const current = workPanelGroups(null, indexBotWork([row], true));
  assert.deepEqual(current.closed.map(row => row.id), ['session:local']);
});

test('a Bot-owned follow-up waits in progress until an actual decision arrives', () => {
  const waiting = readDrawerSession({ sessionId: 'follow-up', status: 'waiting_user',
    followUp: { owner: 'bot', inCurrentList: true, reason: 'technical_block' } })!;
  const index = indexBotWork([waiting], true);
  assert.equal(workPanelGroups(null, index).doing[0].status, 'waiting');
  const card = { id: 'c', messageId: 'm', cardId: 'c', sessionId: waiting.sessionId, content: 'Which?', timestamp: '' };
  const groups = workPanelGroups(null, index, [card]);
  assert.equal(groups.doing.length, 0);
  assert.equal(groups.needsYou[0].status, 'attention');
});

test('direct approval and settled tool steps stay in their reply through work projection changes', () => {
  const directCard = { cardId: 'approval:direct', kind: 'approval', content: 'Write file',
    refs: { approvalId: 'direct', toolCallId: 'write', turnId: 'main-turn' },
    actions: [{ id: 'allow', channel: 'project-agent:decide-approval', payload: { approvalId: 'direct' } }] };
  const workerCard = { ...directCard, cardId: 'approval:worker', content: 'Approve worker plan',
    refs: { approvalId: 'worker', toolCallId: 'plan', turnId: 'worker-turn', sessionId: 'child' } };
  const reply = (cards: readonly unknown[]) => normalizeBotMessage({ id: 'main-reply', kind: 'agent_reply',
    turnId: 'main-turn', cards, directSteps: [
      { toolCallId: 'read', tool: 'read_file', action: 'read_file', status: 'succeeded', target: 'notes.md' },
      { toolCallId: 'write', tool: 'write_file', action: 'write_file', status: 'succeeded', target: 'notes.md' },
    ] })!;
  const work = [session('independent'), { ...session('child'), matterId: 'brief' }];
  const active = list({ active: [matter('brief', 'in_progress')] });
  const states = [
    { matterList: active, index: indexBotWork(work, true), expected: ['matter:brief', 'session:child', 'session:independent'] },
    { matterList: null, index: indexBotWork(work, true), expected: ['session:child', 'session:independent'] },
    { matterList: null, index: indexBotWork(work, false), expected: ['session:child'] },
    { matterList: active, index: indexBotWork(work, true), expected: ['matter:brief', 'session:child', 'session:independent'] },
  ];
  for (const { matterList, index, expected } of states) {
    for (const direct of [directCard, { ...directCard, resolvedState: 'resolved' },
      { ...directCard, refs: { ...directCard.refs, approvalId: 'recovered' } }]) {
      const message = reply([direct, workerCard]);
      assert.equal(message.directSteps?.length, 2);
      const cards = workPanelCards([message]);
      assert.deepEqual(cards.map(card => card.id), ['worker']);
      const grouped = workPanelGroups(matterList, index, cards);
      assert.deepEqual(Object.values(grouped).flat().map(row => row.id).sort(), expected);
      assert.ok(grouped.needsYou.every(row => row.target.kind === 'card' && row.target.card.id === 'worker'));
    }
  }
  assert.deepEqual(workPanelGroups(null, indexBotWork([], true), workPanelCards([reply([directCard])])),
    { needsYou: [], doing: [], closed: [] });
  assert.equal(normalizeBotMessage({ id: 'text', kind: 'agent_reply', turnId: 'pure', content: 'Hello.' })?.directSteps, undefined);
});

test('unrelated same-title failures stay separate while host replacements collapse across loaded pages', () => {
  const rows = [
    readDrawerSession({ sessionId: 'first', title: 'same title', status: 'failed', supersededBy: 'second' })!,
    readDrawerSession({ sessionId: 'second', title: 'same title', status: 'failed', supersededBy: 'third' })!,
    readDrawerSession({ sessionId: 'third', title: 'same title', status: 'failed' })!,
    readDrawerSession({ sessionId: 'independent', title: 'same title', status: 'failed' })!,
  ];
  const archive = (sessions: typeof rows) => workHistoryChains(workPanelGroups(null, indexBotWork(sessions, true)).closed);
  assert.equal(archive([rows[0]!, rows[3]!]).length, 2, 'missing successor stays readable');
  const full = archive(rows);
  assert.equal(full.length, 2);
  const chain = full.find(group => group.row.sessionId === 'third');
  assert.deepEqual(chain?.attempts.map(row => row.sessionId), ['first', 'second', 'third']);
  assert.equal(chain?.row.status, 'failed');
  assert.equal(canResumeArchivedSession(rows[1]!), false);
  assert.equal(canResumeArchivedSession({ status: 'paused' }), true);
  assert.equal(canResumeArchivedSession({ status: 'paused', supersededBy: 'third' }), false);
});

test('linked verification_failed session propagates to Matter row without letting superseded attempts mask a fresh run', () => {
  const m = {
    ...matter('m-vf', 'pending', { number: 4 }),
    lifecycleState: 'in_review' as const,
    latestRunHostStatus: 'result_ready',
  };
  const failedSession = readDrawerSession({
    sessionId: 's-vf', matterId: 'm-vf', title: 'Run 5', status: 'result_ready',
    updatedAt: '2026-12-10T01:00:00Z',
    followUp: { owner: 'bot', inCurrentList: true, reason: 'verification_failed' },
  })!;
  const groups = workPanelGroups(list({ active: [m] }), indexBotWork([failedSession], true));
  assert.equal(groups.doing[0]?.status, 'verification_failed');
  assert.equal(groups.doing[0]?.target.kind, 'matter');
  assert.equal(groups.doing[0]?.target.kind === 'matter' ? groups.doing[0].target.workSessions?.[0]?.sessionId : undefined, 's-vf');

  const supersededFail = readDrawerSession({
    sessionId: 's-old', matterId: 'm-vf', title: 'Old run', status: 'result_ready', supersededBy: 's-new',
    updatedAt: '2026-12-10T01:00:00Z',
    followUp: { owner: 'bot', inCurrentList: false, reason: 'verification_failed' },
  })!;
  const freshRun = readDrawerSession({
    sessionId: 's-new', matterId: 'm-vf', title: 'Fresh run', status: 'running',
    updatedAt: '2026-12-10T01:05:00Z',
    followUp: { owner: 'bot', inCurrentList: true, reason: 'live_execution' },
  })!;
  const freshMatter = { ...matter('m-vf', 'in_progress', { number: 4 }), lifecycleState: 'working' as const, latestRunHostStatus: 'running' };
  const freshGroups = workPanelGroups(list({ active: [freshMatter] }), indexBotWork([supersededFail, freshRun], true));
  assert.equal(freshGroups.doing[0]?.status, 'running');
});
