import { useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import { Renderer, useStateField, type Library, type OpenUIError } from '@openuidev/react-lang';
import { createPeerLibrary, validateState } from '@peer-agent/interactive-content';
import type { InteractiveMaterialProvenance, InteractiveSourceIssue, InteractiveStateValue } from '@peer-agent/protocol';
import { InteractiveRenderContext, peerInteractiveComponents } from './InteractiveComponents';
import type { InteractiveSession } from './interactiveSession';
import { InteractiveDraftPreparation } from './InteractiveDraftPreparation';
import { InteractiveSourceIssues, InteractiveSources } from './InteractiveSources';
import './interactive-results.css';

function StateBridge({ name, value, seen }: { name: string; value: InteractiveStateValue; seen: (key: string, value: unknown) => void }) {
  const binding = useMemo(() => ({ __reactive: 'assign' as const, target: name, expr: { k: 'StateRef' as const, n: '$value' } }), [name]);
  const field = useStateField<unknown>(name, binding);
  useLayoutEffect(() => { seen(name, field.value); if (!Object.is(field.value, value)) field.setValue(value); }, [name, value, field.value, field.setValue, seen]);
  return null;
}
function calculationMessage(code: string, isZh: boolean) {
  if (code === 'interactive_state_protected') return isZh ? '凭据或原生权限载荷不能保存为试算条件。请移除这些内容；原确认条件仍保留。' : 'Credentials or native permission payloads cannot be saved as trial conditions. Remove them; your confirmed conditions are preserved.';
  if (code === 'input_incomplete') return isZh ? '输入尚未完成。完成输入后更新计算，当前草稿会保留。' : 'Finish the input to update the calculation. Your draft is preserved.';
  if (code === 'division_by_zero') return isZh ? '当前条件包含除以零，无法计算。请调整条件。' : 'These conditions divide by zero. Adjust the inputs.';
  return isZh ? '当前条件无法计算。请调整条件或恢复初始条件。' : 'These conditions cannot be calculated. Adjust or reset the inputs.';
}
/** Public SDK Renderer with Peer components, governed state requests and static error recovery. */
export function InteractiveSurface({ session, provenance, sourceIssues, isZh, inline = false, onReady }: { readonly session: InteractiveSession; readonly provenance: readonly InteractiveMaterialProvenance[];
  readonly sourceIssues?: readonly InteractiveSourceIssue[]; readonly isZh: boolean; readonly inline?: boolean; readonly onReady?: () => void }) {
  const descriptionId = useId();
  const state = useSyncExternalStore(session.subscribe, session.snapshot, session.snapshot);
  const [seenValues, setSeen] = useState<Record<string, unknown>>({}), [sdkErrors, setSdkErrors] = useState<readonly OpenUIError[]>([]);
  const [mirrorError, setMirrorError] = useState(false);
  const library = useMemo(() => createPeerLibrary({ bindings: session.content.bindings, components: peerInteractiveComponents }) as Library, [session]);
  const initial = useMemo(() => ({ ...session.snapshot().sdkValues }), [session]);
  const seen = useCallback((key: string, value: unknown) => setSeen(old => Object.is(old[key], value) ? old : { ...old, [key]: value }), []);
  const onError = useCallback((errors: OpenUIError[]) => setSdkErrors(errors), []);
  const onStateUpdate = useCallback((raw: Record<string, unknown>) => {
    // SDK notifications are a bounded presentation mirror. Drafts and save requests
    // stay ordered by the controller; an SDK callback is never a save receipt.
    try { const mirrored = validateState(raw as Record<string, InteractiveStateValue>, session.content.stateSchema).values;
      setSeen(mirrored); setMirrorError(false);
    } catch { setMirrorError(true); }
  }, [session]);
  useEffect(() => {
    if (!state.dirty || !state.writer || state.composing) return;
    const timer = setTimeout(() => { void session.flush(); }, 400);
    return () => clearTimeout(timer);
  }, [session, state.values, state.inputDrafts, state.writer, state.composing]);
  const sdkReady = Object.entries(state.sdkValues).every(([key, value]) => Object.is(seenValues[key], value));
  const announced = useRef(false);
  useLayoutEffect(() => { if (sdkReady && !announced.current) { announced.current = true; onReady?.(); } }, [sdkReady, onReady]);
  const error = state.calculationError ?? (mirrorError || sdkReady && sdkErrors.some(error => error.severity !== 'warning') ? 'evaluation_unavailable' : null);
  const readonly = !state.writer || ['writer_lost', 'closing', 'closed'].includes(state.phase);
  // A control can disappear after a state change. Leave reset and recovery available
  // while there are local conditions to restore, including previously saved conditions.
  const showConditions = state.hasAdjustableControls || state.dirty || Object.keys(state.inputDrafts).length > 0
    || Object.entries(session.content.initialValues).some(([key, value]) => !Object.is(state.values[key], value));
  return <section className={`interactive-surface${inline ? ' is-inline' : ''}`} aria-label={session.content.title}
    aria-describedby={state.hasAdjustableControls ? descriptionId : undefined}>
    {showConditions ? <div className="interactive-surface-meta">
      <div className="interactive-toolbar">
        <p className={`interactive-state-badge${state.dirty ? ' is-dirty' : state.confirmed.stateRevision ? ' is-saved' : ''}`} role="status">
          {state.phase === 'saving' ? (isZh ? '正在保存条件…' : 'Saving conditions…') : state.dirty ? (isZh ? '条件尚未保存' : 'Unsaved conditions') : state.confirmed.stateRevision ? (isZh ? '条件已保存' : 'Conditions saved') : (isZh ? '初始条件' : 'Initial conditions')}
        </p>
        <div className="interactive-toolbar-actions">{readonly ? <button type="button" className="ui-button is-compact" disabled={state.phase === 'closed' || state.phase === 'closing'} onClick={() => { void session.acquire(state.saveError === 'interactive_writer_busy' || state.phase === 'writer_lost'); }}>{state.saveError === 'interactive_writer_busy' || state.phase === 'writer_lost' ? (isZh ? '在此接管试算' : 'Continue calculation here') : (isZh ? '开始试算' : 'Start calculation')}</button> : <button type="button" className="ui-button is-compact" disabled={state.composing} onClick={() => session.reset()}>{isZh ? '恢复初始条件' : 'Reset conditions'}</button>}
        {state.saveError || state.dirty ? <button type="button" className="ui-button is-compact" disabled={readonly || state.composing || state.phase === 'saving'} onClick={() => { void session.flush(); }}>{isZh ? '保存条件' : 'Save conditions'}</button> : null}</div>
      </div>
      {state.hasAdjustableControls ? <p id={descriptionId} className="interactive-caption">{isZh ? '模型生成的试算，使用固定材料。下方生成控件仅调整本机试算条件。' : 'Model-generated trial using fixed material. The generated controls below only change local trial conditions.'}</p> : null}
    </div> : null}
    {state.phase === 'closing' ? <p className="interactive-notice" role="status">{isZh ? '还不能确认标签是否已关闭。已保存的输入仍在，可以再关闭一次来确认。' : 'Close confirmation is pending. Saved input is preserved. Close this tab again to check the receipt.'}</p>
      : showConditions && state.saveError ? <p className="interactive-notice" role="alert">{state.saveError === 'interactive_state_protected' ? calculationMessage(state.saveError, isZh) : state.saveError === 'interactive_writer_busy' ? (isZh ? '另一个视图正在修改条件；这里保持只读。接管会使原视图停止保存。' : 'Another view is editing. This view is read-only. Taking over stops saves from the other view.') : state.phase === 'writer_lost' ? (isZh ? '保存身份已失效，当前输入保留。接管后可重试保存。' : 'The writer is no longer current. Your input is preserved. Take over to retry.') : (isZh ? '条件尚未确认保存，当前输入保留。可以重试。' : 'Saving is unconfirmed. Your input is preserved. Retry saving.')}</p> : null}
    {error && error !== state.saveError ? <p className="interactive-notice" role="status">{showConditions ? calculationMessage(error, isZh) : (isZh ? '暂时无法显示已保存的视图。' : 'Unable to display the saved view.')}</p> : null}
    <InteractiveSourceIssues issues={sourceIssues} isZh={isZh} />
    <InteractiveRenderContext.Provider value={{ session, state, showResults: sdkReady && !error, provenance, isZh }}>
      <Renderer.Root response={session.content.program} library={library} initialState={initial} toolProvider={null} publishObservability={false} onError={onError} onStateUpdate={onStateUpdate}>
        {Object.entries(state.sdkValues).map(([key, value]) => <StateBridge key={key} name={key} value={value} seen={seen} />)}
        <Renderer.Content />
      </Renderer.Root>
    </InteractiveRenderContext.Provider>
    {showConditions ? <InteractiveDraftPreparation session={session} isZh={isZh} /> : null}
    <InteractiveSources provenance={provenance} isZh={isZh} />
  </section>;
}
