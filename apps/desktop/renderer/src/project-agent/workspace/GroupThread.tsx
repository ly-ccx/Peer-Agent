import { OverflowMenu } from '../../app/components/OverflowMenu';
import { Overlay } from '../../app/components/Overlay';
import { editMentions, groupApprovalOwner } from './groupMessageState';
import { CraftedObjectIcon, PeerIcon } from '../../ui/icons';
import { formatDuration } from '../state/taskExecutionDuration';
import { resolveCatTheme } from '../botCatParts';
import { type CSSProperties, useCallback, useLayoutEffect, useRef, useState } from 'react';
import type {
  BotListItem,
  GroupChatEvent,
  GroupChatMention,
  GroupChatView,
  PageMatterRef,
} from '@peer-agent/protocol';
import type { I18nRuntime } from '@peer-agent/i18n';
import { MarkdownMessage } from '../../chat/components/markdown/MarkdownMessage';
import { clientApi } from '../../clientApi';
import { useDirectToolApprovalCards } from '../conversation/DirectToolApprovalCards';
import { CardView } from '../conversation/CardView';
import { WorkspaceAvatar } from './WorkspaceAvatar';
import { useWorkspaceRead } from './workspaceRead';
import type { Directory } from './workspaceDirectory';

function OwnerApproval({
  row,
  i18n,
  groupId,
  name,
}: {
  row: GroupChatEvent;
  i18n: I18nRuntime;
  groupId: string;
  name: string;
}) {
  const owner = groupApprovalOwner(row, groupId);
  const cards = useDirectToolApprovalCards(owner?.workspaceId ?? '', owner?.conversationId ?? null);
  if (!owner) return null;
  const { workspaceId, conversationId, approvalId } = owner;
  return (
    <section className="ws-owner">
      <strong>
        {i18n.t('workspace.approval.owner')} · {name}
      </strong>
      <CardView
        cards={cards.filter((c) => c.refs?.approvalId === approvalId && c.refs.conversationId === conversationId)}
        workspaceId={workspaceId}
        i18n={i18n}
      />
    </section>
  );
}
function MatterLink({
  target,
  zh,
  onOpen,
  sourceName,
}: {
  target: PageMatterRef;
  zh: boolean;
  onOpen: (ref: PageMatterRef) => void;
  sourceName: (groupId?: string) => string;
}) {
  const read = useCallback(async () => {
    const result = await clientApi.projectMatter({
      method: 'get',
      ...target,
      page: { activityLimit: 1, runLimit: 1 },
    });
    if (!result.ok) throw new Error(result.code);
    return result.matter;
  }, [target.workspaceId, target.matterId]);
  const state = useWorkspaceRead(target.matterId, read);
  const source = state.data?.source;
  const origin = source?.originKind === 'group_chat'
    ? sourceName('originGroupChatId' in source ? source.originGroupChatId : undefined)
    : source ? (zh ? '机器人对话' : 'Bot conversation') : '';
  const pres = state.data?.presentation;
  const duration = formatDuration(pres?.durationMs, zh ? 'zh-CN' : 'en-US');
  return (
    <div className="ws-line">
      <span>
        <CraftedObjectIcon kind="matter" size={28} />
        {zh ? '任务书' : 'Matter'} {state.data && '#' + state.data.number + ' · ' + state.data.title}
        {pres ? (
          <span className="projection-badge" data-tone={pres.tone} data-phase={pres.phase}>
            {pres.badgeLabel[zh ? 'zh' : 'en']}
          </span>
        ) : null}
        {duration ? <small className="matter-ledger-duration">{duration}</small> : null}
        {origin && <small>{zh ? '来源' : 'From'} · {origin}</small>}
      </span>
      {state.error ? <button onClick={state.refresh}>{zh ? '暂不可读 · 重试' : 'Unavailable · Retry'}</button> : state.data ? <button onClick={() => onOpen(target)}>
        {zh ? '分栏打开' : 'Open in split'}
      </button> : <small>{zh ? '读取中…' : 'Loading…'}</small>}
    </div>
  );
}

function body(text: string, mentions: unknown) {
  if (!Array.isArray(mentions)) return text;
  let cursor = 0;
  const parts = [];
  for (const m of mentions) {
    if (
      !m ||
      !Number.isSafeInteger(m.start) ||
      !Number.isSafeInteger(m.end) ||
      m.start < cursor ||
      m.end <= m.start ||
      m.end > text.length
    )
      continue;
    parts.push(text.slice(cursor, m.start), <mark key={m.start}>{text.slice(m.start, m.end)}</mark>);
    cursor = m.end;
  }
  return [...parts, text.slice(cursor)];
}

