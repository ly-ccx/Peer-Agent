import type { I18nRuntime } from '@peer-agent/i18n';
import type { ClientToolCall } from '@peer-agent/protocol';
import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { WorkspacePathContext } from '../../chat/components/markdown/InlineMarkdown';
import { ChatFindBar } from '../../chat/components/thread/ChatFindBar';
import { ImageLightbox, imageLightboxSourceFromAttachment } from '../../chat/components/thread/ImageLightbox';
import type { MessageActionId } from '../../chat/components/thread/MessageActionBar';
import { PermissionGateStrip } from '../../chat/components/thread/PermissionGateStrip';
import {
  VirtualChatTurnList,
  type VirtualChatTurnListHandle,
} from '../../chat/components/thread/VirtualChatTurnList';
import {
  InteractionActionsContext,
  InteractionStreamingContext,
} from '../../chat/components/thread/interactionContext';
import { useConversationState } from '../../chat/hooks/useConversationState';
import {
  groupMessagesIntoTurnsIncremental,
  shouldVirtualizeChatTurns,
  type ChatTurnGroupCache,
} from '../../chat/state/chatTurns';
import { shouldShowConversationLoadingPlaceholder } from '../../chat/state/conversationEmptyStatePolicy';
import { loadConversationMessages } from '../../chat/state/conversationLoad';
import { conversationStore } from '../../chat/state/conversationStore';
import type { ChatAttachment, ChatTranscriptContext } from '../../chat/state/types';
import { clientApi } from '../../clientApi';
import { PeerIcon } from '../../ui/icons';
import { projectStoredMatterUserMessage } from './storedMatterAssignment';

const noopEdit = () => {};
const noopRegenerate = () => {};
const noopSelectOption = () => {};
const INTERACTION_ACTIONS = Object.freeze({ onSelectOption: noopSelectOption });

export interface ReadOnlyConversationViewProps {
  readonly conversationId: string;
  readonly conversationRevision?: string | null;
  readonly workspacePath?: string | null;
  readonly title: string;
  readonly transcriptContext?: ChatTranscriptContext;
  readonly showHeader: boolean;
  readonly externalStreaming?: boolean;
  readonly isActive?: boolean;
  readonly i18n: I18nRuntime;
  readonly isZh: boolean;
  readonly onClose?: () => void;
}

/**
 * Lean read-only transcript viewer for worker/sub-task conversations and resource tabs.
 * Replaces the retired 2,813-LOC Classic ChatSurface + 2,474-LOC GoalPlanPanel mount.
 */
