import { CopyButton } from '../ui/CopyButton';
import { workPanelRelativeTime } from '../project-agent/state/botWorkPanelState';
import './automations.css';
import { MotionDetails } from '../app/components/MotionDetails';
import type {
  AutomationDefinition,
  AutomationRun,
  AutomationSchedule,
  AutomationScheduleKind,
  AutomationSummary,
} from '@peer-agent/protocol';
import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import { createI18n } from '@peer-agent/i18n';
import { ResourceFeedback } from '../ui/resources/ResourceFeedback';
import { EvidencePreview } from '../project-agent/drawer/EvidencePreview';
import { useAutomationResources } from './useAutomationResources';
import { automationEditorDrafts, blankDraft, draftFromDefinition, inputFromDraft, type Draft } from './automationEditorState';
import { Overlay } from '../app/components/Overlay';
import { clientApi } from '../clientApi';
import { Switch } from '../ui/boolean-controls';
import { PeerIcon } from '../ui/icons';
import { getAutomationCopy, type AutomationCopy, type AutomationLocale } from './automationI18n';
import {
  automationCounts, definitionSubtitle, formatDateTime, nextThreePreview,
  runNeedsAttention, runStatusLabel, scheduleLabel, terminalRun,
} from './automationPresentation';
import {
  buildAutomationDetectionPrompt,
  canInferAutomationDraft,
  detectionToDraftPatch,
  inferAutomationDraftFromPrompt,
  parseLlmAutomationDetectionText,
} from './automationDraftInference';
import {
  hasBoundAutomationWorkspace,
} from './automationWorkspaceBinding';

type CenterView = 'list' | 'editor' | 'detail' | 'run';
type DetailTab = 'overview' | 'runs';

function Icon({ name }: { name: 'plus' | 'pause' | 'play' | 'back' | 'run' | 'chevronDown' | 'chevronRight' }) {
  const paths = {
    plus: <><path d="M12 5v14M5 12h14" /></>,
    pause: <><path d="M9 6v12M15 6v12" /></>,
    play: <path d="m9 6 9 6-9 6Z" />,
    back: <path d="m15 18-6-6 6-6" />,
    run: <><path d="m8 5 11 7-11 7Z" /></>,
    chevronDown: <path d="m6 9 6 6 6-6" />,
    chevronRight: <path d="m9 6 6 6-6 6" />,
  };
  return <svg viewBox="0 0 24 24" aria-hidden="true">{paths[name]}</svg>;
}


