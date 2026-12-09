import { useEffect, useRef, useState, type RefObject } from 'react';
import type { ConversationHandoffOrigin, ConversationHandoffPreviewResult, DirectConversationRuntime } from '@peer-agent/protocol';
import { Dropdown } from '../../app/components/Dropdown';
import { Overlay } from '../../app/components/Overlay';
import { clientApi } from '../../clientApi';
import { runtimeReason } from '../../settings/runtimeCatalog';
import { runtimeDisplayName, runtimeSelectable, type RuntimeDirectoryEntry } from '../../settings/runtimeDirectoryState';
import { useRuntimeDirectory } from '../../settings/useRuntimeDirectory';
import { PeerIcon } from '../../ui/icons';
import { blankConversationLabel, handoffActionLabel, threadEngineEligible } from './globalPeerEngines';
import { handoffCanDiscardQueued, queuedInputHandoffNote } from './conversationRuntimeCopy';
import { ExecutorIcon, executorKindFromRuntime } from '../ExecutorIcon';
import '../styles/conversation-runtime.css';

export type ThreadAction = 'handoff' | 'blank';

function engineName(kind: string, _zh: boolean) {
  if (kind === 'peer') return 'Peer Core';
  if (kind === 'codex') return 'Codex CLI';
  if (kind === 'claude_code') return 'Claude Code';
  return kind;
}

function kilobytes(bytes: number) {
  return (bytes / 1024).toFixed(1);
}

function handoffReason(code: string, zh: boolean) {
  switch (code) {
    case 'active_run': return zh ? '源对话仍在执行' : 'The source conversation is still running';
    case 'pending_approval': return zh ? '源对话有待审批动作' : 'The source conversation has a pending approval';
    case 'queued_input': return zh ? '源对话有排队输入' : 'The source conversation has a queued input';
    case 'already_handed_off': return zh ? '源对话已经交接' : 'The source conversation has already been handed off';
    case 'unknown_outcome':
    case 'HANDOFF_BLOCKED_UNKNOWN_OUTCOME':
      return zh ? '有动作结果待核实，请先核对原对话' : 'Resolve the unknown action outcome in the source conversation';
    case 'HANDOFF_SOURCE_CHANGED':
    case 'HANDOFF_TARGET_CHANGED':
      return zh ? '交接信息已更新，请重新预览' : 'The handoff has changed. Refresh the preview';
    case 'HANDOFF_GOAL_UNAVAILABLE':
      return zh ? '没有可交接的目标' : 'There is no goal available to carry over';
    default: return runtimeReason(code, zh);
  }
}

export function LockedConversationMenu({ thread, row, zh, onAction }: {
  thread: DirectConversationRuntime;
  row?: RuntimeDirectoryEntry;
  zh: boolean;
  onAction: (action: ThreadAction) => void;
}) {
  const locked = thread.lockedRuntime;
  const label = locked ? row ? runtimeDisplayName(row, zh) : engineName(locked.kind, zh)
    : zh ? '历史对话' : 'Conversation history';
  const state = locked ? (zh ? '已锁定' : 'Locked') : (zh ? '只读' : 'Read only');
  const hint = thread.runtimeState === 'unavailable'
    ? (zh ? '冻结的实例不可用。可修复原实例或交接上下文。' : 'The locked instance is unavailable. Repair it or hand off the context.')
    : (locked && !thread.handoffDestinationId)
      ? (zh ? `当前会话已锁定使用 ${label}，开启新对话可切换其他引擎` : `This conversation is locked to ${label}. Start a new chat to switch engines.`)
      : (zh ? '原对话与草稿保留在此。' : 'The original conversation and draft are available here.');
  return <Dropdown value="" menuPlacement="up" className="bot-locked-runtime"
    ariaLabel={locked ? hint : `${label} · ${state}`} triggerLabel={locked ? label : `${label} · ${state}`} title={hint} menuLabel={hint}
    prefix={locked ? <ExecutorIcon kind={executorKindFromRuntime(locked.kind, row?.manifest.icon)} size={14} /> : undefined}
    suffix={locked ? <PeerIcon name="lock" size={11} className="bot-runtime-lock" /> : undefined}
    options={[
      ...(!thread.handoffDestinationId
        ? [{ value: 'handoff', label: handoffActionLabel(zh), hint: zh ? '新开对话' : 'New chat' }]
        : []),
      { value: 'blank', label: blankConversationLabel(zh), hint: zh ? '不带历史' : 'Empty chat' },
    ]}
    onChange={value => { if (value === 'handoff' || value === 'blank') onAction(value); }}
  />;
}

