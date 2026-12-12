import { useId, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { createPortal } from 'react-dom';
import { PEER_ROUTING_RUNTIME, routingRuntimeId, type KnownModelReasoningEffort, type ModelReasoningEffort, type RoutingRuntimeOption, type RoutingTargetBinding } from '@peer-agent/protocol';
import { ExecutorIcon } from '../../../project-agent/ExecutorIcon';
import { Switch } from '../../../ui/boolean-controls';
import { PeerIcon } from '../../../ui/icons';
import { useInteractionLayer } from '../../hooks/useInteractionLayer';
import { routingModel, routingPickerDirectory, routingPickerEfforts, routingPickerSelection } from './routingTargetPickerState';

const effortLabels: Record<KnownModelReasoningEffort, readonly [string, string]> = {
  off: ['关闭', 'Off'],
  none: ['无', 'None'],
  minimal: ['极低', 'Minimal'],
  low: ['低', 'Low'],
  medium: ['中', 'Medium'],
  default: ['默认', 'Default'],
  high: ['高', 'High'],
  xhigh: ['超高', 'Extra high'],
  max: ['最大', 'Max'],
};

export function routingEffortLabel(effort: ModelReasoningEffort, zh: boolean, _compact = false, standard = false) {
  if (effort === 'default' && standard) return zh ? '标准' : 'Standard';
  const known = effortLabels[effort as KnownModelReasoningEffort];
  return known ? known[zh ? 0 : 1] : effort;
}

export function RoutingTargetLabel({ value, runtimes, zh, resolvedLabel, showEffort = true }: {
  value: RoutingTargetBinding;
  runtimes: readonly RoutingRuntimeOption[];
  zh: boolean;
  resolvedLabel?: string;
  showEffort?: boolean;
}) {
  const id = routingRuntimeId(value);
  const runtime = runtimes.find((item) => item.instanceId === id);
  const model = routingModel(runtime, value.modelId);
  const effort = value.reasoningEffort ?? model?.defaultReasoningEffort;
  const label = resolvedLabel ?? (model?.id === 'default' && zh ? '引擎默认模型' : model?.label ?? value.modelId);
  return <>
    <span className="routing-picker-left">
      <ExecutorIcon kind={runtime?.kind ?? (id === PEER_ROUTING_RUNTIME ? 'peer' : 'acp')} manifestId={runtime?.manifestId} size={15} />
      <span className="routing-picker-engine-name">{runtime?.displayName ?? id}</span>
      {label ? <span className="routing-picker-model-name">{label}</span> : null}
    </span>
    {showEffort && effort && (model ? model.reasoningEffortLevels?.includes(effort) : Boolean(value.reasoningEffort)) ?
      <span className="routing-picker-effort-tag">{routingEffortLabel(effort, zh, false, model ? !model.reasoningEffortLevels?.includes('medium') : false)}</span> : null}
    {showEffort && value.fastMode && model?.supportsFastMode ?
      <span className="routing-picker-effort-tag">{zh ? '快速' : 'Fast'}</span> : null}
  </>;
}

export function RoutingTargetPicker({ value, runtimes, probingIds, zh, label, peerOnly = false, vision = false, disabled, variant = 'primary', children, onSelect }: {
  value?: RoutingTargetBinding;
  runtimes: readonly RoutingRuntimeOption[];
  probingIds?: ReadonlySet<string>;
  zh: boolean;
  label: string;
  peerOnly?: boolean;
  vision?: boolean;
  disabled?: boolean;
  variant?: 'primary' | 'resolved' | 'add';
  children?: ReactNode;
  onSelect: (target: RoutingTargetBinding) => void;
}) {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState('');
  const [engine, setEngine] = useState('');
  const [draft, setDraft] = useState<RoutingTargetBinding>();
  const trigger = useRef<HTMLButtonElement>(null);
  const popover = useRef<HTMLDivElement>(null);
  const search = useRef<HTMLInputElement>(null);
  const id = useId();
  const directory = routingPickerDirectory(runtimes, query, peerOnly, vision);
  const active = directory.find((runtime) => runtime.instanceId === engine)
    ?? directory.find((runtime) => runtime.ready) ?? directory[0];
  const selected = active?.instanceId === routingRuntimeId(draft) && draft ? routingModel(active, draft.modelId) : undefined;
  const effortChoices = routingPickerEfforts(selected);
  const requestedEffort = draft?.reasoningEffort ?? null;
  const displayedEffort = effortChoices.includes(requestedEffort) ? requestedEffort : null;
  const activeProbing = Boolean(active && !active.ready && probingIds?.has(active.instanceId));
  const savedUnprobedModelId = activeProbing && draft && routingRuntimeId(draft) === active?.instanceId
    && draft.modelId && draft.modelId !== 'default'
    ? draft.modelId
    : undefined;
  const modelGroups = new Map<string, NonNullable<typeof active>['models']>();
  for (const model of active?.models ?? []) {
    const name = model.providerName || '';
    modelGroups.set(name, [...(modelGroups.get(name) ?? []), model]);
  }
  useInteractionLayer(open, {
    roots: [popover], trigger, outside: true, dismissOnTab: true, restoreFocusOnOutside: true,
    closeOnTriggerRemoval: true, onClose: () => setOpen(false),
    onEnter: () => search.current?.focus({ preventScroll: true }),
  });
  useLayoutEffect(() => {
    if (!open) return;
    const place = () => {
      const anchor = trigger.current?.getBoundingClientRect();
      const panel = popover.current;
      if (!anchor || !panel) return;
      const left = Math.max(12, Math.min(anchor.left, window.innerWidth - panel.offsetWidth - 12));
      const below = anchor.bottom + 6;
      const top = below + panel.offsetHeight <= window.innerHeight - 12
        ? below : Math.max(12, anchor.top - panel.offsetHeight - 6);
      panel.style.left = `${left}px`;
      panel.style.top = `${top}px`;
    };
    const observer = new ResizeObserver(place);
    if (popover.current) observer.observe(popover.current);
    place();
    window.addEventListener('resize', place);
    window.addEventListener('scroll', place, true);
    return () => {
      observer.disconnect();
      window.removeEventListener('resize', place);
      window.removeEventListener('scroll', place, true);
    };
  }, [open]);

  function finish(target: RoutingTargetBinding) {
    setOpen(false);
    onSelect(target);
  }

  return <>
    <button type="button" ref={trigger} disabled={disabled} aria-label={label} aria-haspopup="dialog"
      aria-expanded={open} aria-controls={open ? id : undefined} data-routing-trigger={variant}
      className={variant === 'add' ? 'routing-add-fallback-btn' : `routing-picker-trigger is-${variant}`}
      onClick={() => {
        if (!open) {
          setQuery('');
          setEngine(routingRuntimeId(value));
          setDraft(value);
        }
        setOpen(!open);
      }}>
      {children ?? (value ? <RoutingTargetLabel value={value} runtimes={runtimes} zh={zh} /> : label)}
      {variant !== 'add' ? <PeerIcon name="chevronDown" size={13} className="routing-chevron" /> : null}
    </button>
    {open ? createPortal(
      <div id={id} ref={popover} role="dialog" aria-label={label} className="routing-picker-popover is-open">
        <label className="routing-pop-search">
          <PeerIcon name="search" size={14} />
          <input ref={search} value={query} onChange={(event) => setQuery(event.target.value)}
            placeholder={zh ? '搜索引擎或模型，如 Codex、Claude、DeepSeek…' : 'Search engines, models or providers…'}
            aria-label={zh ? '搜索引擎或模型' : 'Search engines or models'} />
        </label>
        <div className="routing-pop-body">
          <div className="routing-pop-engines" aria-label={zh ? '执行引擎' : 'Execution engines'}>
            <div className="routing-pop-col-title">{zh ? '执行引擎' : 'Execution engines'}</div>
            {directory.map((runtime) => {
              const runtimeProbing = !runtime.ready && Boolean(probingIds?.has(runtime.instanceId));
              return <button type="button" key={runtime.instanceId}
                className={`routing-pop-engine-item${runtime.instanceId === active?.instanceId ? ' is-selected' : ''}`}
                aria-pressed={runtime.instanceId === active?.instanceId}
                aria-disabled={!runtime.ready && !runtimeProbing} title={runtime.subtitle} onClick={() => setEngine(runtime.instanceId)}>
                <span className="routing-pop-engine-left">
                  <ExecutorIcon kind={runtime.kind} manifestId={runtime.manifestId} size={15} />
                  <span className="name">{runtime.displayName}</span>
                </span>
                <PeerIcon name="statusDot" size={6} className={`routing-pop-status-dot ${runtime.ready ? 'ready' : 'off'}`} />
              </button>;
            })}
          </div>
          <div className="routing-pop-models" aria-label={zh ? '可用模型' : 'Available models'}>
            <div className="routing-pop-col-title">{zh ? '可用模型' : 'Available models'}</div>
            {active && active.ready ? [...modelGroups].map(([provider, models]) =>
              <div className="routing-pop-model-grouping" key={provider}>
                {provider && <div className="routing-pop-model-group">{provider}</div>}
                {models.map((model) => <button type="button" key={model.id}
                  aria-pressed={selected?.id === model.id}
                  className={`routing-pop-model-item${selected?.id === model.id ? ' is-current' : ''}`}
                  onClick={() => {
                    const choice = routingPickerSelection(active, model, draft);
                    if (choice.confirm) setDraft(choice.target);
                    else finish(choice.target);
                  }}>
                  <span>{model.id === 'default' && zh ? '引擎默认模型' : model.label}</span>
                  {selected?.id === model.id ? <PeerIcon name="check" size={13} /> : null}
                </button>)}
              </div>) : null}
            {activeProbing && savedUnprobedModelId ? (
              <div className="routing-pop-model-grouping">
                <button type="button" aria-pressed="true" className="routing-pop-model-item is-current"
                  onClick={() => { if (draft) finish(draft); }}>
                  <span>{savedUnprobedModelId}</span>
                  <PeerIcon name="check" size={13} />
                </button>
              </div>
            ) : null}
            {activeProbing ? <span className="routing-pop-model-group">
              {zh ? '正在检测可用模型…' : 'Checking available models…'}
            </span> : (!active?.ready || !active.models.length ? <span className="routing-pop-model-group">
              {zh ? '没有可用模型' : 'No available models'}
            </span> : null)}
          </div>
        </div>
        {draft && selected && (effortChoices.length || selected.supportsFastMode) ?
          <div className="routing-pop-effort-bar">
            <div className="routing-pop-effort-left">
              {effortChoices.length ? <>
                <span className="routing-pop-effort-label">{zh ? '思考力度' : 'Reasoning effort'}</span>
                <div className="routing-pop-effort-seg" role="group" aria-label={zh ? '思考力度' : 'Reasoning effort'}>
                  {effortChoices.map((effort) =>
                    <button key={effort ?? '__auto__'} type="button" className="routing-pop-effort-opt"
                      aria-pressed={displayedEffort === effort}
                      onClick={() => setDraft({ ...draft, reasoningEffort: effort })}>
                      {effort ? routingEffortLabel(effort, zh, true, !selected.reasoningEffortLevels?.includes('medium')) : zh ? '默认' : 'Default'}
                    </button>)}
                </div>
              </> : null}
              {selected.supportsFastMode ? <span className="routing-pop-fast">
                <span>{zh ? '快速通道' : 'Fast channel'}</span>
                <Switch checked={draft.fastMode === true} aria-label={zh ? '快速通道' : 'Fast channel'}
                  onCheckedChange={(fastMode) => setDraft({ ...draft, fastMode })} />
              </span> : null}
            </div>
            <button className="routing-pop-done-btn" type="button" onClick={() => finish(draft)}>{zh ? '完成' : 'Done'}</button>
          </div> : null}
      </div>, trigger.current?.closest<HTMLElement>('[data-theme]') ?? document.body,
    ) : null}
  </>;
}
