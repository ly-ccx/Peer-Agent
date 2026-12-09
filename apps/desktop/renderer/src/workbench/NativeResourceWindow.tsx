import { resourceEditRegistry } from './editing/resourceEditRegistry';
import { ResourceFeedbackProvider } from './feedback/ResourceFeedbackContext';
import { useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore } from 'react';
import type { ResourceWindowContext } from '@peer-agent/protocol';
import { PeerIcon, type PeerIconName } from '../ui/icons';
import { useConfirm } from '../app/components/ConfirmProvider';
import { DocumentCopyButton } from './file-preview/DocumentCopyButton';
import { NativeResourceDirectory, NativeResourceDocument } from './NativeResourceRead';
import { NativeResourceComparison } from './NativeResourceComparison';
import { NativeNavigationProvider, useNativeNavigation } from './NativeNavigation';
import { NativeInteractiveResource } from './interactive/InteractiveResource';
import { interactiveSessionRegistry } from './interactive/interactiveSessionRegistry';
import { NativeResourceChromeProvider, useChromeSlot, useNativeWindowFrame } from './nativeResourceChrome';
import './resource-workspace.css';
import './document-reading.css';
import './resource-native-window.css';

export function NativeResourceWindow() {
  useNativeWindowFrame(window.peerResource);
  const [context, setContext] = useState<ResourceWindowContext | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  const [retry, setRetry] = useState(0);
  const isZh = (window.peerResource?.initialLocale || navigator.language).startsWith('zh');
  useEffect(() => {
    let current = true;
    const api = window.peerResource;
    setFailure(null);
    void (async () => {
      if (!api || typeof api.onCheckpointRequest !== 'function' || typeof api.acknowledgeCheckpoint !== 'function') throw new Error('source_unavailable');
      const binding = await api.bootstrap();
      if (!binding.ok) throw new Error(binding.status);
      const ready = await api.ready({ viewId: binding.context.viewId, windowId: binding.context.windowId, generation: binding.context.generation });
      if (!ready.ok) throw new Error(ready.status);
      if (current) setContext(ready.context);
    })().catch(() => { if (current) setFailure(isZh ? '此视图的来源已失效或暂不可用。' : 'The source for this view is unavailable.'); });
    return () => { current = false; };
  }, [retry, isZh]);
  if (context) return <ResourceFeedbackProvider recipient={context.resource.kind !== 'interactive' && window.peerResource?.prepareFeedback ? { workspaceId: context.owner.workspaceId, conversationId: context.owner.conversationId } : null} prepare={feedback => window.peerResource!.prepareFeedback!({ identity: context, feedback })}><NativeNavigationProvider context={context}><NativeResourceSurface context={context} isZh={isZh} /></NativeNavigationProvider></ResourceFeedbackProvider>;
  return <main className="resource-native-shell"><p role={failure ? 'alert' : 'status'}>{failure ?? (isZh ? '正在打开只读视图…' : 'Opening read-only view…')}</p>
    {failure ? <button type="button" className="ui-button" onClick={() => setRetry(value => value + 1)}>{isZh ? '重试' : 'Retry'}</button> : null}</main>;
}

function nativeResourceIcon(kind: ResourceWindowContext['resource']['kind']): PeerIconName {
  if (kind === 'directory') return 'folder';
  if (kind === 'interactive') return 'blocks';
  return 'fileText';
}

function splitResourceTitle(path: string | null, fallback: string) {
  if (!path) return { parent: null as string | null, name: fallback };
  const parts = path.split(/[\\/]/).filter(Boolean);
  const name = parts.pop() || fallback;
  return { parent: parts.length > 0 ? parts[parts.length - 1]! : null, name };
}

