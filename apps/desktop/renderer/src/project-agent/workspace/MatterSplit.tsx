import { Archive, LegacyOrigin } from '../conversation/ProjectionHistory';
import { useProjection } from '../state/useBotProjection';
import { TaskCancellationProvider } from '../state/TaskCancellation';
import { useCallback, useId, useLayoutEffect, useRef, useState, type KeyboardEvent } from 'react';
import { Overlay } from '../../app/components/Overlay';
import { clientApi } from '../../clientApi';
import { EvidenceView } from '../drawer/EvidenceView';
import { readDrawerSession } from '../state/drawerState';
import { indexBotWork } from '../state/botWorkState';
import { useWorkspaceRead } from './workspaceRead';
import { PeerIcon } from '../../ui/icons';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { MatterRun, PageMatterRef } from '@peer-agent/protocol';
import { matterForceCloseReason } from '../matter/collaboration';
import { MatterDetailView } from '../matter/MatterDetailView';
import { MatterHandoffDialog } from '../matter/MatterHandoffDialog';
import { matterPresentation } from '../state/matterDisplayState';
import { useMatterDetail } from '../matter/matterState';
import type { BotWorkIndex } from '../state/botWorkState';
import { isImeKey } from '../../chat/state/compositionGuard';
import type { MatterTarget } from '../state/botNavigationState';

