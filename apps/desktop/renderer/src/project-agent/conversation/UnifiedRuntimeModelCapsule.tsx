import { isImeKey } from '../../chat/state/compositionGuard';
import { effortLabel, effortShortLabel, type EffortLevel } from '../../chat/state/preferences';
import { useInteractionLayer } from '../../app/hooks/useInteractionLayer';
import { ExecutorIcon, type ExecutorKind } from '../ExecutorIcon';
import { PeerIcon } from '../../ui/icons/PeerIcon';
import { RequestChannelToggle } from '../../ui/model-picker/ModelParameters';
import { effortIndexForLevel, effortIndexFromValue, effortLevelForDisplay, snapEffortValue } from '../../ui/model-picker/effortSlider';
import '../../ui/model-picker/model-selection.css';
import '../styles/unified-runtime-capsule.css';
import {
  filterDirectory, readRecentEngines, rememberEngine, resolveEnginePick, searchEngines, segmentThumbStyle,
  triggerLabel, triggerTitle, writeRecentEngines,
  type CapsuleCommit, type CapsuleEngineChoice, type CapsuleModelGroup, type CapsuleSearchHit,
} from './unifiedRuntimeCapsuleModel';
import { blankConversationLabel, handoffActionLabel } from './globalPeerEngines';
import { unavailableRuntimeNote } from './conversationRuntimeCopy';
import {
  useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState,
  type KeyboardEvent, type ReactNode, type RefObject,
} from 'react';
import { createPortal } from 'react-dom';

function browserStorage() {
  try {
    return typeof localStorage === 'undefined' ? null : localStorage;
  } catch {
    return null;
  }
}

function useSlidingThumb(track: RefObject<HTMLElement | null>, signature: string) {
  const thumb = useRef<HTMLSpanElement>(null);
  useLayoutEffect(() => {
    const node = track.current;
    const marker = thumb.current;
    if (!node || !marker) return;
    const apply = () => {
      const active = node.querySelector<HTMLElement>('button[aria-pressed="true"]');
      const next = segmentThumbStyle(active ? { offsetLeft: active.offsetLeft, offsetWidth: active.offsetWidth } : null);
      marker.style.transform = next.transform;
      marker.style.width = next.width;
      marker.style.opacity = next.opacity;
    };
    apply();
    const observer = new ResizeObserver(apply);
    observer.observe(node);
    return () => observer.disconnect();
  }, [signature, track]);
  return thumb;
}

