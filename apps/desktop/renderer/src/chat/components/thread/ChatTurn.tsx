import { subscribeVisibleClock } from '../../../app/state/visibleClock';
import type { I18nRuntime } from '@peer-agent/i18n';
import { memo, useEffect, useMemo, useState } from 'react';
import { PeerIcon, type PeerIconName } from '../../../ui/icons';
import { formatDuration, formatTime } from '../../state/format';
import type { ChatAttachment, ChatTranscriptContext } from '../../state/types';
import type { ChatTurn as ChatTurnModel } from '../../state/chatTurns';
import { areChatTurnRenderPropsEqual } from '../../state/chatTurnRenderEquality';
import {
  classifySubtaskMessage,
  isSubagentProcessOnlyMessage,
  parseDelegatedTaskBrief,
  resolveSubtaskRoleLabel,
  type SubtaskMessageIdentity,
} from '../../state/subtaskMessageIdentity';
import { AssistantContent, CompactionSummaryCard } from './AssistantContent';
import { quotePreviewText, splitSelectionQuotes } from '../../state/composerQuote';
import { AttachmentStrip } from './AttachmentStrip';
import { InteractionAnsweredContext } from './interactionContext';
import { MessageActionBar, type MessageActionId } from './MessageActionBar';

interface ChatTurnProps {
  readonly conversationId: string | null;
  readonly turn: ChatTurnModel;
  readonly isLive: boolean;
  readonly streamStartedAt: number | null;
  readonly isZh: boolean;
  readonly i18n?: I18nRuntime;
  readonly onMessageAction?: (messageIndex: number, action: MessageActionId) => void;
  /** 点击编辑：把目标用户消息装进底部输入框，而不是气泡内联编辑。 */
  readonly onBeginEdit?: (messageId: string, text: string, attachments: readonly ChatAttachment[]) => void;
  readonly onRegenerate?: (messageIndex: number) => void;
  readonly onPreviewImage?: (attachment: ChatAttachment) => void;
  readonly turnIndex: number;
  readonly onMeasure?: (
    index: number,
    element: HTMLElement | null,
    previousElement?: HTMLElement | null,
  ) => void;
  /** 只读查看：隐藏编辑/重生成等活动操作，供「查看结果」复用同一套消息渲染。 */
  readonly readOnly?: boolean;
  /** 结果页「本任务」高亮；主聊天不传。 */
  readonly highlightedMessageId?: string | null;
  /** 子任务会话上下文；独立单聊不传，保持原单聊渲染不变。 */
  readonly transcriptContext?: ChatTranscriptContext;
}

function noopMeasure() {}

function subtaskRoleIcon(identity: SubtaskMessageIdentity): PeerIconName {
  switch (identity) {
    case 'parent_brief':
      return 'target';
    case 'parent_steer':
      return 'arrowRight';
    case 'user_followup':
      return 'userRound';
    case 'subagent':
      return 'agentSpark';
  }
}

function SubtaskDispatchBody({
  content,
  fallbackTitle,
  isZh,
  i18n,
}: {
  readonly content: string;
  readonly fallbackTitle?: string;
  readonly isZh: boolean;
  readonly i18n?: I18nRuntime;
}) {
  const [expanded, setExpanded] = useState(false);
  const parsed = useMemo(
    () => parseDelegatedTaskBrief(content, fallbackTitle),
    [content, fallbackTitle],
  );
  const matterSummary = i18n
    ? i18n.t('projectAgent.task.briefMatterSummary')
    : (isZh ? '按当前事项规格执行并交付结果' : 'Execute against the current Matter specification');
  const criteriaHeading = i18n
    ? i18n.t('projectAgent.task.briefSuccessCriteria')
    : (isZh ? '验收标准' : 'Success criteria');
  const expandLabel = i18n
    ? i18n.t('projectAgent.task.briefExpand')
    : (isZh ? '展开完整指令' : 'Show full instructions');
  const collapseLabel = i18n
    ? i18n.t('projectAgent.task.briefCollapse')
    : (isZh ? '收起' : 'Collapse');
  const visibleCriteria = parsed.isLong && !expanded
    ? parsed.criteria.slice(0, 2)
    : parsed.criteria;
  const displayedObjective = parsed.isGenericObjective
    ? matterSummary
    : (parsed.isLong && !expanded ? parsed.previewText : parsed.objective);
  const turnBudgetLabel = parsed.turnBudget != null
    ? (i18n
        ? i18n.t('projectAgent.task.briefTurnBudget', { count: parsed.turnBudget })
        : (isZh ? `轮次预算：${parsed.turnBudget} 轮` : `Turn budget: ${parsed.turnBudget} turns`))
    : null;

  return (
    <div className="chat-subtask-brief">
      {parsed.title ? (
        <div className="chat-subtask-brief-title">{parsed.title}</div>
      ) : null}
      {displayedObjective ? (
        <div className={`chat-subtask-brief-objective${parsed.isGenericObjective ? ' is-summary' : ''}`}>
          {displayedObjective}
        </div>
      ) : null}
      {visibleCriteria.length > 0 ? (
        <div className="chat-subtask-brief-section">
          <div className="chat-subtask-brief-section-label">{criteriaHeading}</div>
          <ul className="chat-subtask-brief-criteria">
            {visibleCriteria.map((criterion, idx) => (
              <li key={`${criterion.kind ?? 'item'}-${idx}`} className="chat-subtask-brief-criterion">
                {criterion.text}
              </li>
            ))}
          </ul>
        </div>
      ) : null}
      {turnBudgetLabel && (!parsed.isLong || expanded) ? (
        <div className="chat-subtask-brief-meta">{turnBudgetLabel}</div>
      ) : null}
      {parsed.isLong ? (
        <button
          type="button"
          className="chat-subtask-brief-toggle"
          aria-expanded={expanded}
          onClick={() => setExpanded((prev) => !prev)}
        >
          <PeerIcon name={expanded ? 'chevronUp' : 'chevronDown'} size={13} />
          <span>{expanded ? collapseLabel : expandLabel}</span>
        </button>
      ) : null}
    </div>
  );
}

