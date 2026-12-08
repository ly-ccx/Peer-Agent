import { TaskCancellationProvider } from '../state/TaskCancellation';
import { useCallback, useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent } from 'react';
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
  target: PageMatterRef & { focusDecision?: boolean; dossier?: 'report' | 'spec' | 'diff' | 'timeline'; diffPath?: string };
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
  useLayoutEffect(() => { if (!target.focusDecision) back.current?.focus({ preventScroll: true }); }, [target.matterId, target.focusDecision]);
  const read = useMatterDetail(target.workspaceId, target.matterId);
  const [evidence, setEvidence] = useState<{
    evidenceRef: string; turnId?: string; matterId: string; task?: { sessionId: string; planId: string; followUpEpoch: number };
  } | null>(null);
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
  const menuButton = useRef<HTMLButtonElement>(null);
  const menuPanel = useRef<HTMLDivElement>(null);
  const paneAsk = useRef<(() => void) | null>(null);
  const closeMenu = () => {
    setMenu(false);
    menuButton.current?.focus({ preventScroll: true });
  };
  useEffect(() => {
    if (!menu) return undefined;
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target;
      if (!(target instanceof Node)) return;
      if (menuButton.current?.contains(target) || menuPanel.current?.contains(target)) return;
      closeMenu();
    };
    const onEscape = (event: globalThis.KeyboardEvent) => {
      if (event.key !== 'Escape' || event.defaultPrevented || isImeKey(event)) return;
      event.preventDefault();
      event.stopPropagation();
      closeMenu();
    };
    document.addEventListener('pointerdown', onPointerDown);
    document.addEventListener('keydown', onEscape);
    return () => {
      document.removeEventListener('pointerdown', onPointerDown);
      document.removeEventListener('keydown', onEscape);
    };
  }, [menu]);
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
    requestAnimationFrame(() => evidenceTrigger.current?.focus({ preventScroll: true }));
  };
  const pane = <MatterDetailView
    {...target}
    read={read}
    hidden={hidden || !!evidence}
    botName={botName}
    onOrigin={onOrigin}
    workIndex={work ?? sessions.data ?? indexBotWork([], false)}
    i18n={i18n}
    isZh={zh}
    askCancelRef={paneAsk}
    onEvidence={(evidenceRef, turnId, task) => {
      evidenceTrigger.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
      setEvidence({ evidenceRef, turnId, task, matterId: target.matterId });
    }}
    onRun={run => { if (matter) onRun(matter, run); }}
  />;
  const onKeyDown = (event: KeyboardEvent) => {
    if (event.key !== 'Escape' || event.defaultPrevented || isImeKey(event.nativeEvent)) return;
    if (menu) return;
    event.preventDefault();
    event.stopPropagation();
    if (evidence) closeEvidence();
    else onClose();
  };
  const body = <>
    <header className="ws-actions matter-ledger-bar">
      <nav aria-label={zh ? '当前位置' : 'Breadcrumb'}>
        <button type="button" ref={back} onClick={onBack}><PeerIcon name="chevronLeft" size={13} />
          {zh ? '工作现场' : 'Work panel'}</button>
        <span aria-hidden="true">/</span>
        <span>{zh ? '任务书' : 'Matter'}{matter && ` #${matter.number}`}</span>
      </nav>
      <div className="matter-ledger-tools">
        <button type="button" ref={menuButton} aria-expanded={menu} aria-label={zh ? '更多操作' : 'More actions'} onClick={() => setMenu(open => !open)}>
          <PeerIcon name="ellipsis" size={15} />
        </button>
        {menu && matter ? <div className="matter-ledger-menu" role="menu" ref={menuPanel}>
          <button type="button" role="menuitem" onClick={() => void exportMarkdown()}><PeerIcon name="fileText" size={14} />{zh ? '导出 Markdown' : 'Export Markdown'}</button>
          <button type="button" role="menuitem" disabled={!handoffFrom} onClick={() => { setMenu(false); setHandoff(true); }}><PeerIcon name="refresh" size={14} />{zh ? '交接执行引擎' : 'Hand off engine'}</button>
          {review ? <button type="button" role="menuitem" onClick={() => void closeNow()}><PeerIcon name="check" size={14} />{zh ? '提前标记完成' : 'Mark done early'}</button> : null}
          <span className="matter-ledger-menu-sep" />
          <button type="button" role="menuitem" className="is-danger" onClick={() => { setMenu(false); paneAsk.current?.(); }}>
            <PeerIcon name="trash" size={14} />{zh ? '取消任务书' : 'Cancel matter'}
          </button>
        </div> : null}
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
    {evidence && (
      <section>
        <button className="matter-text-button" onClick={closeEvidence}>
          {zh ? '返回任务书' : 'Back to dossier'}
        </button>
        <EvidenceView evidence={evidence} task={evidence.task} workspaceId={target.workspaceId} i18n={i18n} />
      </section>
    )}
    {work ? pane : <TaskCancellationProvider workspaceId={target.workspaceId} onRefresh={async () => {
      sessions.refresh();
      await read.reload();
    }}>{pane}</TaskCancellationProvider>}
  </>;
  if (embedded) return <div className="matter-detail-layer" data-full={full} onKeyDown={onKeyDown}>{body}</div>;
  return <aside className="ws-matter" data-full={full} hidden={hidden} onKeyDown={onKeyDown}>{body}</aside>;
}
