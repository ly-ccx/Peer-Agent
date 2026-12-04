import { Checkbox } from '../../ui/boolean-controls/Checkbox';
import { PeerIcon } from '../../ui/icons';
import { useState } from 'react';
import { Overlay } from '../../app/components/Overlay';
import { OverflowMenu } from '../../app/components/OverflowMenu';
import { useConfirm } from '../../app/components/ConfirmProvider';
import type { BotListItem, GroupChatView } from '@peer-agent/protocol';
import { WorkspaceAvatar } from './WorkspaceAvatar';
import { clientApi } from '../../clientApi';

export function GroupEditor({
  group,
  bots,
  zh,
  onClose,
  onSaved,
}: {
  group?: GroupChatView;
  bots: readonly BotListItem[];
  zh: boolean;
  onClose: () => void;
  onSaved: (id: string | null) => void;
}) {
  const confirm = useConfirm();
  const heading = group ? (zh ? '编辑群聊' : 'Edit group') : zh ? '新建群聊' : 'New group chat';
  const [title, setTitle] = useState(group?.meta.title ?? '');
  const [members, setMembers] = useState<readonly string[]>(group?.effectiveMembers.map((m) => m.botId) ?? []);
  const [chair, setChair] = useState(group?.meta.coordinatorBotId ?? '');
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  async function submit(archive = false) {
    if (busy) return;
    setBusy(true);
    setError('');
    const details = {
      title: title.trim(),
      memberBotIds: members,
      coordinatorBotId: members.includes(chair) ? chair : members[0],
    };
    const operationId = crypto.randomUUID();
    try {
      const result = group
        ? await (archive
            ? clientApi.projectAgentWorkspaceRequest('group.chat.archive', {
                groupChatId: group.meta.id,
                expectedRevision: group.meta.revision,
                operationId,
              })
            : clientApi.projectAgentWorkspaceRequest('group.chat.update', {
                groupChatId: group.meta.id,
                expectedRevision: group.meta.revision,
                operationId,
                patch: details,
              }))
        : await clientApi.projectAgentWorkspaceRequest('group.chat.create', { operationId, ...details });
      if (!result.ok) throw new Error(result.code);
      onSaved(archive ? null : result.meta.id);
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }
  return (
    <Overlay panelClassName="ws-dialog" ariaLabel={heading} onClose={onClose} onRequestClose={() => !busy}>
      {({ requestClose }) => (
        <form
          onSubmit={(e) => {
            e.preventDefault();
            void submit();
          }}
        >
          <header className="ws-actions">
            <h2>{heading}</h2>
            {group && (
              <OverflowMenu
                zh={zh}
                label={zh ? '管理群聊' : 'Manage group'}
                items={[
                  {
                    key: 'archive',
                    danger: true,
                    disabled: busy,
                    label: zh ? '归档群聊' : 'Archive group',
                    onSelect: async () => {
                      if (
                        await confirm({
                          title: zh ? '归档群聊' : 'Archive group',
                          message: zh ? `归档「${group.meta.title}」？` : `Archive “${group.meta.title}”?`,
                          confirmText: zh ? '归档' : 'Archive',
                          tone: 'danger',
                        })
                      )
                        await submit(true);
                    },
                  },
                ]}
              />
            )}
            <button type="button" aria-label={zh ? '关闭' : 'Close'} onClick={requestClose}>
              <PeerIcon name="close" size={14} />
            </button>
          </header>
          <label>
            {zh ? '群名' : 'Group name'}
            <input
              value={title}
              maxLength={80}
              onChange={(e) => setTitle(e.target.value)}
              required
              data-overlay-autofocus
            />
          </label>
          <p>
            {zh
              ? `选择 2–6 位成员 · 已选 ${members.length} 位`
              : `Choose 2–6 members · ${members.length} selected`}
          </p>
          {bots.map((bot) => (
            <div className="ws-line" key={bot.workspaceId}>
              <label>
                <Checkbox
                  aria-label={bot.profile.displayName}
                  checked={members.includes(bot.workspaceId)}
                  disabled={!members.includes(bot.workspaceId) && members.length >= 6}
                  onChange={(e) =>
                    setMembers(
                      e.target.checked
                        ? [...members, bot.workspaceId]
                        : members.filter((id) => id !== bot.workspaceId),
                    )
                  }
                />
                <WorkspaceAvatar members={[bot]} />
                {bot.profile.displayName}
              </label>
              {members.includes(bot.workspaceId) && (
                <button
                  type="button"
                  aria-pressed={bot.workspaceId === (members.includes(chair) ? chair : members[0])}
                  onClick={() => setChair(bot.workspaceId)}
                >
                  {bot.workspaceId === (members.includes(chair) ? chair : members[0])
                    ? zh
                      ? '协调者'
                      : 'Coordinator'
                    : zh
                      ? '设为协调者'
                      : 'Make coordinator'}
                </button>
              )}
            </div>
          ))}
          <footer className="ws-actions">
            <button type="submit" disabled={busy || members.length < 2 || members.length > 6 || !title.trim()}>
              {zh ? '保存' : 'Save'}
            </button>
          </footer>
          {error && <p role="alert">{error}</p>}
        </form>
      )}
    </Overlay>
  );
}
