import { Checkbox } from '../../ui/boolean-controls/Checkbox';
import { PeerIcon } from '../../ui/icons';
import { useEffect, useRef, useState } from 'react';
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
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    const el = dialog.current!;
    el.showModal();
    return () => el.close();
  }, []);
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
    <dialog ref={dialog} className="ws-dialog" onCancel={onClose}>
      <form
        onSubmit={(e) => {
          e.preventDefault();
          void submit();
        }}
      >
        <header className="ws-actions">
          <h2>{zh ? '群聊成员与协调者' : 'Group members and coordinator'}</h2>
          <button type="button" aria-label={zh ? '关闭' : 'Close'} onClick={onClose}>
            <PeerIcon name="close" size={14} />
          </button>
        </header>
        <label>
          {zh ? '群名' : 'Group name'}
          <input value={title} maxLength={80} onChange={(e) => setTitle(e.target.value)} required autoFocus />
        </label>
        {bots.map((bot) => (
          <label className="ws-line" key={bot.workspaceId}>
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
        ))}
        <label>
          {zh ? '协调者' : 'Coordinator'}
          <select
            value={members.includes(chair) ? chair : (members[0] ?? '')}
            onChange={(e) => setChair(e.target.value)}
          >
            {members.map((id) => (
              <option key={id} value={id}>
                {bots.find((b) => b.workspaceId === id)?.profile.displayName ?? id}
              </option>
            ))}
          </select>
        </label>
        <footer className="ws-actions">
          <small>{members.length}/6</small>
          {group && (
            <button disabled={busy} type="button" onClick={() => void submit(true)}>
              {zh ? '归档群聊' : 'Archive group'}
            </button>
          )}
          <button disabled={busy || members.length < 2 || members.length > 6 || !title.trim()}>
            {zh ? '保存' : 'Save'}
          </button>
        </footer>
        {error && <p role="alert">{error}</p>}
      </form>
    </dialog>
  );
}
