import '../styles/memory-health.css';
import { MemoryCandidates } from './MemoryCandidates';
import { MotionDetails } from '../../app/components/MotionDetails';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { EffectiveMemoryPolicy, ProjectMemorySetSwitchesRequest, ProjectMemorySetSwitchesResult } from '@peer-agent/protocol';
import { useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import { Dropdown } from '../../app/components/Dropdown';
import { clientApi } from '../../clientApi';
import { Switch } from '../../ui/boolean-controls';
import { ResourceFeedback } from '../../ui/resources/ResourceFeedback';
import { ResourceEditor } from '../../ui/resources/ResourceEditor';
import { useResourceActions, useResourceRead } from '../../ui/resources/useResourceState';
import { useGuardedNavigation } from '../../ui/forms/UnsavedChanges';
import { PeerIcon } from '../../ui/icons';
import { memoryPage } from '../state/memoryPage';
import { readMemoryRecords } from '../state/drawerState';

const KINDS = [
  { value: '', key: 'projectAgent.drawer.memory.filter.all' },
  { value: 'fact', key: 'projectAgent.drawer.memory.kind.fact' },
  { value: 'preference', key: 'projectAgent.drawer.memory.kind.preference' },
  { value: 'project_preference', key: 'projectAgent.drawer.memory.kind.project_preference' },
  { value: 'user_profile', key: 'projectAgent.drawer.memory.kind.user_profile' },
  { value: 'user_preference', key: 'projectAgent.drawer.memory.kind.user_preference' },
  { value: 'cross_project_rule', key: 'projectAgent.drawer.memory.kind.cross_project_rule' },
  { value: 'decision', key: 'projectAgent.drawer.memory.kind.decision' },
  { value: 'procedure', key: 'projectAgent.drawer.memory.kind.procedure' },
  { value: 'responsibility', key: 'projectAgent.drawer.memory.kind.responsibility' },
] as const;
const TRUSTS = [
  { value: '', key: 'projectAgent.drawer.memory.filter.all' },
  { value: 'stated', key: 'projectAgent.drawer.memory.trust.stated' },
  { value: 'verified', key: 'projectAgent.drawer.memory.trust.verified' },
] as const;
const STATUSES = [
  { value: '', key: 'projectAgent.drawer.memory.filter.all' },
  { value: 'active', key: 'projectAgent.drawer.memory.status.active' },
  { value: 'forgotten', key: 'projectAgent.drawer.memory.status.forgotten' },
  { value: 'expired', key: 'projectAgent.drawer.memory.status.expired' },
  { value: 'conflicted', key: 'projectAgent.drawer.memory.status.conflicted' },
] as const;

const POLICY_CONTROLS = [
  { key: 'globalEnabled', raw: 'globalEnabled', label: 'useMemory', effective: 'useMemory' },
  { key: 'projectEnabled', raw: 'projectEnabled', label: 'projectSwitch', effective: 'useMemory' },
  { key: 'autoCurate', raw: 'rawAutoCurate', label: 'autoCurate', effective: 'autoCurate' },
  { key: 'learnPreferences', raw: 'rawLearnPreferences', label: 'learnPreferences', effective: 'learnPreferences' },
] as const;

const POLICY_REASONS = {
  invalid_memory_settings: 'invalidSettings',
  invalid_memory_profile: 'invalidProfile',
  invalid_memory_scope: 'invalidScope',
  memory_policy_unavailable: 'policyUnavailable',
  legacy_memory_writer_fenced: 'rootPublished',
  memory_migration_incomplete: 'rootIncomplete',
  memory_writer_floor_unsupported: 'rootUnsupported',
  invalid_memory_format: 'rootInvalid',
  legacy_drift_detected: 'rootDrift',
} as const;

function effectiveLabel(policy: EffectiveMemoryPolicy, control: typeof POLICY_CONTROLS[number]) {
  if (policy.globalEnabled === false && control.key !== 'globalEnabled') return 'coveredGlobal';
  if (policy.projectEnabled === false && control.key !== 'projectEnabled') return 'coveredProject';
  if (control.key === 'learnPreferences' && policy.rawAutoCurate === false) return 'coveredCurator';
  return policy[control.effective] && !policy.rootStatus.readOnly ? 'effectiveOn' : 'effectiveOff';
}

function memoryLabel(i18n: I18nRuntime, value: string, options: readonly { value: string; key: Parameters<I18nRuntime['t']>[0] }[]) {
  const option = options.find((item) => item.value === value);
  return option ? i18n.t(option.key) : value;
}

export function MemoryTab(props: MemoryTabProps) { return <MemoryScope key={props.workspaceId} {...props} />; }
interface MemoryTabProps {
  readonly workspaceId: string; readonly global?: boolean; readonly presentation?: 'personalization'; readonly i18n: I18nRuntime;
}

function MemoryScope({
  workspaceId,
  global = false,
  presentation,
  i18n,
}: MemoryTabProps) {
  const resource = useResourceRead(workspaceId, async () => {
    let result;
    try { result = await clientApi.projectMemoryList({ workspaceId, includeInactive: true }); }
    catch { return null; }
    // A confirmed failure supersedes the previous list, including during retry.
    if (!result?.ok || !result.items || !result.policy) return null;
    const managed = result.managedTopics === true;
    const candidates = result.policy.useMemory && (!result.policy.rootStatus.readOnly || managed)
      ? await clientApi.projectMemoryCandidatesList?.({ workspaceId })?.catch(() => undefined) : undefined;
    return { items: readMemoryRecords(result.items), policy: result.policy, managed,
      pendingCount: candidates?.ok ? candidates.pendingCount ?? candidates.candidates?.length ?? 0 : 0,
      candidates: candidates?.ok ? candidates.candidates ?? [] : [] };
  });
  useEffect(() => clientApi.onProjectAgentChanged(event => {
    if (event.workspaceIds?.includes(workspaceId)) void resource.reload();
  }), [workspaceId, resource.reload]);
  const actions = useResourceActions(workspaceId);
  const [receipt, setReceipt] = useState<ProjectMemorySetSwitchesResult | null>(null);
  const [controlsOpen, setControlsOpen] = useState<boolean>();
  const [recordsExpanded, setRecordsExpanded] = useState(false);
  const settingsLayout = presentation === 'personalization';
  const policyTitleId = useId();
  const navigate = useGuardedNavigation();
  const policy = resource.value?.policy;
  const readFailed = resource.error || (resource.loaded && !resource.value);
  const lastPolicy = useRef<EffectiveMemoryPolicy | null>(null);
  useLayoutEffect(() => { if (policy) lastPolicy.current = policy; }, [policy]);
  // Keep the focused control mounted across a failed refresh. Its last value
  // is display-only until Core confirms policy again.
  const controlsPolicy = policy ?? lastPolicy.current;
  const managed = resource.value?.managed === true;
  const canUse = !readFailed && policy?.useMemory === true && (!policy.rootStatus.readOnly || managed);
  const items = canUse ? resource.value?.items ?? [] : [];
  const [exported, setExported] = useState<string | null>(null);
  const memoryRoot = useRef<HTMLDivElement | null>(null);
  const editorTrigger = useRef<HTMLButtonElement | null>(null);
  const locked = !resource.loaded || readFailed;
  const [kind, setKind] = useState('');
  const [trust, setTrust] = useState('');
  const [status, setStatus] = useState('');
  const [pageState, setPageState] = useState({ scope: '', index: 0 });
  const [purgeTarget, setPurgeTarget] = useState<{id: string; revision: string} | null>(null);
  const [editingId, setEditingId] = useState('');
  const editingRef = useRef(editingId); editingRef.current = editingId;
  const reload = resource.reload;
  const restoreEditorFocus = useRef(false);
  const closeEditor = () => { restoreEditorFocus.current = true; setEditingId(''); };
  useLayoutEffect(() => { if (!editingId && restoreEditorFocus.current) { restoreEditorFocus.current = false; (editorTrigger.current?.isConnected ? editorTrigger.current : memoryRoot.current)?.focus({ preventScroll: true }); } }, [editingId]);
  async function command(key: string, write: () => Promise<{ ok: boolean; code?: string }>) {
    const confirmed = await actions.run(key, async () => { const result = await write(); if (!result.ok) throw Error(result.code); });
    if (confirmed) void reload();
  }
  async function exportMemory(format: 'json' | 'markdown') {
    await actions.run('export', async () => {
      const result = await clientApi.projectMemoryExport({ workspaceId, format });
      if (!result.ok && result.code === 'CANCELLED') return false;
      if (!result.ok || !result.path) throw Error(result.code || 'NO_EXPORT_PATH');
      setExported(result.path);
    });
  }

  const pageScope = JSON.stringify([workspaceId, kind, trust, status]);
  useEffect(() => { setPageState({ scope: pageScope, index: 0 }); }, [pageScope]);
  const page = memoryPage(items, { kind, trust, status }, pageState.scope === pageScope ? pageState.index : 0);
  const visible = page.items;

  function updateSwitch(patch: ProjectMemorySetSwitchesRequest['patch']) {
    if (!policy || readFailed) return;
    void actions.run('switches', async () => {
      setReceipt(null);
      const result = await clientApi.projectMemorySetSwitches({
        workspaceId, patch,
        expected: { settingsRevision: policy.settingsRevision, profileRevision: policy.profileRevision },
      });
      setReceipt(result);
      const snapshot = resource.snapshot().value;
      if (result.effective && (!snapshot || result.effective.policyEpoch === 0
        || result.effective.policyEpoch >= snapshot.policy.policyEpoch)) {
        resource.accept({
          policy: result.effective,
          managed: false,
          candidates: [], pendingCount: 0,
          items: result.effective.useMemory && !result.effective.rootStatus.readOnly
            ? snapshot?.items ?? [] : [],
        });
      }
      void reload();
      if (!result.ok && !result.effective) throw Error(result.code);
    });
  }

  const statusKeys = policy?.reasonCodes.map(code => POLICY_REASONS[code as keyof typeof POLICY_REASONS])
    .filter(key => key != null) ?? [];
  const policyBusy = actions.get('switches').pending;
  const commitStatuses = [receipt?.settingsCommit, receipt?.profileCommit];
  const partial = receipt?.ok === false && commitStatuses.includes('applied');
  const conflict = commitStatuses.includes('conflict');

  const activeCount = items.filter(item => item.status === 'active').length;
  const pendingCount = resource.value?.pendingCount ?? 0;
  const conflictCount = items.filter(item => item.status === 'conflicted').length;
  const health = canUse ? i18n.t('projectAgent.drawer.memory.health', {
    active: activeCount,
    pending: pendingCount,
    conflicts: conflictCount,
  }) : null;
  const policyControls = (
        <section className="bot-memory-policy" aria-labelledby={policyTitleId}>
          {controlsPolicy ? <>
            <div className="bot-memory-settings-card" aria-busy={policyBusy}>
              {POLICY_CONTROLS.filter(control => !settingsLayout || control.key !== 'projectEnabled').map(control => {
                const botSwitch = global && control.key === 'projectEnabled';
                const settingsLabel = control.key === 'projectEnabled' ? undefined : control.key;
                const label = settingsLayout && settingsLabel
                  ? i18n.t(`settings.memory.${settingsLabel}`)
                  : i18n.t(botSwitch ? 'globalBot.memory.botSwitch' : `projectAgent.drawer.memory.${control.label}`);

                const flag = controlsPolicy[control.raw];
                const state = effectiveLabel(controlsPolicy, control);
                const descriptionId = `${policyTitleId}-${control.key}`;
                return <div className="bot-memory-setting-row" key={control.key}>
                  <div>
                    <span>{label}</span>
                    <p className="bot-drawer-note" id={descriptionId}>
                      {settingsLayout && settingsLabel && flag != null ? <>{i18n.t(`settings.memory.${settingsLabel}.hint`)}{' · '}</> : null}
                      {i18n.t(flag == null ? 'projectAgent.drawer.memory.unknown'
                        : global && state === 'coveredProject' ? 'globalBot.memory.botDisabled'
                        : settingsLayout && (state === 'effectiveOn' || state === 'effectiveOff')
                          ? `settings.memory.${state}`
                          : `projectAgent.drawer.memory.${state}`)}
                    </p>
                  </div>
                  {flag == null ? null : <Switch checked={flag} aria-disabled={policyBusy || readFailed}
                    aria-label={label} aria-describedby={descriptionId}
                    onCheckedChange={checked => updateSwitch({ [control.key]: checked })} />}
                </div>;
              })}
            </div>
            <div className="bot-memory-policy-status" role="status">
              {policyBusy ? <p>{i18n.t('projectAgent.drawer.memory.applying')}</p>
                : policy?.policyEpoch ? <p>{i18n.t('projectAgent.drawer.memory.appliedVersion', { version: policy.policyEpoch })}</p> : null}
              {receipt?.ok === false ? <p>{i18n.t(partial
                ? 'projectAgent.drawer.memory.partial'
                : conflict ? 'projectAgent.drawer.memory.conflict' : 'projectAgent.drawer.memory.commitFailed')}</p> : null}
              {statusKeys.map(key => <p key={key}>{i18n.t(`projectAgent.drawer.memory.${key}`)}</p>)}
              {policy && !canUse && statusKeys.length === 0 ? <p>{i18n.t('projectAgent.drawer.memory.disabledNotice')}</p> : null}
            </div>
          </> : null}
          {actions.get('switches').error && !receipt?.effective
            ? <ResourceFeedback i18n={i18n} action={actions.get('switches')} onReload={reload} />
            : null}
        </section>
  );
  return (
    <div ref={memoryRoot} tabIndex={-1} className={settingsLayout ? 'bot-memory-tab settings-user-memory' : 'bot-drawer-tab bot-memory-tab'}>
      <ResourceFeedback i18n={i18n} loading={resource.loading && !resource.loaded} error={readFailed} onReload={reload} />
      {settingsLayout ? <>
        <header className="settings-memory-header">
          <div>
            <h2 id={policyTitleId}>{i18n.t('settings.memory.title')}</h2>
            <p>{i18n.t('settings.memory.description')}</p>
            {health && <p role="status">{health}</p>}
          </div>
          <button type="button" className="ui-button" aria-expanded={recordsExpanded} disabled={!policy}
            onClick={() => {
              if (recordsExpanded) navigate(() => setRecordsExpanded(false));
              else setRecordsExpanded(true);
            }}>
            {i18n.t(recordsExpanded ? 'settings.memory.hide' : 'settings.memory.manage')}
            <PeerIcon name={recordsExpanded ? 'chevronUp' : 'arrowRight'} size={14} />
          </button>
        </header>
        {policyControls}
      </> : null}
      {global && !settingsLayout ? <section className="bot-memory-section">
        <h2>{i18n.t('globalBot.memory.title')}</h2>
        <p className="bot-drawer-note">{i18n.t('globalBot.memory.scope')}</p>
        {policy?.globalEnabled === false ? <p role="status">{i18n.t('globalBot.memory.globalDisabled')}</p>
          : policy?.projectEnabled === false ? <p role="status">{i18n.t('globalBot.memory.botDisabled')}</p> : null}
      </section> : null}
      {canUse && (!settingsLayout || recordsExpanded) ? <section className="bot-memory-section">
        <div className="bot-memory-health" data-has-conflicts={conflictCount > 0 ? 'true' : undefined}>
          {!settingsLayout && (
            <div className="bot-memory-health-meta">
              {conflictCount > 0 ? <PeerIcon name="warning" size={12} className="bot-memory-health-warn-icon" /> : null}
              <span className="bot-memory-health-summary">{health}</span>
            </div>
          )}
          <button type="button" className="ui-button bot-memory-health-action" disabled={locked || !policy?.autoCurate || actions.get('consolidate').pending}
            onClick={() => void command('consolidate', () => clientApi.projectMemoryConsolidate({ workspaceId }))}>
            {i18n.t('projectAgent.drawer.memory.consolidate')}
          </button>
        </div>
        <ResourceFeedback i18n={i18n} action={actions.get('consolidate')} />
        <MemoryCandidates candidates={resource.value?.candidates ?? []} workspaceId={workspaceId} global={global} i18n={i18n} onChanged={reload} />
        <h2>{i18n.t('projectAgent.drawer.memory.saved')}</h2>
        {!global ? <p className="bot-drawer-note">{i18n.t('resources.memoryScope')}</p> : null}
        {resource.loaded && items.length === 0 ? (
          <div className="bot-memory-empty" role="status">
            <svg viewBox="0 0 40 40" aria-hidden="true" focusable="false">
              <path d="M8 10c4-2 8-2 12 0 4-2 8-2 12 0v20c-4-2-8-2-12 0-4-2-8-2-12 0V10Z" />
              <path d="M20 10v20M12 15h4M24 15h4" />
            </svg>
            <strong>{i18n.t('projectAgent.drawer.memory.empty')}</strong>
            <p>{i18n.t('projectAgent.drawer.memory.emptyHint')}</p>
          </div>
        ) : resource.loaded ? (
          <>
            <div className="bot-memory-filters">
              {!global ? <div className="bot-memory-filter">
                <span>{i18n.t('projectAgent.drawer.memory.filter.kind')}</span>
                <Dropdown
                  value={kind}
                  ariaLabel={i18n.t('projectAgent.drawer.memory.filter.kind')}
                  className="bot-memory-filter-dropdown"
                  options={KINDS.map((item) => ({ value: item.value, label: i18n.t(item.key) }))}
                  onChange={setKind}
                />
              </div> : null}
              <div className="bot-memory-filter">
                <span>{i18n.t('projectAgent.drawer.memory.filter.trust')}</span>
                <Dropdown
                  value={trust}
                  ariaLabel={i18n.t('projectAgent.drawer.memory.filter.trust')}
                  className="bot-memory-filter-dropdown"
                  options={TRUSTS.map((item) => ({ value: item.value, label: i18n.t(item.key) }))}
                  onChange={setTrust}
                />
              </div>
              <div className="bot-memory-filter">
                <span>{i18n.t('projectAgent.drawer.memory.filter.status')}</span>
                <Dropdown
                  value={status}
                  ariaLabel={i18n.t('projectAgent.drawer.memory.filter.status')}
                  className="bot-memory-filter-dropdown"
                  options={STATUSES.map((item) => ({ value: item.value, label: i18n.t(item.key) }))}
                  onChange={setStatus}
                />
              </div>
            </div>
            {visible.length === 0 ? <p className="bot-memory-filter-empty">{i18n.t('projectAgent.drawer.memory.filterEmpty')}</p> : null}
            <ul className="bot-memory-list">
              {visible.map((item) => (
                <li key={item.id}>
                  <div className="bot-memory-item-meta">
                    <span>{memoryLabel(i18n, item.kind, KINDS)}</span>
                    {item.status !== 'active' ? <span>{memoryLabel(i18n, item.status, STATUSES)}</span> : null}
                    {item.needsReverify ? <span>{i18n.t('projectAgent.drawer.memory.needsReverify')}</span> : null}
                  </div>
                  {editingId === item.id ? (
                    <ResourceEditor identity={`memory:${workspaceId}:${item.id}`} initial={{ text: item.text }} i18n={i18n}
                      fields={[{ key: 'text', label: i18n.t('projectAgent.drawer.memory.edit'), multiline: true }]}
                      read={async () => {
                        const result = await clientApi.projectMemoryList({ workspaceId, ids: [item.id] });
                        const current = result.items?.find(row => row.id === item.id);
                        if (!result.ok || !current || current.status !== 'active') throw Error('MEMORY_UNAVAILABLE');
                        return { text: current.text };
                      }}
                      write={async draft => {
                        const result = await clientApi.projectMemoryEdit({ workspaceId, id: item.id, text: draft.text, expectedRevision: item.revision });
                        if (!result.ok || !result.item) throw Error(result.code);
                        void reload(); return { text: result.item.text };
                      }} onClose={closeEditor} onSaved={() => { if (editingRef.current === item.id) closeEditor(); }} />
                  ) : (
                    <p>{item.text}</p>
                  )}
                  <MotionDetails className="bot-memory-provenance"><summary><PeerIcon name="chevronRight" size={12} />{i18n.t('projectAgent.drawer.memory.details')}</summary>
                    <p>{memoryLabel(i18n, item.trust, TRUSTS)}</p>
                    {item.sourceRefs?.length ? <p className="bot-drawer-note">{i18n.t('projectAgent.drawer.memory.sources')}: <code>{item.sourceRefs.join(' · ')}</code></p> : null}
                  </MotionDetails>
                  <ResourceFeedback i18n={i18n} action={actions.get(item.id)} onReload={reload} />
                  <div className="bot-memory-item-actions" aria-busy={actions.get(item.id).pending}>
                    {item.revision && (global ? item.scope === 'user' : item.scope === 'project') ? (
                      purgeTarget?.id === item.id && purgeTarget.revision === item.revision ? <div className="bot-memory-purge-confirm" role="group">
                        <p>{i18n.t('projectAgent.drawer.memory.purgePrompt')}</p>
                        <button type="button" onClick={() => setPurgeTarget(null)}>{i18n.t('share.cancel')}</button>
                        <button type="button" disabled={locked || actions.get(item.id).pending} onClick={() => {
                          const expectedRevision = purgeTarget.revision;
                          setPurgeTarget(null);
                          void command(item.id, () => clientApi.projectMemoryPurge({workspaceId, id: item.id, confirmed: true, expectedRevision}));
                        }}>{i18n.t('projectAgent.drawer.memory.purgeConfirm')}</button>
                      </div> : <button type="button" disabled={locked || actions.get(item.id).pending} onClick={() => {
                        if (item.revision) setPurgeTarget({id: item.id, revision: item.revision});
                      }}>{i18n.t('projectAgent.drawer.memory.purge')}</button>
                    ) : null}
                    {item.status === 'conflicted' ? <button type="button" disabled={locked || managed || actions.get(item.id).pending || editingId === item.id} onClick={() => {
                      void command(item.id, () => clientApi.projectMemoryRestore({ workspaceId, id: item.id, resolveConflict: true }));
                    }}>{i18n.t('projectAgent.drawer.memory.keepThis')}</button> : null}
                    {item.status === 'active' ? (
                      <button
                        type="button" disabled={locked || managed || actions.get(item.id).pending || editingId === item.id}
                        onClick={() => {
                          void command(item.id, () => clientApi.projectMemoryPin({
                            workspaceId,
                            id: item.id,
                            pinned: item.pinned !== true,
                          }));
                        }}
                      >
                        {i18n.t(item.pinned ? 'projectAgent.drawer.memory.unpin' : 'projectAgent.drawer.memory.pin')}
                      </button>
                    ) : null}
                    {item.status === 'forgotten' ? (
                      <button
                        type="button" disabled={locked || managed || actions.get(item.id).pending || editingId === item.id}
                        onClick={() => {
                          void command(item.id, () => clientApi.projectMemoryRestore({ workspaceId, id: item.id }));
                        }}
                      >
                        {i18n.t('projectAgent.drawer.memory.restore')}
                      </button>
                    ) : (
                      <button
                        type="button" disabled={locked || managed || actions.get(item.id).pending || editingId === item.id}
                        onClick={() => {
                          void command(item.id, () => clientApi.projectMemoryForget({ workspaceId, id: item.id }));
                        }}
                      >
                        {i18n.t('projectAgent.drawer.memory.revoke')}
                      </button>
                    )}
                    {item.status === 'active' ? (
                      <button
                        type="button" disabled={locked || actions.get(item.id).pending || editingId === item.id}
                        onClick={event => {
                          editorTrigger.current = event.currentTarget; setEditingId(item.id);
                        }}
                      >
                        {i18n.t('projectAgent.drawer.memory.edit')}
                      </button>
                    ) : null}
                  </div>
                </li>
              ))}
            </ul>
            {page.total > 0 ? <div className="bot-memory-pages" role="group" aria-label={i18n.t('projectAgent.drawer.memory.saved')}>
              <button type="button" disabled={page.page === 0} onClick={() => setPageState({ scope: pageScope, index: page.page - 1 })}>
                {i18n.t('projectAgent.drawer.memory.previous')}
              </button>
              <span role="status">{i18n.t('projectAgent.drawer.memory.page', { start: page.start, end: page.end, total: page.total })}</span>
              <button type="button" disabled={page.page + 1 >= page.pages} onClick={() => setPageState({ scope: pageScope, index: page.page + 1 })}>
                {i18n.t('projectAgent.drawer.memory.next')}
              </button>
            </div> : null}
            <div className="bot-memory-export-actions">
              <button type="button" disabled={locked || actions.get('export').pending} onClick={() => { void exportMemory('json'); }}>
                {i18n.t('projectAgent.drawer.memory.exportJson')}
              </button>
              <button type="button" disabled={locked || actions.get('export').pending} onClick={() => { void exportMemory('markdown'); }}>
                {i18n.t('projectAgent.drawer.memory.exportMarkdown')}
              </button>
            </div>
          </>
        ) : null}
      </section> : null}
      {!settingsLayout && <MotionDetails className="bot-memory-controls"
        open={controlsOpen ?? Boolean(policy && !canUse)}
        onToggle={event => {
          if (event.target === event.currentTarget) setControlsOpen(event.currentTarget.open);
        }}>
        <summary id={policyTitleId}><PeerIcon name="chevronRight" size={13} />{i18n.t('projectAgent.drawer.memory.controls')}</summary>
        {policyControls}
      </MotionDetails>}
      <ResourceFeedback i18n={i18n} action={actions.get('export')} onReload={reload} />
      {exported ? <div><p>{i18n.t('resources.exported')}: <code>{exported}</code></p>
        <button type="button" className="ui-button" disabled={actions.get('openExport').pending} onClick={() => void actions.run('openExport', async () => {
          const result = await clientApi.openPath(exported, undefined, { mode: 'reveal' }); if (!result.ok) throw Error('OPEN_FAILED');
        })}>{i18n.t('resources.openFile')}</button><ResourceFeedback i18n={i18n} action={actions.get('openExport')} /></div> : null}
    </div>
  );
}