function CapsuleEffort({
  effort, levels, zh, defaultIsAuto, disabled, onChange, onDisplay,
}: {
  readonly effort: EffortLevel;
  readonly levels: readonly EffortLevel[];
  readonly zh: boolean;
  readonly defaultIsAuto: boolean;
  readonly disabled: boolean;
  readonly onChange: (level: EffortLevel) => void | Promise<unknown>;
  readonly onDisplay?: (level: EffortLevel) => void;
}) {
  const selectedIndex = effortIndexForLevel(effort, levels);
  const selectedValue = levels.length > 1 ? (selectedIndex / (levels.length - 1)) * 100 : 0;
  const [dragValue, setDragValue] = useState(selectedValue);
  const [dirty, setDirty] = useState(false);
  const committing = useRef(false);
  const edited = useRef(false);
  const cancelled = useRef(false);
  const sliderRef = useRef<HTMLInputElement>(null);
  const trackRef = useRef<HTMLDivElement>(null);
  const displayed = effortLevelForDisplay(effort, levels, dirty ? dragValue : selectedValue, dirty);
  const thumb = useSlidingThumb(trackRef, `${displayed}:${levels.join(',')}`);

  useEffect(() => {
    if (committing.current) return;
    setDragValue(selectedValue);
    setDirty(false);
    edited.current = false;
    cancelled.current = false;
  }, [selectedValue]);

  useLayoutEffect(() => {
    const node = sliderRef.current;
    if (!node || dirty) return;
    const next = String(selectedValue);
    if (node.value !== next) node.value = next;
  }, [dirty, selectedValue]);

  useEffect(() => { onDisplay?.(displayed); }, [displayed, onDisplay]);

  const commit = (value: number) => {
    if (!edited.current || cancelled.current || committing.current || disabled) return;
    const snapped = snapEffortValue(value, levels.length);
    const next = levels[effortIndexFromValue(snapped, levels.length)];
    setDragValue(snapped);
    if (!next || next === effort) {
      setDirty(false);
      edited.current = false;
      return;
    }
    committing.current = true;
    edited.current = false;
    const settled = () => { committing.current = false; setDirty(false); edited.current = false; };
    try { void Promise.resolve(onChange(next)).then(settled, settled); }
    catch { settled(); }
  };

  return <div className="unified-runtime-effort">
    <div className="unified-runtime-effort-label">
      <span>{zh ? '思考力度' : 'Reasoning effort'}</span>
      <strong>{effortShortLabel(displayed, zh, defaultIsAuto)}</strong>
    </div>
    <div ref={trackRef} className="unified-runtime-seg" role="group" aria-label={zh ? '思考力度' : 'Reasoning effort'}>
      <span ref={thumb} className="unified-runtime-seg-thumb" aria-hidden="true" />
      {levels.map(level => <button
        key={level}
        type="button"
        aria-pressed={level === displayed}
        disabled={disabled}
        onClick={() => { if (!disabled && level !== effort) void onChange(level); }}
      >{effortShortLabel(level, zh, defaultIsAuto)}</button>)}
      <input
        ref={sliderRef}
        className="reasoning-effort-slider"
        type="range"
        min={0}
        max={100}
        step={1}
        tabIndex={-1}
        disabled={disabled}
        defaultValue={selectedValue}
        aria-label={zh ? '思考强度' : 'Reasoning effort'}
        aria-valuetext={effortLabel(displayed, zh, defaultIsAuto)}
        onInput={event => { edited.current = true; cancelled.current = false; setDirty(true); setDragValue(Number(event.currentTarget.value)); }}
        onChange={event => { edited.current = true; cancelled.current = false; setDirty(true); setDragValue(Number(event.currentTarget.value)); }}
        onKeyDown={event => {
          if (event.key === 'Escape' && !isImeKey(event) && edited.current) {
            event.preventDefault();
            event.stopPropagation();
            cancelled.current = true;
            edited.current = false;
            setDirty(false);
            setDragValue(selectedValue);
          }
        }}
        onKeyUp={event => {
          if (isImeKey(event) || event.defaultPrevented) return;
          if (event.key.startsWith('Arrow') || event.key === 'Home' || event.key === 'End') commit(Number(event.currentTarget.value));
        }}
        onBlur={event => commit(Number(event.currentTarget.value))}
      />
    </div>
  </div>;
}