export function MatterSplit({
  target,
  full,
  onFull,
  hidden,
  embedded = false,
  onBack,
  onClose,
  onRun,
  onOrigin,
  work,
  i18n,
  botName,
}: {
  target: PageMatterRef & { focusDecision?: boolean; replyTarget?: { id: string }; dossier?: 'report' | 'spec' | 'diff' | 'timeline'; diffPath?: string };
  full: boolean;
  hidden: boolean;
  embedded?: boolean;
  onBack: () => void;
  onFull: () => void;
  onClose: () => void;
  onRun: (matter: MatterTarget, run: MatterRun) => void;
  onOrigin: (message: string, groupId?: string) => void;
  work?: BotWorkIndex;
  i18n: I18nRuntime;
  botName: string;
}) {
  const back = useRef<HTMLButtonElement>(null);
  const evidenceTrigger = useRef<HTMLElement | null>(null);
  useLayoutEffect(() => { if (!target.focusDecision && !target.replyTarget) back.current?.focus({ preventScroll: true }); }, [target.matterId, target.focusDecision]);
  const projection = useProjection();
  const [archived,setArchived] = useState<string>();
  const read = useMatterDetail(target.workspaceId, target.matterId, !!projection);
  const [evidence, setEvidence] = useState<{
    evidenceRef: string; turnId?: string; matterId: string; task?: { sessionId: string; planId: string; followUpEpoch: number };
  } | null>(null);
  const activeEvidence = evidence?.matterId === target.matterId ? evidence : null;
  useLayoutEffect(() => {
    setEvidence(current => (current && current.matterId !== target.matterId ? null : current));
  }, [target.matterId]);
  useLayoutEffect(() => {
    if (activeEvidence) back.current?.focus({ preventScroll: true });
  }, [activeEvidence]);
  const sessions = useWorkspaceRead(
    target.workspaceId,
    useCallback(async () => {
      if (work) return work;
      const result = await clientApi.projectAgentListSessions({
        workspaceId: target.workspaceId,
        includeMatterOwners: true,
      });
      return indexBotWork(
        (result.sessions ?? []).map(readDrawerSession).filter((session) => !!session),
        result.ok,
      );
    }, [target.workspaceId, work, read.value?.matter.revision]),
  );
  const matter = read.value?.matter;
  const zh = i18n.locale.startsWith('zh');
  const [menu, setMenu] = useState(false);
  const [handoff, setHandoff] = useState(false);
  const menuId = useId();
  const menuButton = useRef<HTMLButtonElement>(null);
  const menuEdge = useRef<HTMLSpanElement>(null);
  const paneAsk = useRef<(() => void) | null>(null);
  const review = matter ? matterPresentation({ ...matter, runs: read.value?.runs ?? [] }).display === 'review' : false;
  const handoffFrom = read.value?.runs[0]?.runtimeIdentity?.runtimeInstanceId ?? '';
  async function exportMarkdown() {
    if (!matter) return;
    const result = await clientApi.projectMatter({ method: 'export_markdown', workspaceId: target.workspaceId, matterId: matter.matterId });
    if (result.ok) await navigator.clipboard.writeText(result.markdown);
    setMenu(false);
  }
  async function closeNow() {
    if (!matter) return;
    const preview = await clientApi.projectMatter({ method: 'close_preview', workspaceId: target.workspaceId, matterId: matter.matterId });
    if (!preview.ok) return;
    const version = {
      workspaceId: target.workspaceId, matterId: matter.matterId, revision: preview.revision,
      briefRevision: preview.briefRevision, operationId: crypto.randomUUID(),
    };
    const blockers = preview.closingBlockers ?? [];
    await clientApi.projectMatter(blockers.length
      ? { ...version, method: 'force_close', forceReason: matterForceCloseReason('', zh) }
      : { ...version, method: 'close' });
    setMenu(false);
    await read.reload();
  }
  const closeEvidence = () => {
    setEvidence(null);
    requestAnimationFrame(() => {
      const trigger = evidenceTrigger.current;
      if (trigger && trigger.isConnected) trigger.focus({ preventScroll: true });
      else back.current?.focus({ preventScroll: true });
    });
  };
  const pane = <MatterDetailView
    {...target}
    focusRequest={target}
    read={read}
    hidden={hidden || !!activeEvidence}
    botName={botName}
    onOrigin={onOrigin}
    workIndex={work ?? sessions.data ?? indexBotWork([], false)}
    i18n={i18n}
    isZh={zh}
    askCancelRef={paneAsk}
    onEvidence={(evidenceRef, turnId, task) => {
      setMenu(false);
      evidenceTrigger.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
      setEvidence({ evidenceRef, turnId, task, matterId: target.matterId });
    }}
    onRun={run => { if (matter) onRun(matter, run); }}
  />;
  const onKeyDown = (event: KeyboardEvent) => {
    if (event.key !== 'Escape' || event.defaultPrevented || isImeKey(event.nativeEvent)) return;
    if (menu || handoff) return;
    event.preventDefault();
    event.stopPropagation();
    if (activeEvidence) closeEvidence();
    else onClose();
  };
  const matterLabel = `${zh ? '任务书' : 'Matter'}${matter ? ` #${matter.number}` : ''}`;
  const source = matter?.source;
  const projectedPres = projection?.snapshot?.items.find(m => m.matterId === target.matterId)?.presentation
    ?? matter?.presentation;
  const continueInMainChat = () => {
    const prompt = matter
      ? (zh ? `继续推进任务书 #${matter.number}（${matter.title}）：` : `Continue Matter #${matter.number} (${matter.title}): `)
      : (zh ? '引用此归档任务继续推进：' : 'Continue from archived task: ');
    if (typeof window !== 'undefined') {
      window.dispatchEvent(new CustomEvent('peer:prefill-bot-composer', {
        detail: { workspaceId: target.workspaceId, text: prompt },
      }));
    }
    setArchived(undefined);
    onClose();
  };
  if (projection && archived === target.matterId) return <aside className="projection-history" onKeyDown={onKeyDown}>
    <button type="button" onClick={() => setArchived(undefined)}><PeerIcon name="chevronLeft" size={14}/>{matterLabel}</button>
    <div className="projection-archive-head">
      <span className="projection-archive-badge" data-archive-badge="legacy-readonly">
        <PeerIcon name="historyLog" size={13}/>
        <span>{zh ? '迁移自旧版 · 只读归档' : 'Migrated from legacy version · Read-only archive'}</span>
      </span>
    </div>
    <h3>{matter ? matter.title : matterLabel}</h3>
    {projectedPres ? (
      <div className="projection-actions">
        <span className="projection-badge" data-tone={projectedPres.tone} data-phase={projectedPres.phase}>
          {projectedPres.badgeLabel[zh ? 'zh' : 'en']}
        </span>
        {projectedPres.detailLine ? <small>{projectedPres.detailLine[zh ? 'zh' : 'en']}</small> : null}
      </div>
    ) : null}
    <div className="projection-actions">
      <button type="button" className="projection-primary" data-archive-action="continue-in-main-chat" onClick={continueInMainChat}>
        <PeerIcon name="arrowUpRight" size={13}/>{zh ? '在主聊引用继续' : 'Continue in main chat'}
      </button>
    </div>
    {source?.originKind !== 'group_chat' && source?.chatId && source.messageId &&
      <LegacyOrigin sourceConversationId={source.chatId}
              originalOrdinal={'originalOrdinal' in source && typeof source.originalOrdinal === 'number' ? source.originalOrdinal : undefined} messageId={source.messageId} jump={onOrigin}/>}
    <Archive key={JSON.stringify([projection.scope,target.matterId])} matterId={target.matterId}/>
  </aside>;
  const body = <>
    <header className="ws-actions matter-ledger-bar">
      <nav aria-label={zh ? '当前位置' : 'Breadcrumb'}>
        {activeEvidence ? <>
          <button type="button" ref={back} onClick={closeEvidence}><PeerIcon name="chevronLeft" size={13} />
            {matterLabel}</button>
          <span aria-hidden="true">/</span>
          <span>{zh ? '查看内容' : 'View content'}</span>
        </> : <>
          <button type="button" ref={back} onClick={onBack}><PeerIcon name="chevronLeft" size={13} />
            {zh ? '工作现场' : 'Work panel'}</button>
          <span aria-hidden="true">/</span>
          <span>{matterLabel}</span>
        </>}
      </nav>
      <div className="matter-ledger-tools">
        {projection && <span className="projection-history"><button type="button" onClick={() => setArchived(target.matterId)}>
          <PeerIcon name="historyLog" size={14}/>{zh ? '历史归档' : 'Archive'}</button></span>}
        {!activeEvidence ? <>
          <span ref={menuEdge} className="matter-ledger-menu-edge" aria-hidden="true" />
          <button type="button" ref={menuButton} aria-expanded={menu} aria-haspopup="menu" aria-controls={menu ? menuId : undefined} aria-label={zh ? '更多操作' : 'More actions'} onClick={() => setMenu(open => !open)}>
            <PeerIcon name="ellipsis" size={15} />
          </button>
          {menu && matter && (menuEdge.current ?? menuButton.current) ? (
            <Overlay
              id={menuId}
              anchor={(menuEdge.current ?? menuButton.current)!}
              restoreFocusRef={menuButton}
              ariaLabel={zh ? '更多操作' : 'More actions'}
              panelClassName="matter-ledger-menu"
              onClose={() => setMenu(false)}
            >
              {({ requestClose }) => (
                <div className="matter-ledger-menu-list" role="menu">
                  <button type="button" role="menuitem" onClick={() => { requestClose(); void exportMarkdown(); }}><PeerIcon name="fileText" size={14} />{zh ? '导出 Markdown' : 'Export Markdown'}</button>
                  <button type="button" role="menuitem" disabled={!handoffFrom} onClick={() => { setMenu(false); setHandoff(true); }}><PeerIcon name="refresh" size={14} />{zh ? '交接执行引擎' : 'Hand off engine'}</button>
                  {review ? <button type="button" role="menuitem" onClick={() => { requestClose(); void closeNow(); }}><PeerIcon name="check" size={14} />{zh ? '提前标记完成' : 'Mark done early'}</button> : null}
                  <span className="matter-ledger-menu-sep" />
                  <button type="button" role="menuitem" className="is-danger" onClick={() => { setMenu(false); paneAsk.current?.(); }}>
                    <PeerIcon name="trash" size={14} />{zh ? '取消任务书' : 'Cancel matter'}
                  </button>
                </div>
              )}
            </Overlay>
          ) : null}
        </> : null}
        <button type="button" onClick={onFull} aria-label={full ? (zh ? '分栏' : 'Split view') : (zh ? '全宽展开' : 'Expand')}>
          <PeerIcon name="maximize" size={14} />
        </button>
        <button type="button" onClick={onClose} aria-label={zh ? '关闭面板' : 'Close panel'}>
          <PeerIcon name="close" size={14} />
        </button>
      </div>
    </header>
    {handoff && matter ? <MatterHandoffDialog workspaceId={target.workspaceId} matterId={matter.matterId} from={handoffFrom} zh={zh}
      restoreFocusRef={menuButton} onClose={() => setHandoff(false)} onCommitted={() => { setHandoff(false); void read.reload(); }} /> : null}
    {activeEvidence ? (
      <section className="matter-evidence-pane" tabIndex={-1} aria-label={zh ? '查看内容' : 'View content'}>
        <div className="matter-evidence-body">
          <EvidenceView evidence={activeEvidence} task={activeEvidence.task} workspaceId={target.workspaceId} i18n={i18n} />
        </div>
      </section>
    ) : null}
    {work ? pane : <TaskCancellationProvider workspaceId={target.workspaceId} onRefresh={async () => {
      sessions.refresh();
      await read.reload();
    }}>{pane}</TaskCancellationProvider>}
  </>;
  if (embedded) return <div className="matter-detail-layer" data-full={full} data-evidence-open={activeEvidence ? 'true' : undefined} onKeyDown={onKeyDown}>{body}</div>;
  return <aside className="ws-matter" data-full={full} data-evidence-open={activeEvidence ? 'true' : undefined} hidden={hidden} onKeyDown={onKeyDown}>{body}</aside>;
}