function ResourceTitle({ path, title, icon, isZh }: {
  readonly path: string | null;
  readonly title: string;
  readonly icon: PeerIconName;
  readonly isZh: boolean;
}) {
  const [open, setOpen] = useState(false);
  const root = useRef<HTMLDivElement>(null);
  const identity = splitResourceTitle(path, title);
  useEffect(() => {
    if (!open) return undefined;
    const onKey = (event: KeyboardEvent) => { if (event.key === 'Escape') setOpen(false); };
    const onPointer = (event: PointerEvent) => {
      if (!root.current?.contains(event.target as Node)) setOpen(false);
    };
    document.addEventListener('keydown', onKey);
    document.addEventListener('pointerdown', onPointer);
    return () => {
      document.removeEventListener('keydown', onKey);
      document.removeEventListener('pointerdown', onPointer);
    };
  }, [open]);
  const label = <>
    <PeerIcon name={icon} size={14} />
    {identity.parent ? <span className="resource-native-parent">{identity.parent} /</span> : null}
    <h1 className="resource-native-title" title={path ?? title}>{identity.name}</h1>
    {path ? <PeerIcon className={`resource-native-caret${open ? ' is-open' : ''}`} name="chevronDown" size={12} /> : null}
  </>;
  return <div className="resource-native-header-start" ref={root}>
    {path ? <button type="button" className="resource-native-title-trigger" aria-expanded={open} aria-haspopup="dialog" onClick={() => setOpen(value => !value)}>{label}</button>
      : <div className="resource-native-title-trigger is-static">{label}</div>}
    {open && path ? <div className="resource-native-path-popover" role="dialog" aria-label={isZh ? '本地文件路径' : 'Local file path'}>
      <div className="resource-native-path-popover-head">
        <span>{isZh ? '本地文件路径' : 'Local file path'}</span>
        <DocumentCopyButton content={path} className="resource-native-path-copy" label={isZh ? '复制路径' : 'Copy path'} copiedLabel={isZh ? '已复制' : 'Copied'} failedLabel={isZh ? '复制失败' : 'Copy failed'} />
      </div>
      <code>{path}</code>
    </div> : null}
  </div>;
}

