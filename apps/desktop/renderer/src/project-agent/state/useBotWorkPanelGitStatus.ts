import { useEffect, useRef, useState } from 'react';
import { clientApi } from '../../clientApi';
import { BOT_GIT_REFRESH } from './botGitRefresh';
import type { BotGitRepository } from '@peer-agent/protocol';
import type { WorkPanelGitStatus } from '../gitStatusTypes';
import type { BotSwitchSlot } from './botSwitchViewCache';

type GitStatus = Extract<WorkPanelGitStatus, { kind: 'status' }>;
export type BotWorkPanelGitView = { readonly path: string | null; readonly status?: GitStatus; readonly repos?: readonly BotGitRepository[] };

export function useBotWorkPanelGitStatus(workspaceId: string, workspacePath: string | null, open: boolean, workRevision: string, slot?: BotSwitchSlot | null) {
  const [attempt, setAttempt] = useState(0);
  const forceRefresh = useRef<{ workspaceId: string } | null>(null);
  const [view, setView] = useState<{ owner: string; path: string | null; status?: GitStatus; repos?: readonly BotGitRepository[]; loading: boolean; error?: boolean }>();
  useEffect(() => {
    if (!open || !workspaceId) { setView(undefined); return; }
    let disposed = false;
    const ticket = slot?.begin('workGit');
    const cached = slot?.read('workGit')?.value;
    const sameOwner = (previous: typeof view) => previous?.owner === workspaceId && previous.path === workspacePath;
    const update = (next: { status?: GitStatus; repos?: readonly BotGitRepository[]; loading: boolean; error?: boolean }, retain = false) => {
      if (!next.loading) {
        if (next.error) ticket?.fail();
        else ticket?.commit({ path: workspacePath, status: next.status, repos: next.repos });
      }
      if (!disposed) setView(previous => {
        const value = sameOwner(previous) ? previous : cached?.path === workspacePath ? cached : undefined;
        return { owner: workspaceId, path: workspacePath, status: retain ? value?.status : undefined,
          repos: retain ? value?.repos : undefined, ...next };
      });
    };
    update({ loading: true }, true);
    // Coalesce short bursts of session transitions; no polling while idle or closed.
    const timer = setTimeout(async () => {
      try {
        const refresh = forceRefresh.current?.workspaceId === workspaceId;
        forceRefresh.current = null;
        const result = await clientApi.projectAgentReadGitStatus({ workspaceId, ...(refresh ? { refresh: true } : {}) });
        if (result.kind === 'unavailable') update({ loading: false, error: true }, true);
        else if (result.kind === 'status') update({ loading: false, status: result });
        else if (result.kind === 'not-git' && (!disposed || ticket?.current())) {
          const overview = await clientApi.projectAgentGitOverview({ workspaceId });
          if (overview.ok) update({ loading: false, repos: overview.mode === 'multi' ? overview.repos : undefined });
          else update({ loading: false, error: true }, true);
        } else update({ loading: false });
      } catch { update({ loading: false, error: true }, true); }
    }, 120);
    return () => { disposed = true; clearTimeout(timer); };
  }, [workspaceId, workspacePath, open, workRevision, attempt, slot]);
  useEffect(() => {
    if (!open) return;
    const refresh = (event: Event) => {
      if ((event as CustomEvent<string>).detail === workspaceId) setAttempt(value => value + 1);
    };
    window.addEventListener(BOT_GIT_REFRESH, refresh);
    return () => window.removeEventListener(BOT_GIT_REFRESH, refresh);
  }, [workspaceId, open]);
  const current = open && view?.owner === workspaceId && view.path === workspacePath ? view : undefined;
  const cached = slot?.read('workGit')?.value;
  const known = current ?? (open && cached?.path === workspacePath ? cached : undefined);
  return { status: known?.status, repos: known?.repos, loading: current?.loading ?? false, error: current?.error ?? false,
    reload: () => {
      forceRefresh.current = { workspaceId };
      setAttempt(value => value + 1);
    } };
}