export function AutomationCenter({ isZh, defaultWorkspace, initialAutomationId, initialRunTarget, onOpenConversation, onCreateNew }: {
  readonly isZh: boolean;
  readonly defaultWorkspace: string;
  readonly initialAutomationId?: string;
  readonly initialRunTarget?: { automationId: string; runId: string } | null;
  readonly onOpenConversation?: (conversationId: number) => void;
  readonly onCreateNew?: () => void;
}) {
  const copy = getAutomationCopy(isZh);
  const locale = isZh ? 'zh' : 'en';
  const [view, setView] = useState<CenterView>(initialAutomationId ? 'detail' : 'list');
  const [selectedId, setSelectedId] = useState<string | null>(initialAutomationId ?? null);
  const [selectedRun, setSelectedRun] = useState<AutomationRun | null>(null);
  const [tab, setTab] = useState<DetailTab>('overview');
  const [draft, setDraftState] = useState(() => blankDraft(defaultWorkspace));
  const [editing, setEditing] = useState<AutomationDefinition | null>(null);
  const [createOptions, setCreateOptions] = useState(false);
  const [query, setQuery] = useState('');
  const i18n = useMemo(() => createI18n(locale), [locale]);
  const resources = useAutomationResources(selectedId, selectedRun?.runId ?? initialRunTarget?.runId ?? null);
  const { bootstrap, runs: runList, run: runRead, actions } = resources;
  const items = bootstrap.value?.automations ?? [];
  const globallyPaused = bootstrap.value?.runtime.globallyPaused ?? false;
  const loading = bootstrap.loading;
  const action = actions.get('command');
  const editorKey = JSON.stringify([editing?.workspacePath ?? draft.workspacePath, editing?.automationId ?? 'new']);
  const retainedEditor = useSyncExternalStore(automationEditorDrafts.subscribe, () => automationEditorDrafts.get(editorKey));
  const busy = action.pending || retainedEditor?.state === 'pending';
  const [error, setError] = useState<string | null>(null);
  const [definitionReceipt, setDefinitionReceipt] = useState<AutomationDefinition | null>(null);
  const setDraft = (value: Draft) => {
    automationEditorDrafts.retain(editorKey, value, editing); setDraftState(value);
  };
  const refresh = bootstrap.reload;
  const [reviewedAfterError, setReviewedAfterError] = useState(false);
  const reread = async () => {
    const read = await Promise.all([refresh(), selectedId ? runList.reload() : Promise.resolve(true),
      selectedRun?.runId || initialRunTarget?.runId ? runRead.reload() : Promise.resolve(true)]);
    if (read.every(Boolean)) { setReviewedAfterError(true); automationEditorDrafts.reviewed(editorKey); }
  };
  const feedback = <>
    <ResourceFeedback i18n={i18n} loading={bootstrap.loading && !bootstrap.loaded} error={bootstrap.error} onReload={reread} />
    <ResourceFeedback i18n={i18n} action={retainedEditor?.state === 'pending' ? { pending: true, confirmed: false, error: false }
      : retainedEditor?.state === 'unconfirmed' ? { pending: false, confirmed: false, error: true }
        : retainedEditor?.state === 'confirmed' ? { pending: false, confirmed: true, error: false } : action} onReload={reread} />
    {error ? <p className="automation-alert" role="alert">{error}</p> : null}
  </>;
  useEffect(() => {
    if (!initialRunTarget?.runId) return;
    setSelectedId(initialRunTarget.automationId); setSelectedRun(null); setView('run');
  }, [initialRunTarget?.automationId, initialRunTarget?.runId]);
  const stored = items.find((item) => item.definition.automationId === selectedId) ?? null;
  const receipt = definitionReceipt?.automationId === selectedId ? definitionReceipt : null;
  const selected: AutomationSummary | null = receipt && (!stored || receipt.version > stored.definition.version)
    ? { ...stored, definition: receipt, needsAttention: stored?.needsAttention ?? false } : stored;
  const runs = runList.value ?? [];
  const currentRun = runRead.value ?? selectedRun;
  const currentDefinition = editing ? items.find(item => item.definition.automationId === editing.automationId)?.definition : null;
  const staleEditor = Boolean(editing && currentDefinition && editing.version !== currentDefinition.version);
  const missingEditor = Boolean(editing && bootstrap.loaded && !bootstrap.error && !currentDefinition);
  const counts = useMemo(() => automationCounts(items), [items]);
  const visible = useMemo(() => {
    const needle = query.trim().toLowerCase();
    return needle ? items.filter(({ definition }) => `${definition.name} ${definition.workspacePath} ${definition.prompt}`.toLowerCase().includes(needle)) : items;
  }, [items, query]);

  const openDefinition = useCallback(async (automationId: string, nextTab: DetailTab = 'overview') => {
    setSelectedId(automationId); setTab(nextTab); setView('detail'); setSelectedRun(null);
  }, []);

  const runAction = async (write: () => Promise<unknown>) => {
    setError(null); setReviewedAfterError(false);
    const confirmed = await actions.run('command', write);
    if (confirmed) { void refresh(); if (selectedId) void runList.reload(); }
    return confirmed;
  };

  const openEditor = (definition?: AutomationDefinition) => {
    if (!definition && !hasBoundAutomationWorkspace(defaultWorkspace)) {
      setError(copy.workspaceRequired);
      return;
    }
    setError(null);
    const key = JSON.stringify([definition?.workspacePath ?? defaultWorkspace, definition?.automationId ?? 'new']);
    let retained = automationEditorDrafts.get(key);
    if (retained?.state === 'confirmed') { automationEditorDrafts.discard(key); retained = undefined; }
    setEditing(retained?.definition ?? definition ?? null);
    setDraftState(retained?.draft ?? (definition ? draftFromDefinition(definition) : blankDraft(defaultWorkspace, copy.promptTemplate)));
    setView('editor');
  };

  const save = async (draftOverride?: Draft) => {
    const nextDraft = draftOverride ?? draft;
    if (!hasBoundAutomationWorkspace(nextDraft.workspacePath)) {
      setError(copy.workspaceRequired);
      return;
    }
    await runAction(async () => {
      const ticket = automationEditorDrafts.begin(editorKey, nextDraft, editing);
      try {
        const input = inputFromDraft(nextDraft);
        const definition = editing
          ? await clientApi.automationsUpdate({ automationId: editing.automationId, expectedVersion: editing.version, patch: input })
          : await clientApi.automationsCreate(input);
        automationEditorDrafts.finish(editorKey, ticket, true, definition);
        setDefinitionReceipt(definition); setSelectedId(definition.automationId); setView('detail'); setTab('overview');
      } catch (cause) { automationEditorDrafts.finish(editorKey, ticket, false); throw cause; }
    });
  };

  const openRun = (run: AutomationRun) => { setSelectedRun(run); setView('run'); };

  if (view === 'editor' && retainedEditor?.state === 'confirmed' && retainedEditor.definition) return <>{feedback}
    <section className="automation-center"><p>{retainedEditor.definition.name}</p>
      <button type="button" className="ui-button" onClick={() => {
        setDefinitionReceipt(retainedEditor.definition); void openDefinition(retainedEditor.definition!.automationId);
      }}>{copy.details}</button>
      <button type="button" className="ui-button" onClick={() => openEditor()}>{copy.newAutomation}</button>
      <button type="button" className="ui-button" onClick={() => setView('list')}>{copy.back}</button>
    </section></>;

  if (view === 'editor') return <>{feedback}
    {staleEditor && currentDefinition ? <div className="automation-alert" role="status"><p>{i18n.t('resources.staleDraft')}</p>
      <MotionDetails className="ui-saved-value"><summary><PeerIcon name="chevronRight" size={14} />{i18n.t('forms.savedValue')}</summary><Review label={copy.name} value={currentDefinition.name}/><Review label={copy.instructions} value={currentDefinition.prompt}/>
        <Review label={copy.workspace} value={currentDefinition.workspacePath}/><Review label={copy.schedule} value={scheduleLabel(currentDefinition.schedule, locale)}/>
        <Review label={copy.timezone} value={currentDefinition.schedule.timezone}/>
        <Review label={copy.access} value={currentDefinition.grant.preset === 'observe' ? copy.observe : copy.workInWorkspace}/>
        <Review label={copy.notifySuccess} value={currentDefinition.notifications.succeeded ? copy.enabled : copy.disabled}/>
        <Review label={copy.notifySuccessOnlyOnChange} value={currentDefinition.notifications.succeededOnlyOnChange ? copy.enabled : copy.disabled}/></MotionDetails>
      <button type="button" className="ui-button" disabled={busy || bootstrap.loading || bootstrap.error} onClick={() => {
        setEditing(currentDefinition); automationEditorDrafts.retain(editorKey, draft, currentDefinition);
      }}>{i18n.t('resources.reviewedVersion')}</button></div> : null}
    {missingEditor ? <p role="alert">{i18n.t('resources.objectUnavailable')}</p> : null}
    <Editor key={editorKey} copy={copy} locale={locale} draft={draft} setDraft={setDraft} editing={editing}
    busy={busy} saveBlocked={retainedEditor?.state === 'unconfirmed' || (action.error && !reviewedAfterError) || staleEditor || missingEditor || bootstrap.error || bootstrap.loading} onDiscard={() => { automationEditorDrafts.discard(editorKey); setView(editing ? 'detail' : 'list'); }}
    onCancel={() => setView(editing ? 'detail' : 'list')} onSave={(next) => void save(next)} /></>;

  if (view === 'run') return <>{feedback}<ResourceFeedback i18n={i18n} loading={runRead.loading && !runRead.loaded} error={runRead.error} onReload={runRead.reload} />
    {currentRun ? <RunReceipt copy={copy} locale={locale} run={currentRun} busy={busy || !runRead.loaded || runRead.error || (action.error && !reviewedAfterError)}
      onBack={() => { if (!busy) { setView('detail'); setTab('runs'); } }}
      onRetry={() => void runAction(async () => { const run = await clientApi.automationRunsRetry({ runId: currentRun.runId }); if (run.runId === currentRun.runId) runRead.accept(run); setSelectedRun(run); })}
      onCancel={() => void runAction(async () => { const run = await clientApi.automationRunsCancel({ runId: currentRun.runId }); if (run.runId === currentRun.runId) runRead.accept(run); setSelectedRun(run); })}
      onConversation={onOpenConversation} /> : <button type="button" className="automation-back" onClick={() => setView('list')}>{copy.back}</button>}
  </>;

  if (view === 'detail' && selected) return <>{feedback}<ResourceFeedback i18n={i18n} loading={runList.loading && !runList.loaded} error={runList.error} onReload={runList.reload} /><AutomationDetail copy={copy} locale={locale} summary={selected} runs={runs} tab={tab}
    setTab={setTab} runsAvailable={runList.loaded} busy={busy || bootstrap.error || !bootstrap.loaded || (action.error && !reviewedAfterError)} onBack={() => { if (!busy) setView('list'); }} onEdit={() => openEditor(selected.definition)}
    onRun={() => void runAction(async () => { await clientApi.automationsRunNow({ automationId: selected.definition.automationId }); await openDefinition(selected.definition.automationId, 'runs'); })}
    onStatus={(status) => void runAction(async () => { const definition = await clientApi.automationsUpdate({ automationId: selected.definition.automationId, expectedVersion: selected.definition.version, patch: { status } }); setDefinitionReceipt(definition); })}
    onOpenRun={openRun} /></>;

  return <section className="automation-center motion-enter-rise" data-testid="automation-center" data-automation-view="list">
    <header className="automation-page-header">
      <div className="automation-page-heading">
        <h1>{copy.automations}</h1>
        <p className="automation-page-lede">{copy.subtitle}</p>
      </div>
      <div className="automation-header-actions">
        <button className="automation-button secondary" disabled={busy || !bootstrap.loaded || bootstrap.error || (action.error && !reviewedAfterError)} onClick={() => void runAction(async () => { await clientApi.automationsSetRuntimePaused({ paused: !globallyPaused }); })}>
          <Icon name={globallyPaused ? 'play' : 'pause'} />{globallyPaused ? copy.resumeAll : copy.pauseAll}
        </button>
        {items.length > 0 && <button className="automation-button primary" disabled={busy} onClick={() => setCreateOptions(true)}><Icon name="plus" />{copy.newAutomation}</button>}
      </div>
    </header>
    {createOptions && <Overlay ariaLabel={copy.newAutomation} panelClassName="ws-dialog" onClose={() => setCreateOptions(false)}>
      <h2>{copy.newAutomation}</h2>
      <div className="ws-actions">{onCreateNew && <button className="ui-button is-primary" onClick={() => { setCreateOptions(false); onCreateNew(); }}>
        {isZh ? '用对话描述一个自动化' : 'Describe an automation in chat'}</button>}
        <button className="ui-button" onClick={() => { setCreateOptions(false); openEditor(); }}>{isZh ? '手动设置' : 'Set up manually'}</button></div>
    </Overlay>}
    {feedback}
    {globallyPaused ? <div className="automation-runtime-banner">{copy.pausedBanner}</div> : null}
    {bootstrap.loaded ? <div className="automation-metrics modern">
      <Metric label={copy.total} value={counts.total} /><Metric label={copy.active} value={counts.active} />
      <Metric label={copy.running} value={counts.running} /><Metric label={copy.needsAttention} value={counts.attention} attention={counts.attention > 0} />
    </div> : null}
    <div className="automation-list-panel">
      <div className="automation-list-toolbar">
        <input aria-label={copy.search} placeholder={copy.search} value={query} onChange={(event) => setQuery(event.target.value)} />
      </div>
      {loading && !bootstrap.loaded ? <div className="automation-empty modern">{copy.loading}</div> : !bootstrap.loaded || (bootstrap.error && !items.length) ? null : visible.length === 0 ? <div className="automation-empty modern">
        <div className="automation-empty-icon"><PeerIcon name="repeat" size={22} /></div><h2>{items.length ? copy.noMatches : copy.emptyTitle}</h2>
        <p>{items.length ? copy.tryAnotherSearch : copy.emptyDetail}</p>
        {!items.length ? <button className="automation-button primary" disabled={busy} onClick={() => setCreateOptions(true)}><Icon name="plus" />{copy.createAutomation}</button> : null}
      </div> : <div className="automation-list">{visible.map((summary) => <button key={summary.definition.automationId} className="automation-list-row" disabled={busy} onClick={() => void openDefinition(summary.definition.automationId)}>
        <span className={`automation-status-dot ${summary.needsAttention ? 'attention' : summary.activeRun ? 'running' : summary.definition.status}`} />
        <span className="automation-list-main"><strong>{summary.definition.name}</strong><small>{definitionSubtitle(summary.definition, locale)}</small></span>
        <span className="automation-workspace">{summary.definition.workspacePath}</span>
        <span className="automation-next"><small>{copy.nextRun}</small>{formatDateTime(summary.definition.nextRunAt, locale)}</span>
        <span className={`automation-pill ${summary.needsAttention ? 'attention' : summary.activeRun ? summary.activeRun.status : summary.definition.status}`}>{summary.activeRun ? runStatusLabel(summary.activeRun.status, locale) : (summary.definition.status === 'active' ? copy.activeState : copy.pausedState)}</span>
        <span className="automation-chevron" aria-hidden="true"><Icon name="chevronRight" /></span>
      </button>)}</div>}
    </div>
  </section>;
}