export const ReadOnlyConversationView = memo(function ReadOnlyConversationView({
  conversationId,
  conversationRevision,
  workspacePath,
  title,
  transcriptContext,
  showHeader,
  externalStreaming = false,
  isActive = true,
  i18n,
  isZh,
  onClose,
}: ReadOnlyConversationViewProps) {
  const { state: convState, actions: convActions } = useConversationState(conversationId);
  const messages = useMemo(() => {
    const handoffDescription = i18n.t('projectAgent.matterDetail.handoffAssignment');
    const mustFixHeading = isZh ? '需修复项' : 'Must fix';
    return convState.messages.map(message => {
      if (message.role !== 'user') return message;
      const content = projectStoredMatterUserMessage(message.content, handoffDescription, mustFixHeading);
      return content === message.content ? message : { ...message, content };
    });
  }, [convState.messages, i18n, isZh]);
  const loadStatus = convState.loadStatus;
  const isStreaming = convState.isStreaming;
  const pendingPermissionCalls = convState.pendingPermissionCalls as ClientToolCall[];

  const threadRef = useRef<HTMLDivElement | null>(null);
  const virtualListRef = useRef<VirtualChatTurnListHandle | null>(null);
  const shouldAutoScrollRef = useRef(true);
  const historyPageRef = useRef<{ conversationId: string; cursor: string | null; hasMore: boolean; loading: boolean }>({
    conversationId: '',
    cursor: null,
    hasMore: false,
    loading: false,
  });
  const appliedRevisionRef = useRef<string | null | undefined>(undefined);

  const [findOpen, setFindOpen] = useState(false);
  const [isAtBottom, setIsAtBottom] = useState(true);
  const [imagePreview, setImagePreview] = useState<ChatAttachment | null>(null);

  // Initial load and stream reattach on conversationId change
  useEffect(() => {
    appliedRevisionRef.current = undefined;
    shouldAutoScrollRef.current = true;
    const existing = conversationStore.getSnapshot(conversationId);
    if (existing.loadStatus !== 'ready' || existing.messages.length === 0) {
      convActions.beginLoad();
    } else {
      convActions.beginStreamReattach();
    }
    let cancelled = false;
    void (async () => {
      try {
        const result = await loadConversationMessages(conversationId);
        if (cancelled) return;
        historyPageRef.current = {
          conversationId,
          cursor: result.cursor,
          hasMore: result.hasMore,
          loading: false,
        };
        const live = conversationStore.getSnapshot(conversationId).messages;
        convActions.commitLoad({
          messages: live.length > result.messages.length ? live : result.messages,
          tokenUsage: result.tokenUsage,
          contextAccounting: result.contextAccounting,
        });
      } catch {
        if (!cancelled) convActions.commitLoad({});
      }
    })();
    return () => { cancelled = true; };
  }, [conversationId, convActions]);

  // Reload when parent notifies a newer conversationRevision while not streaming
  useEffect(() => {
    if (!conversationId || !conversationRevision || isStreaming) return;
    if (appliedRevisionRef.current === conversationRevision) return;
    let cancelled = false;
    void loadConversationMessages(conversationId).then((result) => {
      if (cancelled) return;
      historyPageRef.current = {
        conversationId,
        cursor: result.cursor,
        hasMore: result.hasMore,
        loading: false,
      };
      appliedRevisionRef.current = conversationRevision;
      convActions.commitLoad({
        messages: result.messages,
        tokenUsage: result.tokenUsage,
        contextAccounting: result.contextAccounting,
      });
    }).catch(() => {});
    return () => { cancelled = true; };
  }, [conversationId, conversationRevision, isStreaming, convActions]);

  // Cmd/Ctrl+F find shortcut when active
  useEffect(() => {
    if (!isActive) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'f') {
        event.preventDefault();
        setFindOpen(true);
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [isActive]);

  const turnCacheRef = useRef<ChatTurnGroupCache | undefined>(undefined);
  const turnGroup = useMemo(() => {
    const next = groupMessagesIntoTurnsIncremental(messages, turnCacheRef.current, isStreaming);
    turnCacheRef.current = next;
    return next;
  }, [messages, isStreaming]);

  const virtualizeTurns = useMemo(
    () => shouldVirtualizeChatTurns(turnGroup.turns, findOpen),
    [turnGroup.turns, findOpen],
  );

  const scrollThreadToBottom = useCallback(() => {
    const el = threadRef.current;
    if (!el) return;
    shouldAutoScrollRef.current = true;
    el.scrollTop = el.scrollHeight;
    setIsAtBottom(true);
  }, []);

  useLayoutEffect(() => {
    const el = threadRef.current;
    if (!el) return;
    if (shouldAutoScrollRef.current) {
      el.scrollTop = el.scrollHeight;
      setIsAtBottom(true);
      return;
    }
    const hasOverflow = el.scrollHeight - el.clientHeight > 4;
    const nearBottom = !hasOverflow || (el.scrollHeight - el.scrollTop - el.clientHeight) <= 48;
    setIsAtBottom((prev) => (prev === nearBottom ? prev : nearBottom));
  }, [messages.length, isStreaming, externalStreaming]);

  const loadOlderPage = useCallback(() => {
    const page = historyPageRef.current;
    if (page.conversationId !== conversationId || !page.hasMore || !page.cursor || page.loading) return;
    page.loading = true;
    const el = threadRef.current;
    const prevHeight = el?.scrollHeight ?? 0;
    const prevTop = el?.scrollTop ?? 0;
    void loadConversationMessages(conversationId, { before: page.cursor }).then((older) => {
      if (historyPageRef.current.conversationId !== conversationId) return;
      historyPageRef.current = {
        conversationId,
        cursor: older.cursor,
        hasMore: older.hasMore,
        loading: false,
      };
      if (older.messages.length === 0) return;
      convActions.set((prev) => {
        const seen = new Set(prev.messages.map((m) => m.id));
        const prepended = older.messages.filter((m) => !seen.has(m.id));
        return prepended.length > 0 ? { messages: [...prepended, ...prev.messages] } : {};
      });
      requestAnimationFrame(() => {
        if (el) el.scrollTop = prevTop + (el.scrollHeight - prevHeight);
      });
    }).catch(() => {
      if (historyPageRef.current.conversationId === conversationId) {
        historyPageRef.current.loading = false;
      }
    });
  }, [conversationId, convActions]);

  const handleThreadScroll = useCallback(() => {
    const el = threadRef.current;
    if (!el) return;
    const hasOverflow = el.scrollHeight - el.clientHeight > 4;
    const distanceFromBottom = el.scrollHeight - el.scrollTop - el.clientHeight;
    const nearBottom = !hasOverflow || distanceFromBottom <= 48;
    shouldAutoScrollRef.current = nearBottom;
    setIsAtBottom((prev) => (prev === nearBottom ? prev : nearBottom));
    if (el.scrollTop <= 160) loadOlderPage();
  }, [loadOlderPage]);

  const handleMessageAction = useCallback((messageIndex: number, action: MessageActionId) => {
    if (action !== 'copy') return;
    const msg = messages[messageIndex];
    if (!msg) return;
    const text = msg.content || (msg.segments ?? [])
      .filter((s): s is Extract<typeof s, { type: 'text' }> => s.type === 'text')
      .map((s) => s.content)
      .join('\n');
    if (text) void navigator.clipboard?.writeText(text).catch(() => {});
  }, [messages]);

  const removePendingPermissionCall = useCallback((toolCallId: string) => {
    convActions.set((prev) => ({
      pendingPermissionCalls: prev.pendingPermissionCalls.filter((item) => item.toolCallId !== toolCallId),
    }));
  }, [convActions]);

  const approvePendingPermissionCall = useCallback((call: ClientToolCall) => {
    removePendingPermissionCall(call.toolCallId);
    void clientApi.approveLocalAction(call.toolCallId);
  }, [removePendingPermissionCall]);

  const approveAlwaysPendingPermissionCall = useCallback((call: ClientToolCall) => {
    removePendingPermissionCall(call.toolCallId);
    void clientApi.approveLocalAction(call.toolCallId, {
      duration: 'scope',
      scope: call.capabilityId,
    });
  }, [removePendingPermissionCall]);

  const denyPendingPermissionCall = useCallback((call: ClientToolCall) => {
    removePendingPermissionCall(call.toolCallId);
    void clientApi.denyLocalAction(call.toolCallId);
  }, [removePendingPermissionCall]);

  const streamingContextValue = useMemo(
    () => ({ isStreaming: isStreaming || externalStreaming }),
    [isStreaming, externalStreaming],
  );

  const showLoading = shouldShowConversationLoadingPlaceholder({ loadStatus, messageCount: messages.length });

  return (
    <WorkspacePathContext.Provider value={workspacePath ?? null}>
      <InteractionActionsContext.Provider value={INTERACTION_ACTIONS}>
        <InteractionStreamingContext.Provider value={streamingContextValue}>
          <div className="chat-surface-shell">
            <div className="chat-surface chat-surface--readonly">
              {showHeader ? (
                <header className="chat-header">
                  <div className="chat-header-title" title={title}>{title}</div>
                  <div className="chat-header-actions">
                    <button
                      type="button"
                      className="chat-header-btn"
                      onClick={() => setFindOpen((open) => !open)}
                      aria-label={isZh ? '在会话中查找' : 'Find in conversation'}
                      title={isZh ? '查找' : 'Find'}
                    >
                      <PeerIcon name="search" size={14} />
                    </button>
                    {onClose ? (
                      <button
                        type="button"
                        className="chat-header-btn"
                        onClick={onClose}
                        aria-label={isZh ? '关闭' : 'Close'}
                        title={isZh ? '关闭' : 'Close'}
                      >
                        <PeerIcon name="close" size={14} />
                      </button>
                    ) : null}
                  </div>
                </header>
              ) : null}

              <ChatFindBar
                open={findOpen}
                containerRef={threadRef}
                onNavigate={() => { shouldAutoScrollRef.current = false; setIsAtBottom(false); }}
                isZh={isZh}
                onClose={() => setFindOpen(false)}
                recomputeKey={messages.length}
              />

              <div
                className="chat-thread"
                ref={threadRef}
                onScroll={handleThreadScroll}
                tabIndex={0}
              >
                {showLoading ? (
                  <div className="chat-thread-loading" role="status" aria-live="polite">
                    <PeerIcon name="loader" size={28} className="chat-thread-loading-mark" />
                    <p>{isZh ? '正在加载会话…' : 'Loading conversation…'}</p>
                  </div>
                ) : (
                  <VirtualChatTurnList
                    ref={virtualListRef}
                    conversationId={conversationId}
                    turns={turnGroup.turns}
                    liveTurn={turnGroup.liveTurn}
                    lastMessage={messages.at(-1)}
                    isStreaming={isStreaming || externalStreaming}
                    streamStartedAt={convState.turnStartedAt}
                    isZh={isZh}
                    i18n={i18n}
                    enabled={virtualizeTurns}
                    readOnly
                    transcriptContext={transcriptContext}
                    scrollRef={threadRef}
                    onMessageAction={handleMessageAction}
                    onBeginEdit={noopEdit}
                    onRegenerate={noopRegenerate}
                    onPreviewImage={setImagePreview}
                  />
                )}
              </div>

              {!isAtBottom && messages.length > 0 ? (
                <button
                  type="button"
                  className="chat-scroll-bottom-btn"
                  onClick={scrollThreadToBottom}
                  aria-label={isZh ? '滚动到底部' : 'Scroll to bottom'}
                  title={isZh ? '滚动到底部' : 'Scroll to bottom'}
                >
                  <PeerIcon name="arrowDown" size={18} />
                </button>
              ) : null}

              {pendingPermissionCalls.length > 0 ? (
                <div className="chat-composer-wrap">
                  <PermissionGateStrip
                    pendingCalls={pendingPermissionCalls}
                    onApprove={approvePendingPermissionCall}
                    onApproveAlways={approveAlwaysPendingPermissionCall}
                    onReject={denyPendingPermissionCall}
                    i18n={i18n}
                  />
                </div>
              ) : null}

              {imagePreview?.kind === 'image' && (imagePreview.dataUrl || imagePreview.filePath) ? (
                <ImageLightbox
                  source={imageLightboxSourceFromAttachment(imagePreview)}
                  isZh={isZh}
                  onClose={() => setImagePreview(null)}
                />
              ) : null}
            </div>
          </div>
        </InteractionStreamingContext.Provider>
      </InteractionActionsContext.Provider>
    </WorkspacePathContext.Provider>
  );
});