export function GroupThread({
  group,
  bots,
  directory,
  i18n,
  onEdit,
  onMatter,
  initialMessage,
}: {
  group: GroupChatView;
  bots: readonly BotListItem[];
  directory: Directory;
  i18n: I18nRuntime;
  onEdit: (current: GroupChatView) => void;
  onMatter: (ref: PageMatterRef) => void;
  initialMessage?: string;
}) {
  const id = group.meta.id;
  const zh = i18n.locale.startsWith('zh');
  const read = useCallback(async () => {
    const result = await clientApi.projectAgentWorkspaceRequest('group.chat.window', {
      groupChatId: id,
      limit: 100,
    });
    if (!result.ok) throw new Error(result.code);
    const events = [...result.events];
    let cursor = result.nextBeforeCursor;
    const seen = new Set<string>();
    while (initialMessage && !events.some((event) => event.messageId === initialMessage) && cursor) {
      if (seen.has(cursor)) throw new Error('INVALID_CURSOR');
      seen.add(cursor);
      const older = await clientApi.projectAgentWorkspaceRequest('group.chat.window', {
        groupChatId: id,
        limit: 100,
        beforeCursor: cursor,
      });
      if (!older.ok) throw new Error(older.code);
      events.unshift(...older.events);
      cursor = older.nextBeforeCursor;
    }
    return { ...result, events, nextBeforeCursor: cursor };
  }, [id, group.latestSeq, initialMessage]);
  const state = useWorkspaceRead(id, read);
  const [earlier, setEarlier] = useState<GroupChatEvent[]>([]);
  const [cursor, setCursor] = useState<string | null>();
  const draftRevision = useRef(0);
  const acting = useRef(false);
  const [text, setText] = useState('');
  const [mentions, setMentions] = useState<GroupChatMention[]>([]);
  const [active, setActive] = useState(0);
  const [dismiss, setDismiss] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [skill, setSkill] = useState<{ messageId: string; prompt: string; name: string }>();
  const input = useRef<HTMLTextAreaElement>(null);
  const mentionCaret = useRef<number | null>(null);
  const attempt = useRef<{ signature: string; id: string } | undefined>(undefined);
  const [caret, setCaret] = useState(0);
  const [showMembers, setShowMembers] = useState(false);
  const [receipt, setReceipt] = useState('');
  useLayoutEffect(() => {
    const offset = mentionCaret.current;
    if (offset === null) return;
    mentionCaret.current = null;
    input.current?.focus();
    input.current?.setSelectionRange(offset, offset);
  }, [text]);
  const match = !dismiss && /(?:^|\s)@([^\s@]*)$/u.exec(text.slice(0, caret));
  const candidates = match
    ? group.effectiveMembers.filter((m) => m.name.toLowerCase().includes(match[1].toLowerCase()))
    : [];
  const change = (value: string) => {
    draftRevision.current++;
    setMentions((current) => editMentions(text, value, current));
    setText(value);
    setActive(0);
    setDismiss(false);
  };
  const mention = (index: number) => {
    const m = candidates[index];
    if (!m || !match) return;
    const start = caret - match[1].length - 1,
      token = '@' + m.name;
    draftRevision.current++;
    const replacement = token + ' ';
    const next = text.slice(0, start) + replacement + text.slice(caret);
    const offset = start + replacement.length;
    mentionCaret.current = offset;
    setText(next);
    setCaret(offset);
    setMentions(current => [
      ...current.filter(item => item.end <= start),
      { botId: m.botId, start, end: start + token.length },
      ...current.filter(item => item.start >= caret).map(item => ({
        ...item, start: item.start + offset - caret, end: item.end + offset - caret,
      })),
    ]);
  };
  const act = async (fn: () => Promise<void>) => {
    if (acting.current) return;
    acting.current = true;
    setBusy(true);
    setError('');
    try {
      await fn();
      state.refresh();
      directory.chats.refresh();
    } catch (e) {
      setError(String(e));
    } finally {
      acting.current = false;
      setBusy(false);
    }
  };
  const send = () =>
    void act(async () => {
      if (!text.trim()) return;
      const submittedRevision = draftRevision.current;
      const signature = JSON.stringify([id, text, mentions]);
      if (attempt.current?.signature !== signature) attempt.current = { signature, id: crypto.randomUUID() };
      const op = attempt.current.id;
      const result =
        text.trim() === '/new'
          ? await clientApi.projectAgentWorkspaceRequest('group.chat.newConversation', {
              groupChatId: id,
              expectedRevision: group.meta.revision,
              operationId: op,
            })
          : await clientApi.projectAgentWorkspaceRequest('group.chat.send', {
              groupChatId: id,
              inputId: op,
              operationId: op,
              text,
              mentions,
            });
      if (!result.ok) throw new Error(result.code);
      if (draftRevision.current === submittedRevision) {
        setText('');
        setMentions([]);
      }
      attempt.current = undefined;
    });
  const more = cursor === undefined ? state.data?.nextBeforeCursor : cursor;
  const rows = [
    ...new Map([...earlier, ...(state.data?.events ?? [])].map((row) => [row.seq, row])).values(),
  ].sort((a, b) => a.seq - b.seq);
  const stream = useRef<HTMLDivElement>(null);
  const following = useRef(true);
  useLayoutEffect(() => {
    if (stream.current && following.current && !initialMessage)
      stream.current.scrollTop = stream.current.scrollHeight;
  }, [state.data, initialMessage]);
  useLayoutEffect(() => {
    const el = stream.current;
    if (!el || initialMessage) return;
    const observer = new ResizeObserver(() => {
      if (following.current) el.scrollTop = el.scrollHeight;
    });
    for (const child of el.children) observer.observe(child);
    return () => observer.disconnect();
  }, [state.data, initialMessage]);
  const botName = (author: string | undefined, fallback = zh ? '群成员' : 'Group member') =>
    group.effectiveMembers.find((m) => m.botId === author)?.name ??
    bots.find((b) => b.workspaceId === author)?.profile.displayName ??
    fallback;
  const speaker =
    group.turnId &&
    rows.filter((row) => row.type === 'turn_state' && row.turnId === group.turnId).at(-1)?.payload.speakerBotId;
  const memberStatus = (botId: string) => {
    const state = directory.states?.get('bot:' + botId);
    if (state?.state === 'needs_you') return zh ? '等待审批或确认' : 'Waiting for a decision';
    if (speaker === botId) return zh ? '发言中' : 'Speaking';
    if (state?.state === 'working' || state?.state === 'blocked') return state.activitySummary;
    return botId === group.meta.coordinatorBotId ? (zh ? '协调待命' : 'Coordinator ready') : zh ? '待命' : 'Ready';
  };
  return (
    <div className="ws-thread">
      <header className="ws-group-top">
        <WorkspaceAvatar members={bots} group={group} />
        <div className="ws-group-heading">
          <b>{group.meta.title}</b>
          <button type="button" aria-expanded={showMembers} onClick={() => setShowMembers(!showMembers)}>
            {group.effectiveMembers.length} {zh ? '位成员' : 'members'} <PeerIcon name="chevronDown" size={12} />
          </button>
          {group.effectiveMembers.filter(m => m.botId === speaker || directory.states?.get('bot:' + m.botId)?.state === 'needs_you')
            .slice(0, 1).map(m => <small key={m.botId}>{m.name} · {memberStatus(m.botId)}</small>)}
        </div>
        <button
          aria-disabled={busy}
          onClick={() =>
            void act(async () => {
              const current = await clientApi.projectAgentWorkspaceRequest('group.chat.get', { groupChatId: id });
              if (!current.ok) throw new Error(current.code);
              onEdit(current);
            })
          }
        >
{zh ? '编辑群聊' : 'Edit group'}
        </button>
      </header>
      {showMembers && <div className="ws-member-strip">
        {group.effectiveMembers.map((m) => (
          <span key={m.botId}>
            <i className="ws-point" data-state={directory.states?.get('bot:' + m.botId)?.state} />
            {m.name} · {memberStatus(m.botId)}
          </span>
        ))}
      </div>}
      <div
        className="ws-events"
        ref={stream}
        onScroll={(e) => {
          const node = e.currentTarget;
          following.current = node.scrollHeight - node.clientHeight - node.scrollTop < 50;
        }}
      >
        {more && (
          <button
            onClick={() =>
              void act(async () => {
                const result = await clientApi.projectAgentWorkspaceRequest('group.chat.window', {
                  groupChatId: id,
                  beforeCursor: more,
                  limit: 100,
                });
                if (!result.ok) throw new Error(result.code);
                setEarlier((old) => [...result.events, ...old]);
                setCursor(result.nextBeforeCursor);
              })
            }
          >
            {zh ? '较早消息' : 'Earlier messages'}
          </button>
        )}
        {!state.error && !rows.length && <p role="status">{state.data
          ? (zh ? '群聊已就绪，发条消息开始协作。' : 'Your group is ready. Send a message to begin.')
          : (zh ? '正在读取群聊…' : 'Loading conversation…')}</p>}
        {rows.map((row) => {
          const p = row.payload;
          const author = botName(row.authorBotId);
          if (row.type === 'approval_ref')
            return <OwnerApproval key={row.eventId} row={row} groupId={id} name={author} i18n={i18n} />;
          if (row.type === 'matter_ref' && typeof p.workspaceId === 'string' && typeof p.matterId === 'string')
            return (
              <MatterLink
                key={row.eventId}
                target={{ workspaceId: p.workspaceId, matterId: p.matterId }}
                zh={zh}
                onOpen={onMatter}
                sourceName={sourceId => sourceId === id ? group.meta.title
                  : directory.chats.data?.find(chat => chat.meta.id === sourceId)?.meta.title
                    ?? (zh ? '群聊' : 'Group conversation')}
              />
            );
          if (row.type === 'handoff') {
            const target = botName(typeof p.targetBotId === 'string' ? p.targetBotId : undefined);
            const request = zh ? `${author}请${target}接手` : `${author} asked ${target} to take over`;
            const outcome = p.status === 'accepted' ? (zh ? '已接手' : 'Accepted')
              : p.status === 'rejected' ? (zh ? '未接手' : 'Not accepted') : '';
            const reason = typeof p.reason === 'string' ? p.reason.trim() : '';
            return <div key={row.eventId} className="ws-handoff">
              <PeerIcon name="arrowUpRight" size={13} />
              <span>{request}{outcome && ` · ${outcome}`}{reason && ` (${reason})`}</span>
            </div>;
          }
          if (row.type === 'context_boundary')
            return <div key={row.eventId} className="ws-context-boundary" role="separator"
              aria-label={zh ? '开启了新对话' : 'Started a new conversation'}>
              <span>{zh ? '开启了新对话' : 'Started a new conversation'} · <time dateTime={row.at}>{new Date(row.at).toLocaleString(i18n.locale)}</time></span>
            </div>;
          if (!(row.type === 'bot_message' || row.type === 'user_input') || typeof p.text !== 'string')
            return null;
          const sender = bots.find((bot) => bot.workspaceId === row.authorBotId);
          return (
            <div
              key={row.eventId}
              className="ws-message"
              data-author={row.authorKind}
              style={
                sender?.profile.avatar.kind === 'generated'
                  ? ({
                      '--bot-message-accent': resolveCatTheme(sender.profile.avatar.color).accent,
                    } as CSSProperties)
                  : undefined
              }
              data-message-id={row.messageId}
              ref={(el) => {
                if (el && initialMessage && row.messageId === initialMessage)
                  el.scrollIntoView({ block: 'nearest' });
              }}
            >
              <header>
                {sender && <WorkspaceAvatar members={[sender]} />}
                <b>{row.authorKind === 'user' ? (zh ? '你' : 'You') : author}</b>
                <time dateTime={row.at}>{new Date(row.at).toLocaleTimeString(i18n.locale, { hour: '2-digit', minute: '2-digit' })}</time>
              </header>
              <div className="ws-bubble">
                {p.text.length <= 32_000 && (!Array.isArray(p.mentions) || !p.mentions.length || /[*_~`#[>]|^[-+]|^\d+\./m.test(p.text))
                  ? <MarkdownMessage content={p.text} /> : body(p.text, p.mentions)}
              </div>
              {row.messageId && (
                <OverflowMenu zh={zh} label={zh ? '消息操作' : 'Message actions'} items={[{
                  key: 'skill', label: zh ? '存为技能' : 'Save as skill',
                  onSelect: () => { setReceipt(''); setSkill({ messageId: row.messageId!, prompt: String(p.text), name: '' }); },
                }]} />
              )}
            </div>
          );
        })}
      </div>
      {receipt && <p role="status">{receipt}</p>}
      {skill && (
        <Overlay panelClassName="ws-dialog" ariaLabel={zh ? '存为技能' : 'Save as skill'} onClose={() => setSkill(undefined)} onRequestClose={() => !busy}>
        <form
          className="ws-actions"
          onSubmit={(e) => {
            e.preventDefault();
            void act(async () => {
              const result = await clientApi.saveSkillFromPrompt({
                operationId: crypto.randomUUID(),
                destination: { scope: 'workspace', workspaceId: group.meta.coordinatorBotId },
                name: skill.name,
                description: group.meta.title,
                prompt: skill.prompt,
                source: { groupChatId: id, messageId: skill.messageId },
              });
              if (!result.ok) throw new Error(result.code);
              setReceipt(zh ? `已保存到协调者 ${botName(group.meta.coordinatorBotId)}` : `Saved to ${botName(group.meta.coordinatorBotId)}`);
              setSkill(undefined);
            });
          }}
        >
          <h2>{zh ? '存为技能' : 'Save as skill'}</h2>
          <p>{zh ? '保存到协调者' : 'Save to coordinator'} {botName(group.meta.coordinatorBotId)}</p>
          {error && <p role="alert">{error}</p>}
          <input
            aria-label="Skill name"
            placeholder={zh ? '技能名称' : 'Skill name'}
            required
            value={skill.name}
            onChange={(e) => setSkill({ ...skill, name: e.target.value })}
          />
          <button disabled={busy}>{zh ? '保存' : 'Save'}</button>
          <button type="button" onClick={() => setSkill(undefined)}>
            <PeerIcon name="close" size={14} />
          </button>
        </form></Overlay>
      )}
      {!skill && error && <p role="alert">{error}</p>}
      {state.error && <p role="alert">{zh ? '群消息暂不可读' : 'Messages unavailable'} <button onClick={state.refresh}>{zh ? '重试' : 'Retry'}</button></p>}
      <form
        className="ws-composer"
        onSubmit={(e) => {
          e.preventDefault();
          send();
        }}
      >
        {candidates.length > 0 && (
          <div role="listbox" className="ws-mentions">
            {candidates.map((m, i) => (
              <button
                type="button"
                role="option"
                aria-selected={i === active}
                key={m.botId}
                onClick={() => mention(i)}
              >
                <WorkspaceAvatar members={bots.filter(bot => bot.workspaceId === m.botId)} />
                @{m.name} <small>{m.botId === group.meta.coordinatorBotId ? (zh ? '协调者' : 'Coordinator') : (zh ? '成员' : 'Member')}</small>
              </button>
            ))}
          </div>
        )}
        <textarea
          aria-label={group.meta.title}
          ref={input}
          rows={2}
          value={text}
          onSelect={e => setCaret(e.currentTarget.selectionStart)}
          onChange={e => { setCaret(e.target.selectionStart); change(e.target.value); }}
          placeholder={
            zh
              ? '输入 @ 提及群内机器人，或用 /new 开始新对话…'
              : 'Mention a member with @, or start a conversation with /new…'
          }
          onKeyDown={(e) => {
            if (e.nativeEvent.isComposing) return;
            if (candidates.length && ['ArrowDown', 'ArrowUp', 'Escape', 'Enter'].includes(e.key)) {
              e.preventDefault();
              if (e.key === 'Escape') setDismiss(true);
              else if (e.key === 'Enter') mention(active);
              else setActive((active + (e.key === 'ArrowDown' ? 1 : -1) + candidates.length) % candidates.length);
            } else if (e.key === 'Enter' && !e.shiftKey) {
              e.preventDefault();
              send();
            }
          }}
        />
        {group.turnId && (
          <button
            disabled={busy}
            type="button"
            onClick={() =>
              void act(async () => {
                const result = await clientApi.projectAgentWorkspaceRequest('group.chat.cancel', {
                  groupChatId: id,
                  turnId: group.turnId!,
                  scope: 'turn',
                });
                if (!result.ok) throw new Error(result.code);
              })
            }
          >
            {zh ? '停止' : 'Stop'}
          </button>
        )}
        <button disabled={busy || !text.trim() || group.effectiveMembers.length < 2}>
          {zh ? '发送' : 'Send'}
        </button>
      </form>
    </div>
  );
}