function Metric({ label, value, attention = false }: { label: string; value: number; attention?: boolean }) {
  return <div className={`automation-metric ${attention ? 'attention' : ''}`}><strong>{value}</strong><span>{label}</span></div>;
}

function scheduleKindLabel(copy: AutomationCopy, kind: AutomationScheduleKind): string {
  const labels: Record<AutomationScheduleKind, string> = {
    once: copy.once,
    hourly: copy.hourly,
    daily: copy.daily,
    weekdays: copy.weekdays,
    weekly: copy.weekly,
    monthly: copy.monthly,
    custom_cron: copy.customCron,
  };
  return labels[kind];
}

function Editor({ copy, locale, draft, setDraft, editing, busy, saveBlocked, onDiscard, onCancel, onSave }: {
  copy: AutomationCopy; locale: AutomationLocale; draft: Draft; setDraft: (value: Draft) => void; editing: AutomationDefinition | null;
  busy: boolean; saveBlocked: boolean; onDiscard: () => void; onCancel: () => void; onSave: (draft?: Draft) => void;
}) {
  const [advancedOpen, setAdvancedOpen] = useState(false);
  const [detected, setDetected] = useState(() => Boolean(editing) || Boolean(draft.name.trim()));
  const [nameTouched, setNameTouched] = useState(() => Boolean(editing));
  const [scheduleTouched, setScheduleTouched] = useState(() => Boolean(editing));
  const [detectModelId, setDetectModelId] = useState('');
  const [modelOptions, setModelOptions] = useState<Array<{ id: string; label: string }>>([]);
  const [detecting, setDetecting] = useState(false);
  const [confirmOpen, setConfirmOpen] = useState(false);
  const detection = useRef(0), detectionBusy = useRef(false);
  const draftRef = useRef(draft); draftRef.current = draft;
  useEffect(() => () => { detection.current++; }, []);
  const [detectNotice, setDetectNotice] = useState<string | null>(null);
  const update = <K extends keyof Draft>(key: K, value: Draft[K]) => setDraft({ ...draft, [key]: value });
  const input = useMemo(() => inputFromDraft(draft), [draft]);
  const preview = nextThreePreview(input.schedule, new Date(), locale);
  const valid = Boolean(
    draft.prompt.trim()
    && draft.workspacePath.trim()
    && (draft.scheduleKind !== 'once' || draft.onceAt),
  );
  const primaryLabel = busy
    ? copy.saving
    : editing
      ? copy.save
      : copy.createAndEnable;

  const buildInferredDraft = (prompt: string, force = false): Draft | null => {
    if (!canInferAutomationDraft(prompt)) return null;
    const inferred = inferAutomationDraftFromPrompt(prompt);
    return {
      ...draft,
      prompt,
      name: (!nameTouched || force || !draft.name.trim()) ? inferred.name : draft.name,
      scheduleKind: (!scheduleTouched || force) ? inferred.scheduleKind : draft.scheduleKind,
      hour: (!scheduleTouched || force) ? inferred.hour : draft.hour,
      minute: (!scheduleTouched || force) ? inferred.minute : draft.minute,
      everyHours: (!scheduleTouched || force) ? inferred.everyHours : draft.everyHours,
      onceAt: (!scheduleTouched || force) ? inferred.onceAt : draft.onceAt,
    };
  };

  const applyInference = (prompt: string, force = false) => {
    const next = buildInferredDraft(prompt, force);
    if (!next) return null;
    setDraft(next);
    setDetected(true);
    return next;
  };

  const applyDetectionPatch = (
    patch: {
      name: string;
      scheduleKind: AutomationScheduleKind;
      hour: number;
      minute: number;
      everyHours: number;
      onceAt: string;
    },
    force: boolean,
  ) => {
    const next: Draft = {
      ...draft,
      name: force || !nameTouched || !draft.name.trim() ? patch.name : draft.name,
      scheduleKind: force || !scheduleTouched ? patch.scheduleKind : draft.scheduleKind,
      hour: force || !scheduleTouched ? patch.hour : draft.hour,
      minute: force || !scheduleTouched ? patch.minute : draft.minute,
      everyHours: force || !scheduleTouched ? patch.everyHours : draft.everyHours,
      onceAt: force || !scheduleTouched ? patch.onceAt : draft.onceAt,
    };
    setDraft(next);
    if (force || !nameTouched || !draft.name.trim()) setNameTouched(false);
    if (force || !scheduleTouched) setScheduleTouched(false);
    setDetected(true);
    return next;
  };

  useEffect(() => {
    let cancelled = false;
    void (async () => {
      try {
        const providers = await clientApi.llmListChatProviders();
        if (cancelled) return;
        const list = providers ?? [];
        const options = list.map((provider) => ({
          id: provider.id,
          label: `${provider.name || provider.provider || provider.id}${provider.model ? ` · ${provider.model}` : ''}${provider.isDefault ? (locale === 'zh' ? '（默认）' : ' (Default)') : ''}`,
        }));
        setModelOptions(options);
        const preferred = list.find((provider) => provider.isDefault)?.id || list[0]?.id || '';
        setDetectModelId((current) => current || preferred);
      } catch {
        if (!cancelled) setModelOptions([]);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [locale]);

  const runDetection = async (force = true): Promise<Draft | null> => {
    const prompt = draft.prompt.trim();
    if (!prompt || detectionBusy.current || busy) return null;
    detectionBusy.current = true;
    const ticket = ++detection.current, original = draft;
    const active = () => ticket === detection.current && original === draftRef.current;
    setDetectNotice(null);
    setDetecting(true);
    try {
      if (detectModelId) {
        try {
          const result = await clientApi.llmComplete({
            id: detectModelId,
            prompt: buildAutomationDetectionPrompt(prompt, locale),
            maxTokens: 500,
          });
          if (result?.success && result.text) {
            const parsed = parseLlmAutomationDetectionText(result.text);
            if (parsed && active()) {
              return applyDetectionPatch(detectionToDraftPatch(parsed), force);
            }
          }
          if (active()) setDetectNotice(copy.detectFailed);
        } catch {
          if (active()) setDetectNotice(copy.detectFailed);
        }
      } else {
        if (active()) setDetectNotice(copy.detectNeedModel);
      }
      return active() ? applyInference(prompt, force) : null;
    } finally {
      detectionBusy.current = false;
      if (ticket === detection.current) setDetecting(false);
    }
  };

  const onPromptBlur = () => {
    if (!editing && !detectModelId) applyInference(draft.prompt);
  };

  const onPrimary = () => {
    if (editing) {
      onSave();
      return;
    }
    if (!draft.prompt.trim()) return;
    void (async () => {
      const next = await runDetection(true);
      if (!next || (!next.name.trim() && !draft.name.trim())) return;
      setConfirmOpen(true);
    })();
  };

  const confirmSchedule = {
    kind: draft.scheduleKind,
    hour: draft.hour,
    minute: draft.minute,
    everyHours: draft.everyHours,
    onceAt: draft.onceAt || undefined,
    timezone: draft.timezone,
  } as const;

  return <section className={`automation-center narrow automation-editor motion-enter-rise${!editing ? ' automation-create-home' : ''}`} data-automation-view="editor">
    <PageBack onClick={() => { if (!busy && !detecting) onCancel(); }} label={copy.automations} />
    <p role="status">{locale === 'zh' ? '编辑在本次应用会话内保留，返回可继续。' : 'Your edit is kept for this app session; return to continue.'}</p>
    <header className="automation-page-header compact">
      <div className="automation-page-heading">
        <h1>{editing ? copy.editTitle : copy.createHomeTitle}</h1>
        <p className="automation-page-lede">{editing ? copy.editorSubtitle : copy.createHomeLede}</p>
      </div>
    </header>

    <div
      className="automation-bound-workspace top-meta"
      title={copy.workspaceBoundDetail}
    >
      <span>{copy.workspace}</span>
      <strong>{draft.workspacePath || '—'}</strong>
    </div>

    <fieldset disabled={busy || detecting} className="automation-editor-fields"><div className="automation-form modern automation-form-single">
      {!editing ? (
        <section className="automation-create-home-card">
          <label className="automation-create-home-label" htmlFor="automation-create-prompt">{copy.instructions}</label>
          <textarea
            id="automation-create-prompt"
            className="automation-create-home-prompt"
            rows={10}
            value={draft.prompt}
            onChange={(e) => update('prompt', e.target.value)}
            onBlur={onPromptBlur}
            placeholder={copy.promptFirstPlaceholder}
          />
          <p className="automation-create-home-hint">{copy.createHomeHint}</p>
          <div className="automation-detect-model compact">
            <label htmlFor="automation-detect-model">{copy.detectModel}</label>
            <span className="automation-select"><select
              id="automation-detect-model"
              value={detectModelId}
              onChange={(event) => setDetectModelId(event.target.value)}
              disabled={busy || detecting || modelOptions.length === 0}
            >
              {modelOptions.length === 0 ? (
                <option value="">{copy.detectModelPlaceholder}</option>
              ) : null}
              {modelOptions.map((option) => (
                <option key={option.id} value={option.id}>{option.label}</option>
              ))}
            </select><PeerIcon name="chevronDown" size={14} /></span>
            {detectNotice ? <p className="automation-page-lede">{detectNotice}</p> : null}
          </div>
        </section>
      ) : (
        <FormSection title={copy.task} description={copy.promptFirstDetail}>
          <Field label={copy.instructions}>
            <textarea
              rows={8}
              value={draft.prompt}
              onChange={(e) => update('prompt', e.target.value)}
              onBlur={onPromptBlur}
              placeholder={copy.promptFirstPlaceholder}
            />
          </Field>
        </FormSection>
      )}

      {detected || editing ? (
        <FormSection title={copy.generatedPlan} description={copy.generatedPlanDetail}>
          <Field label={copy.name}>
            <input
              value={draft.name}
              onChange={(e) => {
                setNameTouched(true);
                update('name', e.target.value);
              }}
              placeholder={copy.namePlaceholder}
            />
          </Field>
          <Field label={copy.frequency}>
            <span className="automation-select"><select
              value={draft.scheduleKind}
              onChange={(e) => {
                setScheduleTouched(true);
                update('scheduleKind', e.target.value as AutomationScheduleKind);
              }}
            >
              {(['once','hourly','daily','weekdays','weekly','monthly','custom_cron'] as const).map((kind) => (
                <option key={kind} value={kind}>{scheduleKindLabel(copy, kind)}</option>
              ))}
            </select><PeerIcon name="chevronDown" size={14} /></span>
          </Field>
          <div className="automation-bound-timezone">
            <span>{copy.timezone}</span>
            <strong>{draft.timezone}</strong>
            <small>{copy.timezoneBoundDetail}</small>
          </div>
          {draft.scheduleKind === 'once' ? (
            <Field label={copy.dateTime}>
              <input
                type="datetime-local"
                value={draft.onceAt}
                onChange={(e) => {
                  setScheduleTouched(true);
                  update('onceAt', e.target.value);
                }}
              />
            </Field>
          ) : null}
          {draft.scheduleKind === 'hourly' ? (
            <Field label={copy.everyHours}>
              <input
                type="number"
                min="1"
                value={draft.everyHours}
                onChange={(e) => {
                  setScheduleTouched(true);
                  update('everyHours', Number(e.target.value));
                }}
              />
            </Field>
          ) : null}
          {['daily','weekdays','weekly','monthly'].includes(draft.scheduleKind) ? (
            <div className="automation-form-grid compact">
              <Field label={copy.hour}>
                <input
                  type="number"
                  min="0"
                  max="23"
                  value={draft.hour}
                  onChange={(e) => {
                    setScheduleTouched(true);
                    update('hour', Number(e.target.value));
                  }}
                />
              </Field>
              <Field label={copy.minute}>
                <input
                  type="number"
                  min="0"
                  max="59"
                  value={draft.minute}
                  onChange={(e) => {
                    setScheduleTouched(true);
                    update('minute', Number(e.target.value));
                  }}
                />
              </Field>
            </div>
          ) : null}
          {draft.scheduleKind === 'monthly' ? (
            <Field label={copy.dayOfMonth}>
              <input
                type="number"
                min="1"
                max="31"
                value={draft.dayOfMonth}
                onChange={(e) => {
                  setScheduleTouched(true);
                  update('dayOfMonth', Number(e.target.value));
                }}
              />
            </Field>
          ) : null}
          {draft.scheduleKind === 'custom_cron' ? (
            <Field label={copy.fiveFieldCron}>
              <input
                value={draft.cron}
                onChange={(e) => {
                  setScheduleTouched(true);
                  update('cron', e.target.value);
                }}
              />
            </Field>
          ) : null}
          <div className="automation-next-preview">
            <span>{copy.preview}</span>
            <div>
              {preview.length
                ? preview.map((item) => <strong key={item}>{item}</strong>)
                : <strong>{copy.noPreview}</strong>}
            </div>
          </div>
        </FormSection>
      ) : null}

{(editing || detected) ? (
        <div className={`automation-advanced${advancedOpen ? ' is-open' : ''}`}>
          <button
            type="button"
            className="automation-advanced-summary"
            aria-expanded={advancedOpen}
            onClick={() => setAdvancedOpen((value) => !value)}
          >
            <span>{copy.advancedSettings}</span>
            <span className="automation-advanced-chevron" aria-hidden="true"><Icon name="chevronDown" /></span>
          </button>
          <div className="automation-advanced-body" aria-hidden={!advancedOpen}>
            <div className="automation-advanced-body-inner">
              <div className="automation-choice-grid">
                <Choice selected={draft.access === 'observe'} title={copy.observe} detail={copy.observeDetail} onClick={() => update('access', 'observe')} />
                <Choice selected={draft.access === 'work_in_workspace'} title={copy.workInWorkspace} detail={copy.workInWorkspaceDetail} onClick={() => update('access', 'work_in_workspace')} />
              </div>
              <Field label={copy.timeout}>
                <input type="number" min="1" value={draft.timeoutMinutes} onChange={(e) => update('timeoutMinutes', Number(e.target.value))} />
              </Field>
              <div className="automation-setting-row" onClick={() => update('notifySuccess', !draft.notifySuccess)}>
                <div className="automation-setting-copy">
                  <strong id="automation-notify-success-label">{copy.notifyOnSuccess}</strong>
                  <small>{copy.notifyOnSuccessDetail}</small>
                </div>
                <Switch
                  checked={draft.notifySuccess}
                  onCheckedChange={(checked) => update('notifySuccess', checked)}
                  onClick={(event) => event.stopPropagation()}
                  aria-labelledby="automation-notify-success-label"
                />
              </div>
              {draft.notifySuccess ? <div className="automation-setting-row" onClick={() => update('notifySuccessOnlyOnChange', !draft.notifySuccessOnlyOnChange)}>
                <div className="automation-setting-copy">
                  <strong id="automation-notify-change-label">{copy.notifySuccessOnlyOnChange}</strong>
                  <small>{copy.notifySuccessOnlyOnChangeDetail}</small>
                </div>
                <Switch checked={draft.notifySuccessOnlyOnChange} onCheckedChange={(checked) => update('notifySuccessOnlyOnChange', checked)} onClick={(event) => event.stopPropagation()} aria-labelledby="automation-notify-change-label" />
              </div> : null}
            </div>
          </div>
        </div>
      ) : null}
    </div></fieldset>

    <div className="automation-form-actions single">
      <button type="button" className="automation-button secondary" disabled={busy || detecting} onClick={onCancel}>{copy.back}</button>
      <button type="button" className="automation-button secondary" disabled={busy || detecting} onClick={onDiscard}>{locale === 'zh' ? '舍弃编辑' : 'Discard edit'}</button>
      <button type="button" className="automation-button primary" disabled={!valid || busy || detecting || saveBlocked} onClick={onPrimary}>
        {primaryLabel}
      </button>
    </div>
    {confirmOpen ? (
      <Overlay
        onClose={() => setConfirmOpen(false)}
        onRequestClose={() => !busy && !detecting}
        ariaLabel={copy.confirmCreateTitle}
        backdropClassName="automation-confirm-overlay"
        panelClassName="automation-confirm-card"
      >
        {({ requestClose }) => (
          <>
            <div>
              <h2>{copy.confirmCreateTitle}</h2>
              <p className="automation-confirm-lede">{copy.confirmCreateDetail}</p>
            </div>
            <div className="automation-confirm-rows">
              <div className="automation-confirm-row"><span>{copy.name}</span><strong>{draft.name || '—'}</strong></div>
              <div className="automation-confirm-row"><span>{copy.scheduleLabel}</span><strong>{scheduleLabel(confirmSchedule as AutomationSchedule, locale)}</strong></div>
              <div className="automation-confirm-row"><span>{copy.workspace}</span><strong>{draft.workspacePath || '—'}</strong></div>
              <div className="automation-confirm-row"><span>{copy.accessLabel}</span><strong>{draft.access === 'work_in_workspace' ? copy.workInWorkspace : copy.observe}</strong></div>
              <div className="automation-confirm-row"><span>{copy.instructions}</span><strong>{draft.prompt || '—'}</strong></div>
            </div>
            <div className="automation-confirm-actions">
              <button type="button" className="automation-button secondary" disabled={busy || detecting} onClick={requestClose}>{copy.backToEdit}</button>
              <button
                type="button"
                className="automation-button primary"
                disabled={busy || detecting || saveBlocked || !draft.name.trim() || !draft.prompt.trim()}
                onClick={() => {
                  requestClose();
                  onSave(draft);
                }}
              >
                {copy.confirmAndEnable}
              </button>
            </div>
          </>
        )}
      </Overlay>
    ) : null}
  </section>;
}

function AutomationDetail({ copy, locale, summary, runs, runsAvailable, tab, setTab, busy, onBack, onEdit, onRun, onStatus, onOpenRun }: {
  copy: AutomationCopy; locale: AutomationLocale; summary: AutomationSummary; runs: readonly AutomationRun[]; runsAvailable: boolean; tab: DetailTab; setTab: (tab: DetailTab) => void; busy: boolean;
  onBack: () => void; onEdit: () => void; onRun: () => void; onStatus: (status: 'active' | 'paused') => void; onOpenRun: (run: AutomationRun) => void;
}) {
  const definition = summary.definition;
  const latestRun = summary.activeRun ?? summary.latestRun ?? runs[0];
  const latestResult = latestRun?.receipt?.summary ?? latestRun?.failureReason ?? latestRun?.blockedReason;
  return <section className="automation-center motion-enter-rise" data-automation-view="detail"><PageBack onClick={onBack} label={copy.automations} />
    <header className="automation-detail-header"><div className="automation-detail-heading"><div className="automation-detail-title"><span className={`automation-status-dot ${summary.needsAttention ? 'attention' : definition.status}`} /><h1>{definition.name}</h1></div><div className="automation-detail-meta"><span className={`automation-pill ${summary.needsAttention ? 'attention' : definition.status}`}>{definition.status === 'active' ? copy.activeState : copy.pausedState}</span><p className="automation-detail-subtitle">{definitionSubtitle(definition, locale)}</p></div></div>
      <div className="automation-header-actions"><button className="automation-button secondary" disabled={busy} onClick={onEdit}>{copy.edit}</button><button className="automation-button secondary" disabled={busy} onClick={() => onStatus(definition.status === 'paused' ? 'active' : 'paused')}>{definition.status === 'paused' ? copy.resume : copy.pause}</button><button className="automation-button primary" disabled={busy} onClick={onRun}><Icon name="run" />{copy.runNow}</button></div>
    </header>
    <div className="automation-tabs"><button className={tab === 'overview' ? 'active' : ''} onClick={() => setTab('overview')}>{copy.overview}</button><button className={tab === 'runs' ? 'active' : ''} onClick={() => setTab('runs')}>{copy.runs} <span>{runs.length}</span></button></div>
    {tab === 'overview' ? <div className="automation-overview-grid">
      {latestRun ? <button className="automation-panel wide automation-latest-result" onClick={() => onOpenRun(latestRun)}>
        <div className="automation-latest-result-heading"><h2>{copy.result}</h2><span className={`automation-pill ${runNeedsAttention(latestRun) ? 'attention' : ''}`}>{runStatusLabel(latestRun.status, locale)}</span></div>
        <p className="automation-latest-result-summary">{latestResult ?? copy.noSummary}</p>
        <small>{formatDateTime(latestRun.finishedAt ?? latestRun.startedAt ?? latestRun.scheduledAt, locale)} · {copy.openReceipt}</small>
      </button> : null}
      <div className="automation-panel wide"><h2>{copy.instructions}</h2><pre>{definition.prompt}</pre></div>
      <div className="automation-panel"><h2>{copy.schedule}</h2><Review label={copy.rule} value={scheduleLabel(definition.schedule, locale)} /><Review label={copy.timezone} value={definition.schedule.timezone} /><Review label={copy.nextRun} value={formatDateTime(definition.nextRunAt, locale)} /><Review label={copy.missedRuns} value={copy.runLatest} /><Review label={copy.overlap} value={copy.skip} /></div>
      <div className="automation-panel"><h2>{copy.access}</h2><Review label={copy.preset} value={definition.grant.preset === 'observe' ? copy.observe : copy.workInWorkspace} /><Review label={copy.workspace} value={definition.workspacePath} /><Review label={copy.execution} value={definition.grant.preset === 'observe' ? `${copy.currentWorkspace} · ${copy.observeDetail}` : copy.isolatedWorktree} /></div>
      <div className="automation-panel"><h2>{copy.notifications}</h2><Review label={copy.notifySuccess} value={definition.notifications.succeeded ? copy.enabled : copy.disabled} /><Review label={copy.notifySuccessOnlyOnChange} value={definition.notifications.succeededOnlyOnChange ? copy.enabled : copy.disabled} /><p>{copy.notifyAttention}</p></div>
      <div className="automation-panel"><h2>{copy.health}</h2><Review label={copy.lastRun} value={formatDateTime(definition.lastRunAt, locale)} /><Review label={copy.failures} value={String(definition.consecutiveFailures)} /><Review label={copy.created} value={formatDateTime(definition.createdAt, locale)} /></div>
    </div> : runsAvailable ? <RunsTable copy={copy} locale={locale} runs={runs} onOpen={onOpenRun} /> : null}
  </section>;
}

function RunsTable({ copy, locale, runs, onOpen }: { copy: AutomationCopy; locale: AutomationLocale; runs: readonly AutomationRun[]; onOpen: (run: AutomationRun) => void }) {
  if (!runs.length) return <div className="automation-empty compact modern"><h2>{copy.noRuns}</h2><p>{copy.runNowOrWait}</p></div>;
  return <div className="automation-runs"><div className="automation-run-head"><span>{copy.status}</span><span>{copy.name}</span><span>{copy.started}</span><span>{copy.duration}</span><span>{copy.result}</span><span /></div>{runs.map((run) => {
    const duration = run.startedAt && run.finishedAt ? copy.seconds(Math.max(1, Math.round((Date.parse(run.finishedAt) - Date.parse(run.startedAt)) / 1000))) : '—';
    return <button key={run.runId} className="automation-run-row" onClick={() => onOpen(run)}><span className={`automation-pill ${runNeedsAttention(run) ? 'attention' : run.status}`}>{runStatusLabel(run.status, locale)}</span><span>{run.snapshot.name}</span><span title={formatDateTime(run.startedAt ?? run.createdAt, locale)}>{workPanelRelativeTime(run.startedAt ?? run.createdAt, Date.now(), locale === 'zh')}</span><span>{duration}</span><span className="automation-run-summary">{run.receipt?.summary ?? run.failureReason ?? run.blockedReason ?? '—'}</span><span className="automation-chevron" aria-hidden="true"><Icon name="chevronRight" /></span></button>;
  })}</div>;
}

function RunReceipt({ copy, locale, run, busy, onBack, onRetry, onCancel, onConversation }: {
  copy: AutomationCopy; locale: AutomationLocale; run: AutomationRun; busy: boolean; onBack: () => void; onRetry: () => void; onCancel: () => void; onConversation?: (id: number) => void;
}) {
  const receipt = run.receipt;
  return <section className="automation-center motion-enter-rise" data-automation-view="run"><PageBack onClick={onBack} label={copy.runs} />
    <header className="automation-detail-header"><div className="automation-detail-heading"><div className="automation-detail-title"><h1>{run.snapshot.name}</h1></div><div className="automation-detail-meta"><span className={`automation-pill ${runNeedsAttention(run) ? 'attention' : run.status}`}>{runStatusLabel(run.status, locale)}</span><p className="automation-detail-subtitle">{formatDateTime(run.createdAt, locale)} · <CopyButton text={run.runId} label={locale === 'zh' ? '复制运行信息' : 'Copy run information'} zh={locale === 'zh'} showLabel/></p></div></div>
      <div className="automation-header-actions">{!terminalRun(run.status) ? <button className="automation-button secondary" disabled={busy} onClick={onCancel}>{copy.cancel}</button> : null}<button className="automation-button secondary" disabled={busy} onClick={onRetry}>{copy.runAgain}</button>{run.conversationId && onConversation ? <button className="automation-button primary" onClick={() => onConversation(run.conversationId!)}>{copy.openConversation}</button> : null}</div>
    </header>
    {runNeedsAttention(run) ? <div className="automation-alert attention"><strong>{copy.needsAttention}</strong><span>{receipt?.error ?? run.failureReason ?? run.blockedReason ?? copy.openToContinue}</span></div> : null}
    <div className="automation-receipt-grid"><div className="automation-panel wide"><h2>{copy.summary}</h2><p className="automation-receipt-summary">{receipt?.summary ?? receipt?.error ?? run.failureReason ?? copy.noSummary}</p></div>
      {receipt?.previousSummary ? <div className="automation-panel wide automation-comparison"><div className="automation-latest-result-heading"><h2>{copy.comparison}</h2><span className={`automation-pill ${receipt.resultChanged ? 'attention' : ''}`}>{receipt.resultChanged ? copy.resultChanged : copy.resultUnchanged}</span></div><p>{receipt.comparisonSummary}</p><MotionDetails><summary><PeerIcon name="chevronRight" size={14} />{copy.previousResult}</summary><p className="automation-receipt-summary">{receipt.previousSummary}</p></MotionDetails></div> : null}
      <div className="automation-panel"><h2>{copy.runFacts}</h2><Review label={copy.trigger} value={run.triggerSource} /><Review label={copy.scheduled} value={formatDateTime(run.scheduledAt, locale)} /><Review label={copy.started} value={formatDateTime(run.startedAt, locale)} /><Review label={copy.finished} value={formatDateTime(run.finishedAt, locale)} /><Review label={copy.definitionVersion} value={String(run.snapshot.definitionVersion)} /></div>
      <div className="automation-panel"><h2>{copy.usage}</h2><Review label={copy.inputTokens} value={String(receipt?.inputTokens ?? '—')} /><Review label={copy.outputTokens} value={String(receipt?.outputTokens ?? '—')} /><Review label={copy.cost} value={receipt?.costUsd == null ? '—' : `${receipt.costUsd.toFixed(4)}`} /><Review label={copy.duration} value={receipt?.durationMs == null ? '—' : copy.seconds(Math.round(receipt.durationMs / 1000))} /></div>
      <div className="automation-panel wide"><h2>{copy.changes}</h2>{receipt?.changes ? <><Review label={copy.branch} value={receipt.changes.branch ?? '—'} /><Review label={copy.worktree} value={receipt.changes.worktreePath ?? '—'} /><Review label={copy.files} value={receipt.changes.changedFiles.length ? receipt.changes.changedFiles.join(', ') : copy.noFilesChanged} /><Review label={copy.diff} value={`+${receipt.changes.additions ?? 0} −${receipt.changes.deletions ?? 0}`} /><Review label={copy.retention} value={receipt.changes.retained ? copy.retainedReview : copy.cleanedUp} /></> : <p>{copy.noWorkspaceChanges}</p>}</div>
      <div className="automation-panel wide"><h2>{copy.verification}</h2>{receipt?.verifications.length ? receipt.verifications.map((verification) => <div className="automation-verification" key={`${verification.command}-${verification.status}`}><span className={`automation-pill ${verification.status}`}>{verification.status}</span><code>{verification.command}</code><span>{verification.summary}</span></div>) : <p>{copy.noVerification}</p>}</div>
      <div className="automation-panel wide"><h2>{copy.evidence}</h2>{receipt?.evidenceRefs.length ? <EvidencePreview refs={receipt.evidenceRefs} i18n={createI18n(locale)} /> : <p>{copy.noEvidence}</p>}</div>
    </div>
  </section>;
}

function PageBack({ onClick, label }: { onClick: () => void; label: string }) { return <button className="automation-back" onClick={onClick}><Icon name="back" />{label}</button>; }
function FormSection({ title, description, children }: { title: string; description?: string; children: React.ReactNode }) {
  return (
    <section className="automation-form-section">
      <header>
        <h2>{title}</h2>
        {description ? <p>{description}</p> : null}
      </header>
      <div className="automation-form-section-body">{children}</div>
    </section>
  );
}
function Field({ label, children }: { label: string; children: React.ReactNode }) { return <label className="automation-field"><span>{label}</span>{children}</label>; }
function Choice({ selected, title, detail, onClick }: { selected: boolean; title: string; detail: string; onClick: () => void }) { return <button type="button" className={`automation-choice ${selected ? 'selected' : ''}`} onClick={onClick}><span className="automation-radio" /><strong>{title}</strong><small>{detail}</small></button>; }
function Review({ label, value }: { label: string; value: string }) { return <div className="automation-review-row"><span>{label}</span><strong>{value}</strong></div>; }
