import type { PeerIconName } from '../../ui/icons/PeerIcon';

export type RosterDirectoryPlatform = 'darwin' | 'win32' | 'other';

export type RosterMenuActionId =
  | 'new-chat'
  | 'toggle-pin'
  | 'move-earlier'
  | 'move-later'
  | 'mark-read'
  | 'settings'
  | 'brain'
  | 'move-team'
  | 'open-folder'
  | 'copy-path'
  | 'delete'
  | 'edit-group'
  | 'archive';

export interface RosterMenuModelInput {
  readonly kind: 'bot' | 'group';
  readonly global?: boolean;
  readonly pinned: boolean;
  readonly pinIndex: number;
  readonly pinCount: number;
  readonly unread?: number;
  readonly teamCount?: number;
  readonly currentTeamTitle?: string;
  readonly hasPath?: boolean;
  readonly platform?: RosterDirectoryPlatform;
  readonly zh: boolean;
}

export interface RosterMenuAction {
  readonly kind: 'action';
  readonly id: RosterMenuActionId;
  readonly icon: PeerIconName;
  readonly label: string;
  readonly danger?: boolean;
  readonly disabled?: boolean;
  readonly cascade?: boolean;
  readonly tail?: string;
}

export type RosterMenuEntry = RosterMenuAction | { readonly kind: 'separator' };

export interface RosterTeamChoice {
  readonly id: string | null;
  readonly label: string;
  readonly selected: boolean;
}

function say(zh: boolean, zhText: string, enText: string): string {
  return zh ? zhText : enText;
}

export function rosterDirectoryPlatform(userAgent: string, os = ''): RosterDirectoryPlatform {
  if (os === 'darwin' || /Macintosh|Mac OS X/.test(userAgent)) return 'darwin';
  if (/Windows/.test(userAgent)) return 'win32';
  return 'other';
}

export function directoryOpenLabel(platform: RosterDirectoryPlatform, zh: boolean): string {
  if (platform === 'darwin') return say(zh, '在访达中打开目录', 'Show in Finder');
  if (platform === 'win32') return say(zh, '在资源管理器中打开目录', 'Show in File Explorer');
  return say(zh, '打开项目目录', 'Open project folder');
}

function action(
  id: RosterMenuActionId,
  icon: PeerIconName,
  label: string,
  extra: Omit<RosterMenuAction, 'kind' | 'id' | 'icon' | 'label'> = {},
): RosterMenuAction {
  return { kind: 'action', id, icon, label, ...extra };
}

function compact(entries: readonly RosterMenuEntry[]): readonly RosterMenuEntry[] {
  const out: RosterMenuEntry[] = [];
  for (const entry of entries) {
    if (entry.kind === 'separator' && (out.length === 0 || out[out.length - 1]?.kind === 'separator')) continue;
    out.push(entry);
  }
  if (out[out.length - 1]?.kind === 'separator') out.pop();
  return out;
}

/** Full menu for one roster entry. Callers hide actions they cannot actually perform. */
export function buildRosterMenu(input: RosterMenuModelInput): readonly RosterMenuEntry[] {
  const { zh } = input;
  const entries: RosterMenuEntry[] = [
    action(
      'new-chat',
      'messageSquarePlus',
      input.kind === 'group' ? say(zh, '新开群聊话题', 'New group topic') : say(zh, '新开对话', 'New chat'),
    ),
    action(
      'toggle-pin',
      input.pinned ? 'pinOff' : 'pin',
      input.pinned ? say(zh, '取消置顶', 'Unpin') : say(zh, '置顶到顶部', 'Pin to top'),
    ),
  ];
  if (input.pinned && input.pinCount > 1) {
    entries.push(
      action('move-earlier', 'chevronLeft', say(zh, '向前移动', 'Move earlier'), { disabled: input.pinIndex < 1 }),
      action('move-later', 'chevronRight', say(zh, '向后移动', 'Move later'), { disabled: input.pinIndex >= input.pinCount - 1 }),
    );
  }
  if (input.kind === 'bot' && (input.unread ?? 0) > 0) {
    entries.push(action('mark-read', 'checkCheck', say(zh, '标为已读', 'Mark as read')));
  }
  if (input.kind === 'group') {
    entries.push(
      { kind: 'separator' },
      action('edit-group', 'users', say(zh, '编辑群聊与成员…', 'Edit group and members…')),
      { kind: 'separator' },
      action('archive', 'archive', say(zh, '归档群聊…', 'Archive group…'), { danger: true }),
    );
    return compact(entries);
  }
  entries.push(
    { kind: 'separator' },
    action('settings', 'settings', say(zh, '机器人设置…', 'Bot settings…')),
    action('brain', 'brain', say(zh, '模型、技能与记忆…', 'Model, skills, and memory…')),
  );
  if (!input.global && (input.teamCount ?? 0) > 0) {
    entries.push(action('move-team', 'folder', say(zh, '移动到分组', 'Move to group'), {
      cascade: true,
      tail: input.currentTeamTitle ?? '',
    }));
  }
  if (!input.global) {
    entries.push({ kind: 'separator' });
    if (input.hasPath) {
      entries.push(
        action('open-folder', 'folderOpen', directoryOpenLabel(input.platform ?? 'other', zh)),
        action('copy-path', 'copy', say(zh, '复制项目路径', 'Copy project path')),
      );
    }
    entries.push(
      { kind: 'separator' },
      action('delete', 'trash', say(zh, '删除机器人…', 'Delete bot…'), { danger: true }),
    );
  }
  return compact(entries);
}

export function buildTeamMenu(
  teams: readonly { readonly id: string; readonly title: string }[],
  currentId: string | null,
  zh: boolean,
): readonly RosterTeamChoice[] {
  return [
    ...teams.map((team) => ({ id: team.id, label: team.title, selected: team.id === currentId })),
    { id: null, label: say(zh, '不归属任何分组', 'No group'), selected: currentId == null },
  ];
}

export function teamMenuTitle(zh: boolean): string {
  return say(zh, '选择所属分组', 'Choose a group');
}

const LOCAL_ACTIONS = new Set<RosterMenuActionId>(['toggle-pin', 'move-earlier', 'move-later']);

/** Drop actions the shell cannot perform, then collapse the separators that leaves behind. */
export function availableRosterMenu(
  entries: readonly RosterMenuEntry[],
  available: ReadonlySet<RosterMenuActionId>,
): readonly RosterMenuEntry[] {
  return compact(entries.filter((entry) => entry.kind === 'separator' || LOCAL_ACTIONS.has(entry.id) || available.has(entry.id)));
}