export function UnifiedRuntimeModelCapsule({
  engines, currentEngineId, modelGroups, selectedModelId, modelLabel, externalDefault, engineName, kind,
  effort, effortLevels, onEffortChange, fastMode = false, fastAvailable = false, onFastModeChange,
  locked, history, allowHandoff, destinationId, selectionEnabled, unavailableDiagnostic = null, disabled = false, busy = false,
  zh, feedback, modelNotice, onCommit, onManage, onOpened,
}: {
  readonly engines: readonly CapsuleEngineChoice[];
  readonly currentEngineId?: string;
  readonly modelGroups: readonly CapsuleModelGroup[];
  readonly selectedModelId: string;
  readonly modelLabel: string;
  readonly externalDefault: boolean;
  readonly engineName: string;
  readonly kind: ExecutorKind;
  readonly effort: EffortLevel;
  readonly effortLevels: readonly EffortLevel[];
  readonly onEffortChange?: (level: EffortLevel) => void | Promise<unknown>;
  readonly fastMode?: boolean;
  readonly fastAvailable?: boolean;
  readonly onFastModeChange?: (enabled: boolean) => void;
  readonly locked: boolean;
  readonly history: boolean;
  readonly allowHandoff: boolean;
  readonly destinationId?: string;
  readonly selectionEnabled: boolean;
  readonly unavailableDiagnostic?: string | null;
  readonly disabled?: boolean;
  readonly busy?: boolean;
  readonly zh: boolean;
  readonly feedback?: ReactNode;
  readonly modelNotice?: ReactNode;
  readonly onCommit: (commit: CapsuleCommit) => void | Promise<string | void>;
  readonly onManage?: (trigger?: HTMLElement) => void;
  readonly onOpened?: () => void;
}) {
  const panelId = useId();
  const resultsId = useId();
  const triggerRef = useRef<HTMLButtonElement>(null);
  const popRef = useRef<HTMLDivElement>(null);
  const stageRef = useRef<HTMLDivElement>(null);
  const headRef = useRef<HTMLDivElement>(null);
  const footRef = useRef<HTMLDivElement>(null);
  const mainPaneRef = useRef<HTMLDivElement>(null);
  const enginePaneRef = useRef<HTMLDivElement>(null);
  const [open, setOpen] = useState(false);
  const [view, setView] = useState<'main' | 'engines'>('main');
  const [mainQuery, setMainQuery] = useState('');
  const [dirQuery, setDirQuery] = useState('');
  const [filter, setFilter] = useState<'all' | 'ready'>('all');
  const [activeHit, setActiveHit] = useState(0);
  const [error, setError] = useState('');
  const [displayedEffort, setDisplayedEffort] = useState(effort);
  const [swap, setSwap] = useState(false);
  const [recent, setRecent] = useState<string[]>(() => readRecentEngines(browserStorage()));
  const [pending, setPending] = useState<{ engineId: string; modelId?: string } | null>(null);
  const [cardOpen, setCardOpen] = useState(false);
  const cardTimer = useRef<number | null>(null);
  const labelRef = useRef(modelLabel);
  const viewRef = useRef(view);
  const queryRef = useRef(mainQuery);
  viewRef.current = view;
  queryRef.current = mainQuery;
  const showEffort = effortLevels.length > 1 && Boolean(onEffortChange);
  const defaultIsAuto = kind !== 'peer' || effortLevels.includes('medium');
  const visibleLabel = triggerLabel(engineName, modelLabel, externalDefault);
  const title = triggerTitle(engineName, externalDefault ? (zh ? '引擎默认模型' : 'Engine default model') : modelLabel, showEffort ? effortShortLabel(displayedEffort, zh, defaultIsAuto) : undefined);
  const lockedLabel = `${engineName} · ${zh ? '已锁定' : 'Locked'}`;
  const search = useMemo(() => searchEngines(engines, mainQuery), [engines, mainQuery]);
  const hits = useMemo(() => [...search.pairs, ...search.engines], [search]);
  const directory = useMemo(() => filterDirectory(engines, dirQuery, filter === 'ready', recent), [engines, dirQuery, filter, recent]);
  const readyCount = engines.filter(engine => engine.ready).length;
  const filterTrack = useRef<HTMLDivElement>(null);
  const filterThumb = useSlidingThumb(filterTrack, `${view}:${filter}:${readyCount}:${engines.length}`);
  const showDisplay = useCallback((level: EffortLevel) => {
    setDisplayedEffort(current => current === level ? current : level);
  }, []);

  useEffect(() => { setDisplayedEffort(current => current === effort ? current : effort); }, [effort]);
  useEffect(() => {
    if (labelRef.current === modelLabel) return;
    labelRef.current = modelLabel;
    setSwap(true);
    const timer = window.setTimeout(() => setSwap(false), 200);
    return () => window.clearTimeout(timer);
  }, [modelLabel]);
  useEffect(() => { setActiveHit(0); }, [mainQuery]);
  useEffect(() => { if (disabled) setOpen(false); }, [disabled]);
  useEffect(() => () => { if (cardTimer.current) window.clearTimeout(cardTimer.current); }, []);

  const concealCard = useCallback(() => {
    setCardOpen(false);
    if (cardTimer.current) window.clearTimeout(cardTimer.current);
    cardTimer.current = window.setTimeout(() => setPending(null), 240);
  }, []);
  const revealCard = useCallback((next: { engineId: string; modelId?: string }) => {
    if (cardTimer.current) window.clearTimeout(cardTimer.current);
    setPending(next);
    setCardOpen(true);
  }, []);
  const remember = useCallback((id: string) => {
    const next = rememberEngine(readRecentEngines(browserStorage()), id);
    writeRecentEngines(browserStorage(), next);
    setRecent(next);
  }, []);

  useEffect(() => {
    if (!open || !currentEngineId) return;
    remember(currentEngineId);
  }, [open, currentEngineId, remember]);

  const place = useCallback(() => {
    const trigger = triggerRef.current;
    const pop = popRef.current;
    if (!trigger || !pop) return;
    const width = Math.min(338, window.innerWidth - 32);
    const rect = trigger.getBoundingClientRect();
    const left = Math.max(16, Math.min(rect.right - width, window.innerWidth - width - 16));
    pop.style.width = `${width}px`;
    pop.style.left = `${left}px`;
    pop.style.right = 'auto';
    pop.style.bottom = `${window.innerHeight - rect.top + 10}px`;
    pop.style.top = 'auto';
    pop.style.maxHeight = `${Math.min(580, Math.max(180, rect.top - 16))}px`;
  }, []);

  useLayoutEffect(() => {
    if (!open) return;
    place();
    const stage = stageRef.current;
    const pane = view === 'main' ? mainPaneRef.current : enginePaneRef.current;
    const head = headRef.current;
    const foot = footRef.current;
    const apply = () => {
      const pop = popRef.current;
      const panel = pop?.querySelector<HTMLElement>('.model-selection-panel');
      if (!stage || !pane || !pop || !panel || !head || !foot) return;
      const max = Number.parseFloat(pop.style.maxHeight) || 580;
      const panelStyle = getComputedStyle(panel);
      const padding = Number.parseFloat(panelStyle.paddingTop) + Number.parseFloat(panelStyle.paddingBottom);
      const border = pop.offsetHeight - pop.clientHeight;
      const available = Math.max(72, max - border - padding - head.offsetHeight - foot.offsetHeight);
      const next = `${Math.min(pane.scrollHeight, available)}px`;
      if (stage.style.height !== next) stage.style.height = next;
    };
    apply();
    const observer = new ResizeObserver(apply);
    if (pane) observer.observe(pane);
    if (head) observer.observe(head);
    if (foot) observer.observe(foot);
    const later = window.setTimeout(apply, 230);
    window.addEventListener('resize', place);
    window.addEventListener('scroll', place, true);
    return () => {
      observer?.disconnect();
      window.clearTimeout(later);
      window.removeEventListener('resize', place);
      window.removeEventListener('scroll', place, true);
    };
  }, [open, view, cardOpen, mainQuery, dirQuery, filter, engines, modelGroups, effortLevels, error, pending, place]);

  useInteractionLayer(open, {
    roots: [popRef],
    trigger: triggerRef,
    outside: true,
    dismissOnTab: true,
    closeOnTriggerRemoval: true,
    onClose: () => setOpen(false),
    onEscape: () => {
      if (viewRef.current === 'engines') {
        setView('main');
        concealCard();
        return true;
      }
      if (queryRef.current) {
        setMainQuery('');
        return true;
      }
      return false;
    },
  });

  async function commit(next: CapsuleCommit, close: boolean) {
    setError('');
    const failure = await onCommit(next);
    if (failure) {
      setError(failure);
      return;
    }
    if (next.type === 'engine') remember(next.engineId);
    if (close) setOpen(false);
  }

  function pickEngine(engineId: string, modelId?: string) {
    const engine = engines.find(item => item.id === engineId);
    if (engine && !engine.selectable) return;
    const decision = resolveEnginePick(locked || history, currentEngineId, engineId);
    if (decision.type === 'same') {
      concealCard();
      setView('main');
      setMainQuery('');
      if (modelId && modelId !== selectedModelId && selectionEnabled) void commit({ type: 'model', modelId }, false);
      return;
    }
    if (decision.type === 'confirm') {
      revealCard({ engineId, modelId });
      return;
    }
    concealCard();
    setView('main');
    setMainQuery('');
    void commit({ type: 'engine', engineId, modelId }, false);
  }

  function onSearchKey(event: KeyboardEvent<HTMLInputElement>) {
    if (isImeKey(event)) return;
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      setActiveHit(index => {
        if (!hits.length) return 0;
        const next = event.key === 'ArrowDown' ? index + 1 : index - 1;
        return (next + hits.length) % hits.length;
      });
    } else if (event.key === 'Enter') {
      event.preventDefault();
      const hit = hits[activeHit];
      if (hit) pickEngine(hit.engineId, hit.modelId);
    }
  }

  const target = pending ? engines.find(engine => engine.id === pending.engineId) : undefined;
  const targetModel = target?.models.find(model => model.id === pending?.modelId) ?? target?.models[0];
  const blankLabel = blankConversationLabel(zh);

  const modelList = <div className="unified-runtime-scroll unified-runtime-models" role="listbox" aria-label={zh ? '模型' : 'Models'}>
    {modelGroups.map(group => <div key={group.id}>
      {modelGroups.length > 1 ? <div className="unified-runtime-group pa-dropdown-heading">{group.label}</div> : null}
      {group.models.map(model => {
        const selected = model.id === selectedModelId;
        return <button
          key={model.id}
          type="button"
          role="option"
          className="unified-runtime-row unified-runtime-model"
          aria-selected={selected}
          aria-disabled={!selectionEnabled || model.disabled || busy || undefined}
          aria-label={model.label}
          onClick={() => {
            if (!selectionEnabled || model.disabled || busy || model.id === selectedModelId) return;
            void commit({ type: 'model', modelId: model.id }, false);
          }}
        >
          <span className="pa-dropdown-item-label">{model.label}</span>
          {selected ? <PeerIcon name="check" size={14} className="unified-runtime-check motion-check-pop" /> : null}
        </button>;
      })}
    </div>)}
  </div>;

  const currentEngine = engines.find(engine => engine.id === currentEngineId);

  function renderHits(items: readonly CapsuleSearchHit[], offset: number) {
    return items.map((hit, index) => {
      const position = offset + index;
      const engine = engines.find(item => item.id === hit.engineId);
      return <button
        key={`${hit.kind}:${hit.engineId}:${hit.modelId ?? ''}`}
        id={`${resultsId}-${position}`}
        type="button"
        role="option"
        className={`unified-runtime-hit${position === activeHit ? ' is-active' : ''}`}
        aria-selected={position === activeHit}
        onMouseEnter={() => setActiveHit(position)}
        onClick={() => pickEngine(hit.engineId, hit.modelId)}
      >
        <ExecutorIcon kind={engine?.kind ?? 'peer'} manifestId={engine?.manifestId} size={14} />
        <span className="unified-runtime-hit-copy">
          <span className="unified-runtime-hit-title">{hit.title}</span>
          <span className="unified-runtime-hit-subtitle">{hit.kind === 'pair' ? (zh ? `${hit.subtitle} · 一步直达` : `${hit.subtitle} · one step`) : hit.subtitle}</span>
        </span>
      </button>;
    });
  }

  function renderEngine(engine: CapsuleEngineChoice) {
    return <button
      key={engine.id}
      type="button"
      role="option"
      className="unified-runtime-row"
      aria-selected={engine.id === currentEngineId}
      aria-disabled={engine.selectable ? undefined : true}
      onClick={() => pickEngine(engine.id)}
    >
      <span className={`unified-runtime-status${engine.ready ? ' is-ready' : ''}`} aria-hidden="true" />
      <ExecutorIcon kind={engine.kind} manifestId={engine.manifestId} size={16} />
      <span className="unified-runtime-row-copy">
        <span className="pa-dropdown-item-label">{engine.name}</span>
        <small className="pa-dropdown-item-hint">{engine.subtitle}</small>
      </span>
      <span className="unified-runtime-count">{engine.modelCount}</span>
    </button>;
  }

  const popover = <div
    ref={popRef}
    id={panelId}
    className="model-selection-popover unified-runtime-pop"
    data-surface-state={open ? 'open' : 'closed'}
    data-view={view}
    aria-hidden={open ? undefined : true}
    inert={open ? undefined : true}
  >
    <div className="model-selection-panel" role="dialog" aria-label={zh ? '执行引擎与模型' : 'Engine and model'}>
      <div ref={headRef} className="unified-runtime-head">
        <div hidden={view !== 'main'}>
          <div className="unified-runtime-search">
            <PeerIcon name="search" size={13} />
            <input
              type="text"
              value={mainQuery}
              placeholder={zh ? `搜索 ${engines.length} 个执行引擎或模型…` : `Search ${engines.length} engines or models…`}
              aria-label={zh ? '搜索执行引擎或模型' : 'Search engines or models'}
              aria-controls={resultsId}
              aria-activedescendant={hits.length ? `${resultsId}-${activeHit}` : undefined}
              role="combobox"
              aria-expanded={mainQuery.length > 0}
              aria-autocomplete="list"
              onChange={event => setMainQuery(event.target.value)}
              onKeyDown={onSearchKey}
            />
            {mainQuery ? <button type="button" className="unified-runtime-icon-button" aria-label={zh ? '清除搜索' : 'Clear search'} onClick={() => setMainQuery('')}><PeerIcon name="close" size={12} /></button> : null}
          </div>
          {unavailableDiagnostic != null && !mainQuery ? <div className="unified-runtime-catalog-note" role="status">
            <p>{unavailableRuntimeNote(unavailableDiagnostic, zh)}</p>
            {allowHandoff ? <div className="unified-runtime-catalog-actions">
              <button type="button" className="unified-runtime-action" onClick={() => void commit({ type: 'dialog', action: 'handoff' }, true)}>
                <PeerIcon name="refresh" size={14} />
                <span className="pa-dropdown-item-label">{zh ? '交接上下文到新对话…' : 'Hand off context to a new chat…'}</span>
              </button>
            </div> : null}
          </div> : null}
        </div>
        <div hidden={view !== 'engines'}>
          <button type="button" className="unified-runtime-back" onClick={() => { concealCard(); setView('main'); }}>
            <PeerIcon name="chevronLeft" size={14} />
            <span>{zh ? '选择执行引擎' : 'Choose an engine'}</span>
          </button>
          <div ref={filterTrack} className="unified-runtime-seg" role="group" aria-label={zh ? '引擎筛选' : 'Engine filter'}>
            <span ref={filterThumb} className="unified-runtime-seg-thumb" aria-hidden="true" />
            <button type="button" aria-pressed={filter === 'all'} onClick={() => setFilter('all')}>{zh ? `全部 ${engines.length}` : `All ${engines.length}`}</button>
            <button type="button" aria-pressed={filter === 'ready'} onClick={() => setFilter('ready')}>{zh ? '已就绪' : 'Ready'}</button>
          </div>
          <div className="unified-runtime-dir-search">
            <PeerIcon name="search" size={13} />
            <input
              type="text"
              value={dirQuery}
              placeholder={zh ? '按名称、账号别名、协议或模型筛选…' : 'Filter by name, account, protocol, or model…'}
              aria-label={zh ? '筛选执行引擎' : 'Filter engines'}
              onChange={event => setDirQuery(event.target.value)}
            />
            {dirQuery ? <button type="button" className="unified-runtime-icon-button" aria-label={zh ? '清除筛选' : 'Clear filter'} onClick={() => setDirQuery('')}><PeerIcon name="close" size={12} /></button> : null}
          </div>
        </div>
      </div>
      <div ref={stageRef} className="unified-runtime-stage" data-view={view}>
        <div ref={mainPaneRef} className="unified-runtime-pane unified-runtime-pane-main" data-pane="main" inert={view === 'main' ? undefined : true} aria-hidden={view === 'main' ? undefined : true}>
          {mainQuery ? <div id={resultsId} className="unified-runtime-scroll" role="listbox" aria-label={zh ? '搜索结果' : 'Search results'}>
            {search.pairs.length ? <div className="unified-runtime-heading pa-dropdown-heading">{zh ? '引擎 + 模型一步直达' : 'Engine and model'}</div> : null}
            {renderHits(search.pairs, 0)}
            {search.engines.length ? <div className="unified-runtime-heading">{zh ? '执行引擎' : 'Engines'}</div> : null}
            {renderHits(search.engines, search.pairs.length)}
            {!hits.length ? <p className="unified-runtime-empty">{zh ? `未找到「${mainQuery}」` : `No results for “${mainQuery}”`}</p> : null}
          </div> : <>
            <button type="button" className="unified-runtime-engine" onClick={() => { concealCard(); setView('engines'); }}>
              <ExecutorIcon kind={kind} manifestId={currentEngine?.manifestId} size={16} />
              <span className="unified-runtime-engine-copy">
                <span className="unified-runtime-engine-name">
                  {engineName}
                  {locked ? <PeerIcon name="lock" size={11} className="unified-runtime-lock" /> : null}
                </span>
                <small className="pa-dropdown-item-hint">{currentEngine?.subtitle}{locked ? (zh ? ' · 本对话已绑定' : ' · Locked to this chat') : ''}</small>
              </span>
              <span className="unified-runtime-engine-go">{zh ? `切换（${engines.length}）` : `Switch (${engines.length})`}<PeerIcon name="chevronRight" size={13} /></span>
            </button>
            {modelList}
            {modelNotice}
          </>}
        </div>
        <div ref={enginePaneRef} className="unified-runtime-pane unified-runtime-pane-engines" data-pane="engines" inert={view === 'engines' ? undefined : true} aria-hidden={view === 'engines' ? undefined : true}>
          <div className="unified-runtime-scroll" role="listbox" aria-label={zh ? '执行引擎' : 'Engines'}>
            {directory.recent.length ? <div className="unified-runtime-heading pa-dropdown-heading">{zh ? '最近使用' : 'Recent'}</div> : null}
            {directory.recent.map(renderEngine)}
            {directory.rest.length ? <div className="unified-runtime-heading pa-dropdown-heading">{zh ? '全部执行引擎' : 'All engines'}</div> : null}
            {directory.rest.map(renderEngine)}
            {!directory.recent.length && !directory.rest.length ? <p className="unified-runtime-empty">{zh ? '没有匹配的执行引擎' : 'No matching engines'}</p> : null}
          </div>
        </div>
      </div>
      <div ref={footRef} className="unified-runtime-foot">
        <div hidden={view !== 'main'}>
          {showEffort ? <CapsuleEffort effort={effort} levels={effortLevels} zh={zh} defaultIsAuto={defaultIsAuto} disabled={!selectionEnabled || busy} onChange={level => onEffortChange?.(level)} onDisplay={showDisplay} /> : null}
          {fastAvailable && onFastModeChange ? <RequestChannelToggle fastMode={fastMode} isZh={zh} disabled={!selectionEnabled || busy} onChange={onFastModeChange} /> : null}
          {locked ? <div className="unified-runtime-actions">
            {allowHandoff ? <button type="button" role="option" className="unified-runtime-action" onClick={() => void commit({ type: 'dialog', action: 'handoff' }, true)}>
              <PeerIcon name="refresh" size={14} />
              <span className="pa-dropdown-item-label">{handoffActionLabel(zh)}</span>
              <small className="pa-dropdown-item-hint">{zh ? '新开对话' : 'New chat'}</small>
            </button> : null}
            <button type="button" role="option" className="unified-runtime-action" onClick={() => void commit({ type: 'dialog', action: 'blank' }, true)}>
              <PeerIcon name="plus" size={14} />
              <span className="pa-dropdown-item-label">{blankLabel}</span>
              <small className="pa-dropdown-item-hint">{zh ? '不带历史' : 'Empty chat'}</small>
            </button>
            {destinationId ? <button type="button" className="unified-runtime-action" onClick={() => void commit({ type: 'open', conversationId: destinationId }, true)}>
              <PeerIcon name="chevronRight" size={14} />
              <span className="pa-dropdown-item-label">{zh ? '打开承接对话' : 'Open the handoff chat'}</span>
            </button> : null}
          </div> : null}
          <div className="unified-runtime-sep" aria-hidden="true" />
          <button type="button" className="unified-runtime-link" onClick={() => { setOpen(false); onManage?.(triggerRef.current ?? undefined); }}>
            <span>{zh ? '管理执行引擎与模型' : 'Manage engines and models'}</span>
            <span className="unified-runtime-link-go"><PeerIcon name="chevronRight" size={12} /></span>
          </button>
          {feedback}
        </div>
        <div hidden={view !== 'engines'}>
          <div className="unified-runtime-sep" aria-hidden="true" />
          <button type="button" className="unified-runtime-link" onClick={() => { setOpen(false); onManage?.(triggerRef.current ?? undefined); }}>
            <span>{zh ? '在设置中管理全部引擎' : 'Manage all engines in Settings'}</span>
            <span className="unified-runtime-link-go"><PeerIcon name="chevronRight" size={12} /></span>
          </button>
        </div>
        <div className={`unified-runtime-collapse${cardOpen ? ' is-open' : ''}`}>
          <div className="unified-runtime-collapse-inner">
            {pending && target ? <div className="unified-runtime-card">
              <p>{zh ? '此对话已绑定当前引擎。换到 ' : 'This chat is bound to its engine. Switch to '}<strong>{target.name}</strong>{targetModel ? <> · <strong>{targetModel.label}</strong></> : null}{zh ? ' 需要新开对话。' : ' starts a new chat.'}</p>
              <div className="unified-runtime-card-actions">
                {allowHandoff ? <button type="button" className="is-primary" onClick={() => void commit({ type: 'dialog', action: 'handoff', engineId: target.id }, true)}>{zh ? '带上下文交接' : 'Hand off with context'}</button> : null}
                <button type="button" onClick={() => void commit({ type: 'dialog', action: 'blank', engineId: target.id }, true)}>{zh ? '新开空白对话' : 'New blank chat'}</button>
                <button type="button" className="is-cancel" onClick={concealCard}>{zh ? '取消' : 'Cancel'}</button>
              </div>
            </div> : null}
          </div>
        </div>
        {error ? <p className="unified-runtime-error bot-model-error" role="alert">{error}</p> : null}
      </div>
    </div>
  </div>;

  return <div className={`unified-runtime-anchor${locked ? ' bot-locked-runtime' : ''}`}>
    <button
      ref={triggerRef}
      type="button"
      className="model-selection-trigger unified-runtime-trigger"
      aria-label={locked ? lockedLabel : (zh ? '对话引擎' : 'Conversation engine')}
      title={title}
      aria-haspopup="dialog"
      aria-expanded={open}
      aria-controls={panelId}
      disabled={disabled}
      aria-busy={busy || undefined}
      onClick={() => {
        if (disabled) return;
        setOpen(value => {
          if (value) return false;
          setView('main');
          setError('');
          onOpened?.();
          return true;
        });
      }}
    >
      <ExecutorIcon kind={kind} manifestId={currentEngine?.manifestId} size={14} />
      <span className={`model-selection-trigger-label${swap ? ' motion-label-swap' : ''}`}>{visibleLabel}</span>
      {showEffort ? <span className="unified-runtime-dot" aria-hidden="true" /> : null}
      {showEffort ? <span className="model-selection-trigger-effort">
        {effortLevels.map(level => <span key={level} className={level === displayedEffort ? undefined : 'is-reserve'} aria-hidden={level === displayedEffort ? undefined : true}>{effortShortLabel(level, zh, defaultIsAuto)}</span>)}
      </span> : null}
      <PeerIcon name="chevronDown" size={12} className="unified-runtime-chevron" />
    </button>
    {open ? createPortal(popover, document.body) : null}
  </div>;
}
