import type { I18nRuntime } from '@peer-agent/i18n';
import { memo, useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import type { BotGitBaselineCandidate, BotGitBranches, BotGitErrorCode, BotGitOverview } from '@peer-agent/protocol';
import { useInteractionLayer } from '../../app/hooks/useInteractionLayer';
import { clientApi } from '../../clientApi';
import { PeerIcon } from '../../ui/icons';
import { BOT_GIT_REFRESH, refreshBotGit } from '../state/botGitRefresh';
import { useBotSwitchSlot } from '../state/useBotSwitchView';
import { chipMessage, effectiveBase, projectManagedWorktrees, shortBaseName, visibleBaselines } from './worktreeBaseline';
import '../styles/bot-branch-pill.css';

type Overview = Extract<BotGitOverview, { ok: true }>;
type Branches = Extract<BotGitBranches, { ok: true }>;
const unavailable = { ok: false as const, code: 'git_unavailable' as const };
const BACKGROUND_REFRESH_MS = 1_500;

export const BotBranchPill = memo(function BotBranchPill({ workspaceId, i18n, onOpenTask }: {
  readonly workspaceId: string;
  readonly i18n: I18nRuntime;
  readonly onOpenTask?: (sessionId: string) => void;
}) {
  const slot = useBotSwitchSlot(workspaceId);
  const [overview, setOverview] = useState<Overview | undefined>(() => slot?.read('git')?.value);
  const [refresh, setRefresh] = useState(0);
  const [open, setOpen] = useState(false);
  const [editingKey, setEditingKey] = useState<string | null>(null);
  const [query, setQuery] = useState('');
  const [branches, setBranches] = useState<Branches>();
  const [sessions, setSessions] = useState<readonly unknown[]>([]);
  const [readFailed, setReadFailed] = useState(false);
  const [saveError, setSaveError] = useState<BotGitErrorCode>();
  const trigger = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const lastReadAt = useRef(-Infinity);
  const forceRefresh = useRef(false);
  const id = useId();
  const [position, setPosition] = useState({ left: 12, bottom: 0, maxHeight: 0 });

  useEffect(() => {
    let disposed = false;
    const ticket = slot?.begin('git');
    const timer = setTimeout(() => {
      lastReadAt.current = performance.now();
      const force = forceRefresh.current;
      forceRefresh.current = false;
      const failed = (code?: BotGitErrorCode) => {
        ticket?.fail(code);
        if (!disposed) setReadFailed(true);
      };
      void clientApi.projectAgentGitOverview({ workspaceId, ...(force ? { refresh: true } : {}) }).then(result => {
        if (result.ok) {
          ticket?.commit(result);
          if (!disposed) { setOverview(result); setReadFailed(false); }
        } else failed(result.code);
      }).catch(() => failed());
      void clientApi.projectAgentListSessions({ workspaceId, includeMatterOwners: true }).then(result => {
        if (!disposed && result?.ok) setSessions(result.sessions ?? []);
      }).catch(() => { if (!disposed) setSessions([]); });
    }, refresh ? 0 : 48);
    return () => { disposed = true; clearTimeout(timer); };
  }, [workspaceId, refresh, slot]);

  useEffect(() => {
    if (!open || !editingKey) return;
    let disposed = false;
    setBranches(undefined);
    void clientApi.projectAgentGitBranches({ workspaceId, repoKey: editingKey }).catch(() => unavailable).then(result => {
      if (!disposed && result.ok) setBranches(result);
    });
    return () => { disposed = true; };
  }, [open, editingKey, workspaceId, refresh]);

  useEffect(() => {
    let timer: ReturnType<typeof setTimeout> | undefined;
    const reload = () => {
      clearTimeout(timer);
      timer = undefined;
      setRefresh(value => value + 1);
    };
    const gitChanged = (event: Event) => {
      if ((event as CustomEvent<string>).detail === workspaceId) reload();
    };
    const reloadWhenStale = () => {
      const remaining = lastReadAt.current + BACKGROUND_REFRESH_MS - performance.now();
      if (remaining > 0) timer = setTimeout(reloadWhenStale, remaining);
      else reload();
    };
    const unsubscribe = clientApi.onProjectAgentChanged(event => {
      if (event?.workspaceIds?.length && !event.workspaceIds.includes(workspaceId)) return;
      if (timer !== undefined) return;
      timer = setTimeout(reloadWhenStale, 120);
    });
    window.addEventListener('focus', reloadWhenStale);
    window.addEventListener(BOT_GIT_REFRESH, gitChanged);
    return () => {
      clearTimeout(timer);
      unsubscribe();
      window.removeEventListener('focus', reloadWhenStale);
      window.removeEventListener(BOT_GIT_REFRESH, gitChanged);
    };
  }, [workspaceId]);

  useLayoutEffect(() => {
    if (!open) return;
    const place = () => {
      if (!trigger.current) return;
      const { left, top } = trigger.current.getBoundingClientRect();
      const width = Math.min(420, window.innerWidth - 24);
      setPosition({
        left: Math.max(12, Math.min(left, window.innerWidth - width - 12)),
        bottom: window.innerHeight - top + 8,
        maxHeight: Math.max(0, top - 20),
      });
    };
    place();
    const observer = new ResizeObserver(place);
    if (trigger.current?.parentElement) observer.observe(trigger.current.parentElement);
    window.addEventListener('resize', place);
    return () => {
      observer.disconnect();
      window.removeEventListener('resize', place);
    };
  }, [open]);

  const repoNames = Object.fromEntries((overview?.repos ?? []).map(repo => [repo.repoKey, repo.name]));
  const worktrees = projectManagedWorktrees(sessions, repoNames);
  const expanded = open && Boolean(overview && overview.mode !== 'none');
  useInteractionLayer(expanded, {
    roots: [panel], trigger, outside: true, dismissOnTab: true,
    onClose: () => setOpen(false),
    onEnter: () => panel.current?.querySelector('input')?.focus({ preventScroll: true }),
  });

  if (overview?.mode === 'none') return null;
  if (!overview || !overview.repos.length) return <span className="bot-branch-trigger" role="status" aria-busy={!readFailed}>
    <PeerIcon name="gitBranch" size={14} />
    <bdi className="bot-branch-ref">{i18n.t(readFailed ? 'projectAgent.workPanel.gitUnknown' : 'projectAgent.git.loading')}</bdi>
  </span>;

  const primary = overview.repos[0]!;
  const baseName = shortBaseName(effectiveBase(primary, overview.defaultBases));
  const chip = chipMessage(worktrees.length, overview.repos.length, baseName);
  const caption = chip.key ? i18n.t(chip.key, { count: chip.count }) : chip.plain;
  const title = i18n.t('projectAgent.git.title');

  async function chooseBase(repoKey: string, baseRef: string) {
    setSaveError(undefined);
    const result = await clientApi.projectAgentGitSetDefaultBase({ workspaceId, repoKey, baseRef }).catch(() => unavailable);
    if (!result.ok) { setSaveError(result.code); return; }
    setOverview(current => current ? { ...current, defaultBases: { ...current.defaultBases, [repoKey]: result.baseRef } } : current);
    setEditingKey(null);
    setQuery('');
    refreshBotGit(workspaceId);
  }

  return <>
    <button ref={trigger} type="button" className="bot-branch-trigger" title={caption}
      aria-label={`${title}: ${caption}`} aria-expanded={expanded} aria-haspopup="dialog"
      aria-controls={expanded ? id : undefined} onClick={() => {
        if (!open) setRefresh(value => value + 1);
        setOpen(value => !value);
      }}>
      <PeerIcon name="gitBranch" size={14} />
      <bdi className="bot-branch-ref">{caption}</bdi>
      {chip.count > 0 ? <span className="bot-branch-count">{chip.count}</span> : null}
      {chip.live ? <span className="bot-branch-dot is-live" aria-hidden="true" /> : null}
    </button>
    {expanded ? createPortal(<div ref={panel} id={id} role="dialog" aria-label={title}
      className="bot-branch-popover" style={position}>
      <header>
        <span><PeerIcon name="gitBranch" size={14} />{title}</span>
        <button type="button" className="bot-branch-refresh" title={i18n.t('projectAgent.git.refresh')}
          aria-label={i18n.t('projectAgent.git.refresh')} onClick={() => {
            forceRefresh.current = true;
            setRefresh(value => value + 1);
          }}>
          <PeerIcon name="repeat" size={13} />
        </button>
      </header>
      <section className="bot-branch-section">
        <div className="bot-branch-section-head">
          <span>{i18n.t('projectAgent.git.active')}</span>
          <span>{worktrees.length
            ? i18n.t('projectAgent.git.activeCount', { count: worktrees.length })
            : i18n.t('projectAgent.git.idle')}</span>
        </div>
        {worktrees.length ? worktrees.map(row => <button type="button" key={row.sessionId} className="bot-worktree-row"
          onClick={() => { setOpen(false); onOpenTask?.(row.sessionId); }}>
          <span className={row.live ? 'bot-branch-dot is-live' : 'bot-branch-dot is-wait'} aria-hidden="true" />
          <span className="bot-worktree-copy">
            <span className="bot-worktree-title"><bdi className="bot-worktree-repo">{row.repoName}</bdi><bdi className="bot-worktree-branch">{row.branch}</bdi></span>
            <span className="bot-worktree-meta">{i18n.t(row.live ? 'projectAgent.git.baseMeta' : 'projectAgent.git.waitMeta', { ref: row.baseRef || '—' })}</span>
          </span>
          <span className="bot-worktree-side">
            <span>{row.changedCount
              ? i18n.t('projectAgent.git.changes', { count: row.changedCount })
              : i18n.t('projectAgent.git.view')}</span>
            <PeerIcon name="chevronRight" size={12} />
          </span>
        </button>) : <p className="bot-worktree-empty">{i18n.t('projectAgent.git.idleNote')}</p>}
      </section>
      <section className="bot-branch-section">
        <div className="bot-branch-section-head">
          <span>{i18n.t('projectAgent.git.bases')}</span>
          <span>{i18n.t('projectAgent.git.changeHint')}</span>
        </div>
        {overview.repos.map(repo => {
          const selected = effectiveBase(repo, overview.defaultBases);
          const editing = editingKey === repo.repoKey;
          const options = editing ? visibleBaselines(branches?.candidates ?? [], query, branches?.defaultRef ?? repo.defaultRef, selected) : [];
          return <div key={repo.repoKey}>
            <button type="button" className={editing ? 'bot-baseline-row is-editing' : 'bot-baseline-row'}
              aria-expanded={editing} onClick={() => {
                setSaveError(undefined);
                setQuery('');
                setEditingKey(current => current === repo.repoKey ? null : repo.repoKey);
              }}>
              <bdi className="bot-baseline-name">{repo.name}</bdi>
              <span className="bot-baseline-value"><bdi>{selected || '—'}</bdi><PeerIcon name="chevronDown" size={11} /></span>
            </button>
            {editing ? <div className="bot-baseline-drawer">
              <input className="bot-baseline-search" value={query} placeholder={i18n.t('projectAgent.git.filterBases')}
                aria-label={i18n.t('projectAgent.git.filterBases')} onChange={event => setQuery(event.target.value)} />
              {options.length ? options.map(option => <BaselineOption key={`${option.kind}:${option.name}`} option={option}
                selected={option.name === selected} onChoose={() => void chooseBase(repo.repoKey, option.name)} />)
                : <p>{branches ? i18n.t('projectAgent.git.noBases') : i18n.t('projectAgent.git.loading')}</p>}
              {saveError ? <p role="alert">{i18n.t(`projectAgent.git.error.${saveError}`)}</p> : null}
            </div> : null}
          </div>;
        })}
      </section>
      <footer className="bot-branch-foot">
        <span>{i18n.t('projectAgent.git.footKeep')}</span>
        <span>{i18n.t('projectAgent.git.footAdr')}</span>
      </footer>
    </div>, document.body) : null}
  </>;
});

function BaselineOption({ option, selected, onChoose }: {
  option: BotGitBaselineCandidate;
  selected: boolean;
  onChoose: () => void;
}) {
  return <button type="button" className={selected ? 'bot-baseline-option is-selected' : 'bot-baseline-option'}
    aria-current={selected ? 'true' : undefined} title={option.name} onClick={onChoose}>
    <bdi>{option.name}</bdi>
    {selected ? <PeerIcon name="check" size={13} /> : null}
  </button>;
}
