import { useRef, useState } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import { clientApi } from '../../clientApi';
import { PeerIcon } from '../../ui/icons';
import { useResourceRead } from '../../ui/resources/useResourceState';
import { useResourceWorkspaceActions, useResourceWorkspaceReady } from '../../workbench/ResourceWorkspaceContext';
import { HistorySheet } from '../HistorySheet';
import { TaskConversationButton } from '../drawer/TaskConversationButton';
import type { DrawerSession } from '../state/drawerState';
import { canResumeArchivedSession } from '../state/botWorkPanelState';

export function ArchivedWorkActions({ workspaceId, workspacePath, session, i18n, onRefresh, onOpenRecord, onOpenBot }: {
  workspaceId: string;
  workspacePath: string;
  session: DrawerSession;
  i18n: I18nRuntime;
  onRefresh: () => Promise<void>;
  onOpenRecord: () => void;
  onOpenBot: () => void;
}) {
  const request = useRef<string | null>(null);
  const lock = useRef(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(false);
  const [resumed, setResumed] = useState(false);
  async function resume() {
    if (lock.current || resumed || !canResumeArchivedSession(session)) return;
    lock.current = true;
    setBusy(true);
    setError(false);
    try {
      request.current ??= crypto.randomUUID();
      const result = await clientApi.projectAgentResumeSession({ workspaceId, sessionId: session.sessionId, requestId: request.current });
      if (!result.ok) {
        request.current = null;
        setError(true);
        await onRefresh();
        return;
      }
      setResumed(true);
      await onRefresh();
    } catch {
      setError(true);
    } finally {
      lock.current = false;
      setBusy(false);
    }
  }
  return <div className="bot-work-history-actions">
    <TaskConversationButton className="matter-text-button" workspaceId={workspaceId} workspacePath={workspacePath}
      session={session} title={session.title} i18n={i18n} onOpenFallback={onOpenRecord} onOpenBot={onOpenBot} />
    {canResumeArchivedSession(session) && !resumed && <button className="matter-text-button" type="button" disabled={busy}
      onClick={() => void resume()}><PeerIcon name="back" size={13} />{i18n.t('projectAgent.drawer.resume')}</button>}
    {error && <span role="alert">{i18n.t('projectAgent.drawer.resumeFailed')}</span>}
  </div>;
}

export function ClassicWorkHistory({ workspaceId, workspacePath, query, i18n }: {
  workspaceId: string; workspacePath: string; query: string; i18n: I18nRuntime;
}) {
  const actions = useResourceWorkspaceActions();
  const ready = useResourceWorkspaceReady();
  const read = useResourceRead(JSON.stringify([workspaceId, workspacePath]), async () => {
    const result = await clientApi.projectAgentListHistory({ workspaceId, workspacePath });
    if (!result?.ok) throw new Error('HISTORY_UNAVAILABLE');
    return result;
  });
  const [open, setOpen] = useState(false);
  const opener = useRef<HTMLButtonElement>(null);
  const history = read.value?.history ?? [];
  const goals = read.value?.goals?.filter(goal => goal.title.toLocaleLowerCase().includes(query)) ?? [];
  return <>
    {read.error && <button className="matter-text-button" type="button" onClick={() => void read.reload()}>{i18n.t('resources.retryRead')}</button>}
    {history.some(item => (item.title || item.id).toLocaleLowerCase().includes(query)) && <button
      type="button" ref={opener} className="bot-work-panel-link" onClick={() => setOpen(true)}>
      <PeerIcon name="historyLog" size={14} />{i18n.t('projectAgent.workPanel.classicHistory')}<PeerIcon name="chevronRight" size={12} />
    </button>}
    {goals.filter(goal => goal.conversationId).map(goal => <button key={goal.planId} type="button" className="bot-work-panel-link"
      disabled={!ready}
      onClick={() => actions?.openConversation({ workspaceId, workspacePath, conversationId: goal.conversationId, title: goal.title })}>
      <PeerIcon name="fileText" size={14} />{goal.title}<PeerIcon name="chevronRight" size={12} />
    </button>)}
    {open && <HistorySheet open workspaceId={workspaceId} items={history} i18n={i18n} restoreFocusRef={opener}
      onClose={() => setOpen(false)} onContinued={() => setOpen(false)} />}
  </>;
}