export function ConversationRuntimeDialog({ action, thread, workspaceId, zh, restoreFocusRef, onClose, onOpenThread, preferredTargetId }: {
  action: ThreadAction;
  thread: DirectConversationRuntime;
  workspaceId: string;
  zh: boolean;
  restoreFocusRef: RefObject<HTMLElement | null>;
  onClose: () => void;
  onOpenThread: (id: string) => void;
  /** Engine chosen in the unified capsule before this dialog opens. */
  preferredTargetId?: string;
}) {
  const { entries } = useRuntimeDirectory();
  const eligible = entries.filter(row => threadEngineEligible(
    row.source,
    runtimeSelectable(row),
    row.instance.instanceId,
    thread.lockedRuntime?.instanceId,
  ));
  const [selection, setSelection] = useState(preferredTargetId ?? '');
  const target = eligible.find(row => row.instance.instanceId === selection) ?? eligible[0];
  const targetId = target?.instance.instanceId ?? '';
  const sourceId = thread.conversationId;
  const [preview, setPreview] = useState<{ target: string; result: ConversationHandoffPreviewResult }>();
  const [refresh, setRefresh] = useState(0);
  const [inFlight, setInFlight] = useState(false);
  const [error, setError] = useState('');
  const committed = useRef('');
  const retry = useRef<{ key: string; operationId: string } | undefined>(undefined);
  useEffect(() => {
    if (action !== 'handoff' || !sourceId || !targetId) return;
    let current = true;
    void clientApi.projectConversationHandoffPreview({
      workspaceId, sourceConversationId: sourceId, targetInstanceId: targetId,
    }).then(result => {
      if (current) setPreview({ target: targetId, result });
    }).catch(() => {
      if (current) setPreview({ target: targetId, result: { ok: false, code: 'peer_core_not_ready' } });
    });
    return () => { current = false; };
  }, [action, refresh, sourceId, targetId, workspaceId]);

  const receipt = preview?.target === targetId ? preview.result : undefined;
  const readyPreview = receipt?.ok ? receipt : undefined;
  const blockers = readyPreview?.blockers ?? [];
  const discardQueued = handoffCanDiscardQueued(blockers);
  const canCommit = Boolean(targetId) && (action === 'blank' ||
    Boolean(readyPreview?.pack && readyPreview.targetAdmission.admitted && (readyPreview.settled || discardQueued)));
  const title = action === 'handoff'
    ? zh ? '交接上下文到新对话' : 'Hand off context to a new chat'
    : zh ? '新开空白对话' : 'Start a blank chat';
  const rows = readyPreview?.pack ? [
    { key: zh ? '当前目标' : 'Current goal', values: [readyPreview.pack.currentGoal] },
    { key: zh ? '关键决定' : 'Decisions', values: readyPreview.pack.decisions },
    { key: zh ? '涉及文件' : 'Files', values: readyPreview.pack.touchedFiles.map(path => {
      const revision = readyPreview.pack?.fileRevisions?.[path];
      return revision ? `${path} · ${revision.slice(0, 19)}` : path;
    }), code: true },
    { key: zh ? '未决问题' : 'Open questions', values: readyPreview.pack.openQuestions },
  ] : [];
  const status = readyPreview
    ? (readyPreview.settled ? (zh ? '源对话已停稳' : 'Source conversation has settled')
      : [readyPreview.blockers.map(code => handoffReason(code, zh)).join(' · '), discardQueued ? queuedInputHandoffNote(zh) : ''].filter(Boolean).join(' '))
    : receipt ? handoffReason(receipt.ok ? 'HANDOFF_GOAL_UNAVAILABLE' : receipt.code, zh)
      : (targetId ? (zh ? '正在检查源对话' : 'Checking the source conversation')
        : (zh ? '暂无已准入的目标引擎' : 'No eligible target engine'));

  async function submit(requestClose: () => void) {
    if (!canCommit || inFlight) return;
    setInFlight(true);
    setError('');
    try {
      let result;
      if (action === 'blank') {
        result = await clientApi.projectAgentCreateDirectConversation({ workspaceId, targetInstanceId: targetId });
      } else {
        if (!readyPreview || !sourceId) return;
        const targetRevision = readyPreview.targetAdmission.revision;
        const key = JSON.stringify([sourceId, targetId, readyPreview.sourceRevision, targetRevision, discardQueued]);
        if (retry.current?.key !== key) retry.current = { key, operationId: crypto.randomUUID() };
        result = await clientApi.projectConversationHandoffCommit({
          workspaceId, sourceConversationId: sourceId, targetInstanceId: targetId,
          targetRevision, sourceRevision: readyPreview.sourceRevision, operationId: retry.current.operationId,
          ...(discardQueued ? { discardQueuedInputs: true } : {}),
        });
      }
      if (!result.ok) {
        setError(handoffReason(result.code, zh) + (result.message && result.message !== result.code ? ` · ${runtimeReason(result.message, zh)}` : ''));
        return;
      }
      committed.current = result.conversationId;
      requestClose();
    } catch {
      setError(runtimeReason('peer_core_not_ready', zh));
    } finally {
      setInFlight(false);
    }
  }
  return <Overlay ariaLabel={title} panelClassName="bot-handoff-modal" backdropClassName="bot-handoff-backdrop"
    restoreFocusRef={restoreFocusRef} onRequestClose={() => !inFlight || Boolean(committed.current)}
    onClose={() => { if (committed.current) onOpenThread(committed.current); onClose(); }}>
    {({ requestClose }) => <>
      <header className="bot-handoff-header">
        <div>
          <h2>{title}</h2>
          <p>{action === 'handoff'
            ? (zh ? '同一位 Bot，新开一条锁定目标引擎的对话。' : 'Start a conversation with the same Bot on the selected engine.')
            : (zh ? '首发后锁定本对话引擎。' : 'Sending the first message locks this conversation to its engine.')}</p>
        </div>
        <button type="button" className="bot-handoff-close" aria-label={zh ? '关闭' : 'Close'} disabled={inFlight} onClick={requestClose}>
          <PeerIcon name="close" size={14} />
        </button>
      </header>
      {action === 'handoff' && <div className={`bot-handoff-guard${readyPreview && !readyPreview.settled ? ' is-blocked' : ''}`} role="status">
        <span><i aria-hidden="true" data-state={readyPreview?.settled ? 'settled' : 'pending'} />{status}</span>
        <button type="button" className="bot-handoff-refresh" disabled={inFlight || !targetId} onClick={() => { setPreview(undefined); setError(''); setRefresh(value => value + 1); }}>
          {zh ? '重新检查' : 'Check again'}
        </button>
      </div>}
      <div className="bot-handoff-target">
        <span>{zh ? '目标执行引擎' : 'Target engine'}</span>
        <Dropdown className="bot-handoff-target-picker" ariaLabel={zh ? '目标执行引擎' : 'Target engine'} value={targetId}
          disabled={inFlight || !eligible.length} placeholder={zh ? '没有可用引擎' : 'No available engines'}
          options={eligible.map(row => ({ value: row.instance.instanceId, label: runtimeDisplayName(row, zh) }))}
          onChange={value => { setSelection(value); setError(''); }} />
      </div>
      {action === 'handoff' && <>
        <section className="bot-handoff-pack">
          <div className="bot-handoff-pack-head">
            <strong>{zh ? '交接简报' : 'Context brief'}</strong>
            {readyPreview?.byteLength != null && <span title={`${readyPreview.byteLength} bytes UTF-8`}>
              {kilobytes(readyPreview.byteLength)} KB / 8.0 KB{readyPreview.truncated ? (zh ? ' · 已截断' : ' · Truncated') : ''}
            </span>}
          </div>
          {rows.length > 0 ? <dl className="bot-handoff-pack-list">
            {rows.map(row => <div className="bot-handoff-pack-item" key={row.key}>
              <dt>{row.key}</dt>
              <dd>{row.values.length ? row.values.map((value, index) => row.code ? <code key={index}>{value}</code> : <span key={index}>{value}</span>)
                : <span className="bot-handoff-empty">{zh ? '无' : 'None'}</span>}</dd>
            </div>)}
          </dl> : readyPreview?.settled && <p className="bot-handoff-safety">{handoffReason('HANDOFF_GOAL_UNAVAILABLE', zh)}</p>}
        </section>
        <p className="bot-handoff-safety">{zh
          ? '简报只携带可读的工作上下文。密钥、旧授权、审批记录和隐藏推理留在原处。'
          : 'The brief carries readable work context. Credentials, prior grants, approvals and hidden reasoning stay at the source.'}</p>
      </>}
      {readyPreview?.targetAdmission.admitted === false && <p className="bot-handoff-error" role="alert">
        {runtimeReason(readyPreview.targetAdmission.diagnostic || readyPreview.targetAdmission.code || 'runtime_save_failed', zh)}
      </p>}
      {error && <p className="bot-handoff-error" role="alert">{error}</p>}
      <footer className="bot-handoff-footer">
        <button type="button" className="bot-handoff-cancel" disabled={inFlight} onClick={requestClose}>{zh ? '取消' : 'Cancel'}</button>
        <button type="button" className="bot-handoff-confirm" disabled={!canCommit || inFlight} onClick={() => void submit(requestClose)}>
          {inFlight ? (zh ? '正在创建…' : 'Creating…') : action === 'handoff'
            ? (discardQueued
              ? (zh ? '放弃排队输入并交接' : 'Discard queued input and hand off')
              : (zh ? '创建新对话并交接' : 'Create chat and hand off'))
            : (zh ? '创建空白对话' : 'Create blank chat')}
        </button>
      </footer>
    </>}
  </Overlay>;
}

export function ConversationHandoffLink({ origin, destination, zh, onOpen }: {
  origin?: ConversationHandoffOrigin;
  destination?: string | null;
  zh: boolean;
  onOpen: (id: string) => void;
}) {
  return origin || destination ? <div className="bot-handoff-origin">
    {origin && <>
      <div>
        <strong>{zh ? `承接自「${origin.sourceTitle}」` : `Continued from “${origin.sourceTitle}”`}</strong>
        <span> · {!origin.sourceKind ? (zh ? '历史线程' : 'Legacy chat')
          : engineName(origin.sourceKind, zh)} · {kilobytes(origin.packBytes)} KB {zh ? '交接简报' : 'context brief'}</span>
      </div>
      <button type="button" onClick={() => onOpen(origin.sourceConversationId)}>{zh ? '查看原对话' : 'View original chat'}<PeerIcon name="arrowUpRight" size={12} /></button>
    </>}
    {destination && <button type="button" onClick={() => onOpen(destination)}>{zh ? '打开承接对话' : 'Open the handoff chat'}<PeerIcon name="arrowUpRight" size={12} /></button>}
  </div> : null;
}
