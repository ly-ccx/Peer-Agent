import { useEffect, useState } from 'react';
import { clientApi } from '../../clientApi';
import { BOT_GIT_REFRESH } from './botGitRefresh';
import type { BotGitRepository } from '@peer-agent/protocol';
import type { WorkPanelGitStatus } from '../gitStatusTypes';

type GitStatus = Extract<WorkPanelGitStatus, { kind: 'status' }>;

export function useBotWorkPanelGitStatus(workspaceId: string, workspacePath: string | null, open: boolean, workRevision: string) {
  const [attempt, setAttempt] = useState(0);
  const [view, setView] = useState<{ owner: string; path: string | null; status?: GitStatus; repos?: readonly BotGitRepository[]; loading: boolean; error?: boolean }>();
  useEffect(() => {
    if (!open || !workspaceId) { setView(undefined); return; }
    let disposed = false;
    const sameOwner = (previous: typeof view) => previous?.owner === workspaceId && previous.path === workspacePath;
    const update = (next: { status?: GitStatus; repos?: readonly BotGitRepository[]; loading: boolean; error?: boolean }, retain = false) => {
      if (!disposed) setView(previous => ({ owner: workspaceId, path: workspacePath,
        status: retain && sameOwner(previous) ? previous?.status : undefined,
        repos: retain && sameOwner(previous) ? previous?.repos : undefined, ...next }));
    };
    update({ loading: true }, true);
    // Coalesce short bursts of session transitions; no polling while idle or closed.
    const timer = setTimeout(async () => {
      try {
        const result = await clientApi.projectAgentReadGitStatus({ workspaceId });
        if (result.kind === 'unavailable') update({ loading: false, error: true }, true);
        else if (result.kind === 'status') update({ loading: false, status: result });
        else if (!disposed && result.kind === 'not-git') {
          const overview = await clientApi.projectAgentGitOverview({ workspaceId });
          if (overview.ok) update({ loading: false, repos: overview.mode === 'multi' ? overview.repos : undefined });
          else update({ loading: false, error: true }, true);
        } else update({ loading: false });
      } catch { update({ loading: false, error: true }, true); }
    }, 120);
    return () => { disposed = true; clearTimeout(timer); };
  }, [workspaceId, workspacePath, open, workRevision, attempt]);
  useEffect(() => {
    if (!open) return;
    const refresh = (event: Event) => {
      if ((event as CustomEvent<string>).detail === workspaceId) setAttempt(value => value + 1);
    };
    window.addEventListener(BOT_GIT_REFRESH, refresh);
    return () => window.removeEventListener(BOT_GIT_REFRESH, refresh);
  }, [workspaceId, open]);
  const current = open && view?.owner === workspaceId && view.path === workspacePath ? view : undefined;
  return { status: current?.status, repos: current?.repos, loading: current?.loading ?? false, error: current?.error ?? false,
    reload: () => setAttempt(value => value + 1) };
}
