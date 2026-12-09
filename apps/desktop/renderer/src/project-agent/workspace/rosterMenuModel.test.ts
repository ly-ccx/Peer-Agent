import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { buildRosterMenu, buildTeamMenu, directoryOpenLabel, type RosterMenuModelInput } from './rosterMenuModel.ts';
import { placeCascade, placeFixed } from './rosterPopoverPlacement.ts';

function ids(input: RosterMenuModelInput) {
  return buildRosterMenu(input).flatMap((entry) => (entry.kind === 'action' ? [entry.id] : []));
}

const project: RosterMenuModelInput = {
  kind: 'bot',
  pinned: false,
  pinIndex: -1,
  pinCount: 1,
  unread: 2,
  teamCount: 2,
  currentTeamTitle: '核心研发',
  hasPath: true,
  platform: 'darwin',
  zh: true,
};

test('a project bot menu includes conversation, team, directory, and delete actions', () => {
  const menu = ids(project);
  assert.deepEqual(menu, [
    'new-chat',
    'toggle-pin',
    'mark-read',
    'settings',
    'brain',
    'move-team',
    'open-folder',
    'copy-path',
    'delete',
  ]);
  assert.ok(menu.length >= 7);
  const team = buildRosterMenu(project).find((entry) => entry.kind === 'action' && entry.id === 'move-team');
  assert.equal(team?.kind === 'action' && team.cascade, true);
  assert.equal(team?.kind === 'action' && team.tail, '核心研发');
  assert.equal(buildRosterMenu(project).find((entry) => entry.kind === 'action' && entry.id === 'open-folder')?.kind === 'action'
    ? (buildRosterMenu(project).find((entry) => entry.kind === 'action' && entry.id === 'open-folder') as { label: string }).label
    : '', '在访达中打开目录');
});

test('pin movement is offered only when several pins exist and is disabled at the ends', () => {
  const middle = ids({ ...project, pinned: true, pinIndex: 1, pinCount: 3, unread: 0, teamCount: 0, hasPath: false });
  assert.deepEqual(middle.filter((id) => id.startsWith('move-') || id === 'toggle-pin'), ['toggle-pin', 'move-earlier', 'move-later']);
  const first = buildRosterMenu({ ...project, pinned: true, pinIndex: 0, pinCount: 2 });
  const earlier = first.find((entry) => entry.kind === 'action' && entry.id === 'move-earlier');
  const later = first.find((entry) => entry.kind === 'action' && entry.id === 'move-later');
  assert.equal(earlier?.kind === 'action' && earlier.disabled, true);
  assert.equal(later?.kind === 'action' && later.disabled, false);
  const end = buildRosterMenu({ ...project, pinned: true, pinIndex: 2, pinCount: 3 });
  assert.equal(end.find((entry) => entry.kind === 'action' && entry.id === 'move-later')?.kind === 'action'
    && (end.find((entry) => entry.kind === 'action' && entry.id === 'move-later') as { disabled?: boolean }).disabled, true);
  assert.equal(ids({ ...project, pinned: true, pinIndex: 0, pinCount: 1 }).includes('move-earlier'), false);
});

test('the global Peer menu hides grouping, directory, and delete actions', () => {
  const menu = ids({ ...project, global: true, hasPath: true, teamCount: 3, unread: 1 });
  assert.equal(menu.includes('delete'), false);
  assert.equal(menu.includes('open-folder'), false);
  assert.equal(menu.includes('copy-path'), false);
  assert.equal(menu.includes('move-team'), false);
  assert.ok(menu.includes('new-chat'));
  assert.ok(menu.includes('settings'));
  assert.ok(menu.includes('brain'));
  assert.ok(menu.includes('mark-read'));
});

test('a group menu is only the group actions', () => {
  const menu = ids({ kind: 'group', pinned: true, pinIndex: 0, pinCount: 2, zh: true });
  assert.deepEqual(menu, ['new-chat', 'toggle-pin', 'move-earlier', 'move-later', 'edit-group', 'archive']);
  assert.equal(buildRosterMenu({ kind: 'group', pinned: false, pinIndex: -1, pinCount: 0, zh: true })
    .find((entry) => entry.kind === 'action' && entry.id === 'new-chat')?.kind === 'action'
    ? (buildRosterMenu({ kind: 'group', pinned: false, pinIndex: -1, pinCount: 0, zh: false })
      .find((entry) => entry.kind === 'action' && entry.id === 'new-chat') as { label: string }).label
    : '', 'New group topic');
});

test('unread, teams, and a missing directory each add or remove only their own rows', () => {
  assert.equal(ids({ ...project, unread: 0 }).includes('mark-read'), false);
  assert.equal(ids({ ...project, teamCount: 0 }).includes('move-team'), false);
  const noPath = ids({ ...project, hasPath: false });
  assert.equal(noPath.includes('open-folder'), false);
  assert.equal(noPath.includes('copy-path'), false);
  assert.ok(noPath.includes('delete'));
});

test('directory labels follow the platform and the team cascade marks the current group', () => {
  assert.equal(directoryOpenLabel('win32', true), '在资源管理器中打开目录');
  assert.equal(directoryOpenLabel('other', false), 'Open project folder');
  assert.deepEqual(buildTeamMenu([{ id: 'core', title: '核心研发' }, { id: 'ops', title: '运维' }], 'ops', true), [
    { id: 'core', label: '核心研发', selected: false },
    { id: 'ops', label: '运维', selected: true },
    { id: null, label: '不归属任何分组', selected: false },
  ]);
  assert.equal(buildTeamMenu([], null, false).at(-1)?.selected, true);
});

test('popovers clamp to the viewport and the cascade flips toward the open side', () => {
  assert.deepEqual(placeFixed({ x: 4000, y: -20 }, { width: 232, height: 300 }, { width: 800, height: 600 }), {
    left: 560,
    top: 8,
  });
  const flipped = placeCascade({ left: 900, right: 1132 }, 180, { width: 196, height: 160 }, { width: 1200, height: 800 });
  assert.equal(flipped.flipped, true);
  assert.equal(flipped.left, 698);
  const open = placeCascade({ left: 20, right: 252 }, 40, { width: 196, height: 80 }, { width: 1200, height: 800 });
  assert.equal(open.flipped, false);
  assert.equal(open.left, 258);
});

test('the peek card stays read-only and the roster no longer shows the old timestamp menu', () => {
  const peek = readFileSync(new URL('./RosterPeekCard.tsx', import.meta.url), 'utf8');
  const roster = readFileSync(new URL('./WorkspaceRoster.tsx', import.meta.url), 'utf8');
  assert.equal(peek.includes('menuitem'), false);
  assert.equal(peek.includes('toLocaleString'), false);
  assert.equal(roster.includes('toLocaleString'), false);
  assert.equal(roster.includes('置顶到顶部大头像区'), false);
});