function StreamingElapsedTime({ startedAt, isZh }: { readonly startedAt: number | null; readonly isZh: boolean }) {
  const [elapsedMs, setElapsedMs] = useState(() => Math.max(0, Date.now() - (startedAt ?? Date.now())));

  useEffect(() => {
    if (startedAt == null) {
      setElapsedMs(0);
      return;
    }
    return subscribeVisibleClock(now => {
      const elapsed = Math.max(0, now - startedAt);
      setElapsedMs(elapsed);
      const interval = elapsed < 3_600_000 ? 1_000 : 60_000;
      return interval - elapsed % interval;
    });
  }, [startedAt]);

  return (
    <span
      className="chat-msg-duration chat-msg-duration-live"
      title={isZh ? '本轮已工作时长' : 'Elapsed this turn'}
    >
      {formatDuration(elapsedMs)}
    </span>
  );
}

function ChatTurnImpl({
  conversationId,
  turn,
  isLive,
  streamStartedAt,
  isZh,
  i18n,
  onMessageAction,
  onBeginEdit,
  onRegenerate,
  onPreviewImage,
  turnIndex,
  onMeasure = noopMeasure,
  readOnly = false,
  highlightedMessageId = null,
  transcriptContext,
}: ChatTurnProps) {
  const lastMessage = turn.messages.at(-1)?.msg;
  const measureRef = useMemo(() => {
    let ownedElement: HTMLElement | null = null;
    return (element: HTMLElement | null) => {
      if (element) {
        ownedElement = element;
        onMeasure(turnIndex, element);
        return;
      }
      if (ownedElement) onMeasure(turnIndex, null, ownedElement);
      ownedElement = null;
    };
  }, [onMeasure, turnIndex]);
  return (
    <section
      ref={measureRef}
      className="chat-turn"
      data-chat-turn-id={turn.id}
      data-settled={isLive ? 'false' : 'true'}
    >
      {turn.messages.map(({ msg, index: messageIndex, answeredText }) => {
        const isTarget = highlightedMessageId != null && msg.id === highlightedMessageId;
        const subtaskContext = transcriptContext?.kind === 'subtask' ? transcriptContext : null;
        const subtaskIdentity = subtaskContext ? classifySubtaskMessage(msg) : null;
        const subtaskProcessOnly = subtaskIdentity === 'subagent' && isSubagentProcessOnlyMessage(msg);
        const subtaskClass = subtaskIdentity === 'parent_brief'
          ? ' chat-msg-subtask-dispatch'
          : subtaskIdentity === 'parent_steer'
            ? ' chat-msg-subtask-steer'
            : subtaskIdentity === 'user_followup'
              ? ' chat-msg-subtask-user'
              : subtaskIdentity === 'subagent'
                ? ` chat-msg-subtask-agent${subtaskProcessOnly ? ' chat-msg-subtask-process' : ''}`
                : '';
        return (
        <div
          key={msg.id}
          data-msg-id={msg.id}
          data-task-target={isTarget ? 'true' : undefined}
          data-subtask-role={subtaskIdentity ?? undefined}
          className={`chat-msg chat-msg-${msg.role}${subtaskClass}${isTarget ? ' is-task-target' : ''}`}
        >
          {msg.compaction ? (
            <CompactionSummaryCard compaction={msg.compaction} isZh={isZh} />
          ) : (
            <>
              <div className="chat-msg-meta">
                {subtaskContext && subtaskIdentity ? (
                  <span className={`chat-msg-role-label chat-msg-role-badge chat-msg-role-badge--${subtaskIdentity}`}>
                    <PeerIcon name={subtaskRoleIcon(subtaskIdentity)} size={12} className="chat-msg-role-icon" />
                    <span>{resolveSubtaskRoleLabel(subtaskIdentity, subtaskContext, isZh, i18n)}</span>
                  </span>
                ) : (
                  <span className="chat-msg-role-label">
                    {msg.role === 'user' ? (isZh ? '你' : 'You') : 'Peer Agent'}
                  </span>
                )}
                {isTarget ? (
                  <span className="chat-msg-target-tag">{isZh ? '本任务' : 'This task'}</span>
                ) : null}
                {msg.timestamp ? <time className="chat-msg-time">{formatTime(msg.timestamp)}</time> : null}
              </div>
              <div className="chat-msg-body">
                {msg.role === 'user' ? (
                  <>
                    {(() => {
                      const split = msg.attachments?.length ? splitSelectionQuotes(msg.attachments) : null;
                      return (
                        <>
                          {split && split.quotes.length > 0 ? (
                            <div className="chat-msg-quotes">
                              {split.quotes.map((quote) => (
                                <span key={quote.id} className="composer-quote" title={quote.selectionReference?.exactText}>
                                  <span className="composer-quote-text">"{quotePreviewText(quote.selectionReference?.exactText || quote.text || '')}"</span>
                                </span>
                              ))}
                            </div>
                          ) : null}
                          {subtaskContext && subtaskIdentity === 'parent_brief' ? (
                            <SubtaskDispatchBody
                              content={msg.content}
                              fallbackTitle={subtaskContext.taskTitle}
                              isZh={isZh}
                              i18n={i18n}
                            />
                          ) : msg.content ? (
                            <div className="chat-msg-text">{msg.content}</div>
                          ) : null}
                          {msg.attachments && msg.attachments.length > 0 ? (
                            <AttachmentStrip
                              attachments={msg.attachments}
                              readOnly
                              isZh={isZh}
                              onPreviewImage={onPreviewImage}
                            />
                          ) : null}
                        </>
                      );
                    })()}
                  </>
                ) : (
                  <InteractionAnsweredContext.Provider value={answeredText}>
                    <AssistantContent
                      conversationId={conversationId}
                      segments={msg.segments}
                      content={msg.content}
                      isStreaming={isLive && msg === lastMessage}
                      durationMs={msg.durationMs}
                      isZh={isZh}
                    />
                  </InteractionAnsweredContext.Provider>
                )}
              </div>
              <div className="chat-msg-footer">
                {readOnly || !i18n ? null : (
                  <MessageActionBar
                    role={msg.role}
                    content={msg.content}
                    canEdit={true}
                    isStreaming={isLive}
                    onAction={(action) => {
                      if (action === 'edit') onBeginEdit?.(msg.id, msg.content, msg.attachments ?? []);
                      else onMessageAction?.(messageIndex, action);
                    }}
                    i18n={i18n}
                  />
                )}
                {msg.role === 'assistant' ? (
                  isLive && msg === lastMessage ? (
                    <StreamingElapsedTime startedAt={streamStartedAt} isZh={isZh} />
                  ) : msg.durationMs == null ? null : (
                    <span className="chat-msg-duration" title={isZh ? '本轮工作时长' : 'Turn duration'}>
                      {formatDuration(msg.durationMs)}
                    </span>
                  )
                ) : null}
                {msg.role === 'assistant' && msg.interrupted && !isLive ? (
                  <span
                    className="chat-msg-interrupted-mark"
                    title={isZh ? '连接中断，本轮未自然结束' : 'Connection interrupted; this turn did not finish'}
                  >
                    {isZh ? '已中断' : 'Interrupted'}
                  </span>
                ) : null}
              </div>
            </>
          )}
        </div>
        );
      })}
    </section>
  );
}

export const ChatTurn = memo(ChatTurnImpl, areChatTurnRenderPropsEqual);
