import { TaskCancellationProvider } from '../state/TaskCancellation';
import { MatterBreadcrumb } from '../matter/MatterBreadcrumb';
import { useCallback, useId, useState } from 'react';
import { clientApi } from '../../clientApi';
import { EvidenceView } from '../drawer/EvidenceView';
import { readDrawerSession } from '../state/drawerState';
import { indexBotWork } from '../state/botWorkState';
import { useWorkspaceRead } from './workspaceRead';
import { CraftedObjectIcon, PeerIcon } from '../../ui/icons';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { MatterRun, PageMatterRef } from '@peer-agent/protocol';
import { MatterDetailView } from '../matter/MatterDetailView';
import { useMatterDetail } from '../matter/matterState';
import type { BotWorkIndex } from '../state/botWorkState';
import type { MatterTarget } from '../state/botNavigationState';

export function MatterSplit({
  target,
  full,
  onFull,
  onBot,
  onClose,
  onRun,
  onOrigin,
  work,
  i18n,
  botName,
}: {
  target: PageMatterRef;
  full: boolean;
  onBot: () => void;
  onFull: () => void;
  onClose: () => void;
  onRun: (matter: MatterTarget, run: MatterRun) => void;
  onOrigin: (id: string, message: string) => void;
  work?: BotWorkIndex;
  i18n: I18nRuntime;
  botName: string;
}) {
  const titleId = useId();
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
  const source = matter?.source;
  const pane = <MatterDetailView
    {...target}
    read={read}
    hidden={!!evidence}
    workIndex={work ?? sessions.data ?? indexBotWork([], false)}
    i18n={i18n}
    isZh={zh}
    onEvidence={(evidenceRef, turnId, task) => setEvidence({ evidenceRef, turnId, task, matterId: target.matterId })}
    onRun={run => { if (matter) onRun(matter, run); }}
  />;
  return (
    <aside className="ws-matter" data-full={full}>
      <header className="ws-actions">
        {full && matter ? (
          <MatterBreadcrumb
            workspaceId={target.workspaceId}
            matter={matter}
            botName={botName}
            isZh={zh}
            titleId={titleId}
            onBot={onBot}
            onMatter={() => setEvidence(null)}
          />
        ) : (
          <b>
            <CraftedObjectIcon kind="matter" size={18} />
            {matter ? '#' + matter.number + ' ' + matter.title : zh ? '任务书' : 'Matter'}
          </b>
        )}
        <button onClick={onFull}>
          {full ? (zh ? '分栏视图' : 'Split view') : zh ? '全宽视图' : 'Full width'}
        </button>
        <button onClick={onClose} aria-label={zh ? '关闭任务书' : 'Close dossier'}>
          <PeerIcon name="close" size={14} />
        </button>
      </header>
      {source?.originKind === 'group_chat' && source.validity === 'available' && (
        <button className="ws-origin" onClick={() => onOrigin(source.originGroupChatId, source.originMessageId)}>
          {zh ? '查看群聊消息' : 'Return to group message'} <PeerIcon name="arrowRight" size={14} />
        </button>
      )}
      {evidence && (
        <section>
          <button className="matter-text-button" onClick={() => setEvidence(null)}>
            {zh ? '返回任务书' : 'Back to dossier'}
          </button>
          <EvidenceView evidence={evidence} task={evidence.task} workspaceId={target.workspaceId} i18n={i18n} />
        </section>
      )}
      {work ? pane : <TaskCancellationProvider workspaceId={target.workspaceId} onRefresh={async () => {
        sessions.refresh();
        await read.reload();
      }}>{pane}</TaskCancellationProvider>}
    </aside>
  );
}