function NativeResourceSurface({ context, isZh }: { readonly context: ResourceWindowContext; readonly isZh: boolean }) {
  const [failure, setFailure] = useState<string | null>(null), [returning, setReturning] = useState(false);
  const [discardingReading, setDiscardingReading] = useState(false);
  const [hasActions, setHasActions] = useState(false);
  const confirm = useConfirm();
  const navigation = useNativeNavigation()!;
  const saving = useSyncExternalStore(navigation.subscribe, navigation.snapshot, navigation.snapshot);
  const closeButton = useRef<HTMLButtonElement>(null);
  const [centerEl, bindCenter] = useChromeSlot();
  const [actionsEl, bindActions] = useChromeSlot();
  const [noticesEl, bindNotices] = useChromeSlot();
  useEffect(() => {
    if (!actionsEl) return undefined;
    const sync = () => setHasActions(actionsEl.childElementCount > 0);
    sync();
    const observer = new MutationObserver(sync);
    observer.observe(actionsEl, { childList: true });
    return () => observer.disconnect();
  }, [actionsEl]);
  useLayoutEffect(() => { if (saving.abandoned) closeButton.current?.focus({ preventScroll: true }); }, [saving.abandoned]);
  const identity = { viewId: context.viewId, windowId: context.windowId, generation: context.generation };
  const flush = async () => {
    const editors = resourceEditRegistry(), interactive = interactiveSessionRegistry();
    const saved = await Promise.all([editors?.flushAll() ?? true, interactive?.flushAll() ?? true, navigation.flush()]);
    if (!saved[2]) await interactive?.recheckOwners();
    return saved.every(Boolean) && !editors?.hasUnsafe() && !interactive?.hasUnsafe();
  };
  useEffect(() => window.peerResource?.onCloseBlocked?.(notice => {
    if (notice.identity.viewId !== context.viewId || notice.identity.windowId !== context.windowId || notice.identity.generation !== context.generation) return;
    setFailure(notice.reason === 'save_failed'
      ? (isZh ? '上次关闭时，输入或阅读位置未安全保存，窗口已保留。确认保存后可再次关闭。' : 'The previous close was blocked because input or reading position was not safely saved. Confirm saving, then close again.')
      : (isZh ? '上次关闭未收到保存确认，窗口已保留。可重试关闭。' : 'The previous close did not receive save confirmation. This window is preserved. Retry closing.'));
  }), [context.viewId, context.windowId, context.generation, isZh]);
  const returnToSource = async () => {
    if (returning) return;
    setReturning(true); setFailure(null);
    try { if (!await flush()) { setFailure(isZh ? '输入或阅读位置尚未保存，当前窗口保留。' : 'Input or reading position is not saved. This window is preserved.'); return; } const result = await window.peerResource!.returnToSource(identity); if (!result.ok) setFailure(isZh ? '原会话窗口或来源已不可用。当前阅读保留。' : 'The original conversation window or source is unavailable. Your reading is preserved.');
      else if (result.returnStatus === 'source_tab_closed') setFailure(isZh ? '原标签已关闭，已返回原会话。此窗口继续保留。' : 'The original tab was closed. Returned to the conversation; this view is preserved.'); }
    catch { setFailure(isZh ? '暂时无法返回原会话，可重试。' : 'Unable to return to the source conversation. Retry.'); }
    finally { setReturning(false); }
  };
  const closeWindow = async () => {
    try {
      if (!await flush()) { setFailure(isZh ? '输入或阅读位置尚未保存，当前窗口保留。' : 'Input or reading position is not saved. This window is preserved.'); return; }
      await window.peerResource!.close(identity);
    } catch { setFailure(isZh ? '暂时无法关闭，请使用窗口关闭按钮重试。' : 'Unable to close. Retry with the native window close button.'); }
  };
  const discardReading = async () => {
    setDiscardingReading(true);
    try {
      if (await confirm({ title: isZh ? '放弃本地读位？' : 'Discard the local reading position?',
        message: isZh ? '工作区已更换机器人。只会舍弃这个窗口未保存的阅读位置。' : 'This workspace has a different Bot. This discards the unsaved reading position in this window.',
        confirmText: isZh ? '放弃读位' : 'Discard reading position', cancelText: isZh ? '保留' : 'Keep', tone: 'danger' })
        && await navigation.abandonAfterReplacement()) setFailure(null);
    } finally { setDiscardingReading(false); }
  };
  const path = context.resource.kind === 'interactive' ? null : context.resource.reference.path;
  const title = context.resource.kind === 'interactive' ? context.title || (isZh ? '交互结果' : 'Interactive result') : path?.split(/[\\/]/).pop() || (isZh ? '只读视图' : 'Read-only view');
  return <main className="resource-native-shell">
    <header className="resource-native-header">
      <ResourceTitle path={path} title={title} icon={nativeResourceIcon(context.resource.kind)} isZh={isZh} />
      <div className="resource-native-header-center" ref={bindCenter} />
      <div className="resource-native-header-end">
        <div className="resource-native-header-actions" ref={bindActions} />
        {hasActions ? <span className="resource-native-divider" aria-hidden="true" /> : null}
        <button type="button" className="resource-native-return-btn" disabled={returning} aria-label={isZh ? '返回原会话' : 'Return to source conversation'} title={isZh ? '返回原会话' : 'Return to source conversation'} onClick={() => void returnToSource()}>
          <PeerIcon name="back" size={13} /><span>{isZh ? '返回会话' : 'Return'}</span>
        </button>
      </div>
    </header>
    <div className="resource-native-notices" ref={bindNotices} />
    {failure ? <p className="resource-native-notice" role="alert">{failure}</p> : null}
    {!saving.persisted && !saving.abandoned ? <p className="resource-native-notice" role="status">
      {saving.error === 'owner_replaced'
        ? (isZh ? '无法保存原机器人的阅读位置。' : 'The previous Bot’s reading position cannot be saved.')
        : (isZh ? '阅读位置暂未保存，当前阅读保留。' : 'Reading position was not saved. Your current reading is preserved.')}
      {saving.error === 'owner_replaced'
        ? <button type="button" className="ui-button is-compact" disabled={discardingReading} onClick={() => void discardReading()}>{isZh ? '放弃本地读位' : 'Discard local reading position'}</button>
        : <button type="button" className="ui-button is-compact" onClick={() => void navigation.retry()}>{isZh ? '重试保存' : 'Retry save'}</button>}
    </p> : null}
    {saving.abandoned ? <p className="resource-native-notice" role="status">
      <span>{isZh ? '已放弃未保存的阅读位置。' : 'The unsaved reading position was discarded.'}</span>
      <button ref={closeButton} type="button" className="ui-button is-compact" aria-label={isZh ? '关闭此窗口' : 'Close this window'} onClick={() => { void closeWindow(); }}>{isZh ? '关闭窗口' : 'Close window'}</button>
    </p> : null}
    <NativeResourceChromeProvider center={centerEl} actions={actionsEl} notices={noticesEl}>
      <div className="resource-native-content">{context.resource.kind === 'interactive' ? <NativeInteractiveResource context={context} isZh={isZh} /> : context.resource.kind === 'directory' ? <NativeResourceDirectory context={context} isZh={isZh} /> : context.resource.kind === 'comparison' ? <NativeResourceComparison context={context} isZh={isZh} /> : <NativeResourceDocument context={context} isZh={isZh} />}</div>
    </NativeResourceChromeProvider>
  </main>;
}
