import type { I18nRuntime } from '@peer-agent/i18n';
import { memo, useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { useInteractionLayer } from '../../app/hooks/useInteractionLayer';
import { clientApi } from '../../clientApi';
import { PeerIcon } from '../../ui/icons';
import type { BotGitBranches, BotGitErrorCode, BotGitMutation, BotGitOverview, BotGitRepository } from '@peer-agent/protocol';
import { BOT_GIT_REFRESH, refreshBotGit } from '../state/botGitRefresh';
import { useBotSwitchSlot } from '../state/useBotSwitchView';
import { gitBranchLabel, gitChangeLabel } from './BotWorkGitSection';
import '../styles/bot-branch-pill.css';

type Overview = Extract<BotGitOverview, { ok: true }>;
type Branches = Extract<BotGitBranches, { ok: true }>;
type BranchOption = { ref: string; name: string };
const unavailable = { ok: false, code: 'git_unavailable' } as const;
// Broad Bot events carry no Git revision. Sample them no more often than the host observation TTL.
const BACKGROUND_REFRESH_MS = 1_500;

function CommitCounts({ repo, i18n }: { repo: BotGitRepository; i18n: I18nRuntime }) {
  return <span className="bot-branch-counts">
    {repo.ahead ? <span title={i18n.t('projectAgent.git.ahead', { count: repo.ahead })}><PeerIcon name="arrowUp" size={12} />{repo.ahead}</span> : null}
    {repo.behind ? <span title={i18n.t('projectAgent.git.behind', { count: repo.behind })}><PeerIcon name="arrowDown" size={12} />{repo.behind}</span> : null}
  </span>;
}

export const BotBranchPill = memo(function BotBranchPill({ workspaceId, i18n }: {
  readonly workspaceId: string;
  readonly i18n: I18nRuntime;
}) {
  const slot = useBotSwitchSlot(workspaceId);
  const [overview, setOverview] = useState<Overview | undefined>(() => slot?.read('git')?.value);
  const [verified, setVerified] = useState(false);
  const [refresh, setRefresh] = useState(0);
  const [open, setOpen] = useState(false);
  const [repoKey, setRepoKey] = useState<string>();
  const [busy, setBusy] = useState(false);
  const running = useRef(false);
  const lastReadAt = useRef(-Infinity);
  const forceRefresh = useRef(false);
  const [readFailed, setReadFailed] = useState(false);
  const trigger = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const id = useId();
  const [position, setPosition] = useState({ left: 12, bottom: 0, maxHeight: 0 });

  useEffect(() => {
    let disposed = false;
    const ticket = slot?.begin('git');
    setVerified(false);
    // Let the selected Bot commit its conversation before starting Git discovery.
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
          if (!disposed) { setOverview(result); setVerified(true); setReadFailed(false); }
        } else failed(result.code);
      }).catch(() => failed());
    }, refresh ? 0 : 48);
    return () => { disposed = true; clearTimeout(timer); };
  }, [workspaceId, refresh, slot]);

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
    window.addEventListener('focus', reload);
    window.addEventListener(BOT_GIT_REFRESH, gitChanged);
    return () => {
      clearTimeout(timer);
      unsubscribe();
      window.removeEventListener('focus', reload);
      window.removeEventListener(BOT_GIT_REFRESH, gitChanged);
    };
  }, [workspaceId]);

  useLayoutEffect(() => {
    if (!open) return;
    const place = () => {
      if (!trigger.current) return;
      const { left, top } = trigger.current.getBoundingClientRect();
      const width = Math.min(400, window.innerWidth - 24);
      setPosition({ left: Math.max(12, Math.min(left, window.innerWidth - width - 12)),
        bottom: window.innerHeight - top + 8, maxHeight: Math.max(0, top - 20) });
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

  const activeRepo = overview?.repos.find(repo => repo.repoKey === repoKey) ?? overview?.repos[0];
  const expanded = open && Boolean(activeRepo);
  useInteractionLayer(expanded, { roots: [panel], trigger, outside: true, dismissOnTab: true,
    onClose: () => setOpen(false), onEnter: () => panel.current?.querySelector('input')?.focus({ preventScroll: true }) });

  async function mutate(action: () => Promise<BotGitMutation>) {
    if (!verified) return unavailable;
    if (running.current) return { ok: false, code: 'repository_busy' } as const;
    running.current = true;
    setBusy(true);
    try {
      const result = await action().catch(() => unavailable);
      if (!result.ok && result.code !== 'outcome_unknown') return result;
      refreshBotGit(workspaceId);
      return result;
    } finally {
      running.current = false;
      setBusy(false);
    }
  }

  if (overview?.mode === 'none') return null;
  if (!overview || !activeRepo) return <span className="bot-branch-trigger" role="status" aria-busy={!readFailed}>
    <PeerIcon name="gitBranch" size={15} />
    <bdi className="bot-branch-ref">{i18n.t(readFailed ? 'projectAgent.workPanel.gitUnknown' : 'projectAgent.git.loading')}</bdi>
  </span>;
  const multi = overview.mode === 'multi';
  const caption = multi ? i18n.t('projectAgent.git.repos', { count: overview.repos.length }) : gitBranchLabel(activeRepo, i18n);
  const fullCaption = multi ? overview.repos.map(repo => `${repo.name}: ${gitBranchLabel(repo, i18n)}`).join(' · ') : caption;
  const attention = overview.repos.some(repo => repo.changedCount > 0 || (multi && (repo.behind ?? 0) > 0));
  return <>
    <button ref={trigger} type="button" className="bot-branch-trigger" title={fullCaption}
      aria-label={`${i18n.t('projectAgent.git.title')}: ${caption}`} aria-expanded={expanded} aria-haspopup="dialog"
      aria-controls={expanded ? id : undefined} onClick={() => {
        if (!open) setRefresh(value => value + 1);
        setOpen(!open);
      }}>
      <PeerIcon name="gitBranch" size={15} />
      <bdi className="bot-branch-ref">{caption}</bdi>
      {!multi && (activeRepo.behind ?? 0) > 0 ? <span className="bot-branch-counts"><PeerIcon name="arrowDown" size={12} />{activeRepo.behind}</span> : null}
      {attention ? <span className="bot-branch-dot" aria-hidden="true" /> : null}
    </button>
    {expanded ? createPortal(<div ref={panel} id={id} role="dialog" aria-label={i18n.t('projectAgent.git.title')}
      className="bot-branch-popover" style={position}>
      <header>
        <span><PeerIcon name="gitBranch" size={15} />{i18n.t('projectAgent.git.title')}</span>
        <button type="button" className="ui-button is-icon is-compact" title={i18n.t('projectAgent.workPanel.gitRefresh')}
          aria-label={i18n.t('projectAgent.workPanel.gitRefresh')} onClick={() => {
            forceRefresh.current = true;
            setRefresh(value => value + 1);
          }}>
          <PeerIcon name="repeat" size={14} />
        </button>
      </header>
      {multi ? <div className="bot-branch-repos">{overview.repos.map(repo =>
        <button type="button" key={repo.repoKey} aria-pressed={activeRepo.repoKey === repo.repoKey}
          disabled={busy} onClick={() => setRepoKey(repo.repoKey)}>
          <strong title={repo.name}>{repo.name}</strong>
          <bdi title={gitBranchLabel(repo, i18n)}>{gitBranchLabel(repo, i18n)}</bdi>
          <span><CommitCounts repo={repo} i18n={i18n} />{gitChangeLabel(repo, i18n)}</span>
        </button>
      )}</div> : null}
      <BranchActions key={activeRepo.repoKey} repo={activeRepo} workspaceId={workspaceId} i18n={i18n}
        busy={busy || !verified} refresh={refresh} mutate={mutate} />
    </div>, document.body) : null}
  </>;
});

function BranchActions({ repo, workspaceId, i18n, busy, refresh, mutate }: {
  repo: BotGitRepository; workspaceId: string; i18n: I18nRuntime; busy: boolean; refresh: number;
  mutate: (action: () => Promise<BotGitMutation>) => Promise<BotGitMutation>;
}) {
  const [branches, setBranches] = useState<Branches>();
  const [readError, setReadError] = useState<BotGitErrorCode>();
  const [outcome, setOutcome] = useState<BotGitMutation>();
  const [query, setQuery] = useState('');
  const [from, setFrom] = useState('');
  const [name, setName] = useState('');
  const { repoKey, compareRef, ahead, behind, headShort } = repo;

  useEffect(() => {
    let disposed = false;
    void clientApi.projectAgentGitBranches({ workspaceId, repoKey }).catch(() => unavailable).then(result => {
      if (disposed) return;
      if (result.ok) {
        setBranches(result);
        setReadError(undefined);
      } else {
        setBranches(undefined);
        setReadError(result.code);
      }
    });
    return () => { disposed = true; };
  }, [workspaceId, repoKey, refresh]);

  const local = (branches?.localBranches ?? []).map(name => ({ name, ref: `refs/heads/${name}` }));
  const remote = (branches?.remoteBranches ?? []).map(name => ({ name, ref: `refs/remotes/${name}` }));
  const hasBase = Boolean(from && (from === 'HEAD' || [...local, ...remote].some(row => row.ref === from)));
  const search = query.trim().toLowerCase();
  const filter = (rows: readonly BranchOption[]) => rows.filter(row => row.name.toLowerCase().includes(search));
  const localMatches = filter(local);
  const remoteMatches = filter(remote);
  const comparison = [
    ahead ? i18n.t('projectAgent.git.ahead', { count: ahead }) : null,
    behind ? i18n.t('projectAgent.git.behind', { count: behind }) : null,
  ].filter(Boolean).join(' · ');
  const error = outcome?.ok === false ? outcome.code : readError;
  const compareLabel = compareRef ? i18n.t('projectAgent.git.compare', { ref: compareRef })
    : i18n.t('projectAgent.git.compareMissing');

  async function switchTo(branch: string) {
    setOutcome(await mutate(() => clientApi.projectAgentGitSwitchBranch({ workspaceId, repoKey, branch })));
  }

  async function create() {
    if (!hasBase || !name.trim() || busy) return;
    const result = await mutate(() => clientApi.projectAgentGitCreateBranch({ workspaceId, repoKey, name: name.trim(), startPoint: from }));
    setOutcome(result);
    if (result.ok) { setName(''); setFrom(''); setQuery(''); }
  }

  function branchRows(rows: readonly BranchOption[], remote = false) {
    return rows.length ? <div className="bot-branch-list-group">
      <small>{i18n.t(remote ? 'projectAgent.git.remote' : 'projectAgent.git.local')}</small>
      {rows.map(row => {
        const current = !remote && row.name === (branches?.current ?? repo.branch);
        return <button type="button" key={row.ref} className="bot-branch-choice" aria-current={current ? 'true' : undefined}
          disabled={busy || current} title={row.name} onClick={() => void switchTo(row.ref)}>
          <bdi>{row.name}</bdi>{current ? <PeerIcon name="check" size={15} /> : null}
        </button>;
      })}
    </div> : null;
  }

  return <>
    <div className="bot-branch-summary">
      <strong title={gitBranchLabel(repo, i18n)}><bdi>{gitBranchLabel(repo, i18n)}</bdi></strong>
      {headShort ? <code>{headShort}</code> : null}
      <span>{gitChangeLabel(repo, i18n)}</span>
      <p title={compareRef ?? undefined}>{compareLabel}{compareRef ? ` · ${comparison || i18n.t('projectAgent.git.upToDate')}` : ''}</p>
    </div>
    <label className="bot-branch-search">
      <PeerIcon name="search" size={15} />
      <input type="text" value={query} placeholder={i18n.t('projectAgent.git.search')}
        aria-label={i18n.t('projectAgent.git.search')} onChange={event => setQuery(event.target.value)} />
    </label>
    <div className="bot-branch-list" aria-busy={busy || (!branches && !readError)}>
      {branches ? <>
        {branchRows(localMatches)}
        {branchRows(remoteMatches, true)}
        {!localMatches.length && !remoteMatches.length ? <p>{i18n.t('projectAgent.git.noMatches')}</p> : null}
      </> : !readError ? <p role="status">{i18n.t('projectAgent.git.loading')}</p> : null}
    </div>
    <div className="bot-branch-create">
      <label>{i18n.t('projectAgent.git.base')}
        <select value={hasBase ? from : ''} disabled={busy || !branches} onChange={event => setFrom(event.target.value)}>
          <option value="" disabled>{i18n.t('projectAgent.git.chooseBase')}</option>
          {repo.detached && headShort ? <option value="HEAD">{gitBranchLabel(repo, i18n)}</option> : null}
          <optgroup label={i18n.t('projectAgent.git.remote')}>
            {remote.map(row => <option key={row.ref} value={row.ref}>{row.name === branches?.defaultRef
              ? i18n.t('projectAgent.git.defaultRemote', { ref: row.name }) : row.name}</option>)}
          </optgroup>
          <optgroup label={i18n.t('projectAgent.git.local')}>
            {local.map(row => <option key={row.ref} value={row.ref}>{row.name}</option>)}
          </optgroup>
        </select>
      </label>
      <div>
        <input type="text" value={name} disabled={busy} maxLength={255} placeholder={i18n.t('projectAgent.git.newBranch')}
          aria-label={i18n.t('projectAgent.git.newBranch')} onChange={event => setName(event.target.value)}
          onKeyDown={event => { if (event.key === 'Enter' && !event.nativeEvent.isComposing) { event.preventDefault(); void create(); } }} />
        <button type="button" className="ui-button is-compact" onClick={() => void create()} disabled={!hasBase || !name.trim() || busy}>
          <PeerIcon name="plus" size={14} />{i18n.t('projectAgent.git.create')}
        </button>
      </div>
      {error ? <p role="alert">{i18n.t(`projectAgent.git.error.${error}`)}</p> : outcome?.ok
        ? <p role="status">{i18n.t('projectAgent.git.switched', { branch: outcome.branch })}</p> : null}
    </div>
  </>;
}
