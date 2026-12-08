import { TaskCancellationProvider } from '../state/TaskCancellation';
import { useCallback, useLayoutEffect, useRef, useState, type KeyboardEvent } from 'react';
import { clientApi } from '../../clientApi';
import { EvidenceView } from '../drawer/EvidenceView';
import { readDrawerSession } from '../state/drawerState';
import { indexBotWork } from '../state/botWorkState';
import { useWorkspaceRead } from './workspaceRead';
import { PeerIcon } from '../../ui/icons';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { MatterRun, PageMatterRef } from '@peer-agent/protocol';
import { MatterDetailView } from '../matter/MatterDetailView';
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
    onEvidence={(evidenceRef, turnId, task) => {
      evidenceTrigger.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
      setEvidence({ evidenceRef, turnId, task, matterId: target.matterId });
    }}
    onRun={run => { if (matter) onRun(matter, run); }}
  />;
  const onKeyDown = (event: KeyboardEvent) => {
    if (event.key !== 'Escape' || event.defaultPrevented || isImeKey(event.nativeEvent)) return;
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
      <button type="button" onClick={onFull}>
        {full ? (zh ? '分栏' : 'Split view') : (zh ? '全宽' : 'Full width')}
      </button>
      <button type="button" onClick={onClose} aria-label={zh ? '关闭任务书' : 'Close dossier'}>
        <PeerIcon name="close" size={14} />
      </button>
    </header>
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
