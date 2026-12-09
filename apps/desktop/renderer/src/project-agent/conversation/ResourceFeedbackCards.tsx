import { memo, useLayoutEffect, useRef } from 'react';
import { useResourceWorkspaceActions, useResourceWorkspaceReady } from '../../workbench/ResourceWorkspaceContext';
import type { ResourceFeedback } from '@peer-agent/protocol';
import { PeerIcon } from '../../ui/icons';
function SelectionCrop({ pixels, label }: { pixels: readonly number[]; label: string }) {
  const canvas = useRef<HTMLCanvasElement>(null);
  useLayoutEffect(() => {
    const ctx = canvas.current?.getContext('2d');
    if (!ctx) return;
    const image = ctx.createImageData(4, 3);
    pixels.forEach((value, i) => image.data.set([value * 85, value * 85, value * 85, 255], i * 4));
    ctx.putImageData(image, 0, 0);
  }, [pixels]);
  return <canvas role="img" aria-label={label} ref={canvas} width={4} height={3} className="browser-selection-thumbnail" />;
}
export const ResourceFeedbackCards = memo(function ResourceFeedbackCards({ rows, botName, conversationId, isZh, onRemove, sent = false }: {
  readonly rows: readonly ResourceFeedback[]; readonly botName: string; readonly conversationId?: string; readonly isZh: boolean; readonly onRemove?: (id: string) => void; readonly sent?: boolean;
}) {
  const actions = useResourceWorkspaceActions();
  const ready = useResourceWorkspaceReady();
  if (!rows.length) return null;
  const open = (row: ResourceFeedback) => {
    const resource = row.resource;
    if (!ready || !actions) return;
    if (resource.kind === 'web') actions.openUrl(resource.url);
    else if (resource.kind === 'interactive') actions.openInteractive(resource.reference);
    else if (resource.kind === 'comparison') actions.openComparison(resource.reference, { fromRef: resource.fromRef, ...(resource.toRef ? { toRef: resource.toRef } : {}), ...(resource.comparison ? { comparison: resource.comparison } : {}) });
    else actions.openReference({ ...resource.reference, ...(row.version.kind === 'content' ? { expectedObservation: { resourceId: row.version.resourceId, contentVersion: row.version.contentVersion } } : {}) });
  };
  return <div className="bot-resource-feedback-cards" aria-label={sent ? (isZh ? '资源引用' : 'Resource references') : (isZh ? '待发送的资源引用' : 'Resource references to send')}>{rows.map(row => {
    const path = row.resource.kind === 'web' ? row.resource.url : row.resource.kind === 'interactive' ? row.resource.reference.contentVersion : row.resource.reference.path;
    const label = row.resource.kind === 'web' ? path : row.resource.kind === 'interactive' ? (isZh ? '交互结果的固定条件' : 'Fixed result conditions') : path.split(/[\\/]/).pop() || path;
    const version = row.version.kind === 'content' ? row.version.contentVersion.slice(7, 19) : row.version.kind === 'git' ? row.version.commit.slice(0, 12)
      : row.version.kind === 'web-document' ? (isZh ? '网页摘录，非页面快照' : 'Page excerpt, not a page snapshot') : row.version.kind === 'interactive'
        ? `${isZh ? '条件版本' : 'Condition revision'} ${row.version.stateRevision}` : row.version.digest.slice(7, 19);
    const stale = !!conversationId && row.recipient.conversationId !== conversationId;
    return <section className="bot-resource-feedback-card" key={row.id}>
      <header><PeerIcon name={row.resource.kind === 'web' ? 'globe' : row.resource.kind === 'directory' ? 'folder' : 'fileText'} size={14} />
        <button className="resource-feedback-source" type="button" title={row.resource.kind === 'document' && row.resource.mode === 'diff' ? `${path}: ${isZh ? '打开当前文件；摘录保留原比较版本' : 'Open current file; the excerpt retains its captured comparison version'}` : path} disabled={!ready} onClick={() => open(row)}>{label}</button><span title={row.recipient.conversationId}>{sent ? (isZh ? '随此消息发送的引用' : 'Reference sent with this message') : (isZh ? `发送给 ${botName}` : `To ${botName}`)}</span>
        <>{onRemove ? <button type="button" className="ui-button is-icon" aria-label={isZh ? '移除此资源引用' : 'Remove this resource reference'} onClick={() => onRemove(row.id)}><PeerIcon name="close" size={14} /></button> : null}</></header>
      <p title={row.resource.kind === 'interactive' ? row.resource.reference.contentVersion : JSON.stringify(row.version)}>{row.selection.kind === 'source' ? (isZh ? `源码 ${row.selection.range.startLine}:${row.selection.range.startColumn}—${row.selection.range.endLine}:${row.selection.range.endColumn}` : `Source ${row.selection.range.startLine}:${row.selection.range.startColumn}—${row.selection.range.endLine}:${row.selection.range.endColumn}`) : row.selection.kind === 'conditions' ? (isZh ? '用户选择的条件，未验证' : 'User-selected conditions, unverified') : (isZh ? '讨论引用' : 'Discussion reference')} · {version}</p>
      {row.resource.kind === 'web' && row.resource.pageUrl ? <p title={row.resource.pageUrl}>{isZh ? '所在页面：' : 'Containing page: '}{row.resource.pageUrl}</p> : null}
      {row.selection.kind === 'design' && <div className="browser-selection-caption">
        <SelectionCrop pixels={row.selection.crop} label={isZh ? '脱敏选区缩略图' : 'Redacted selection thumbnail'} />
        <span>{isZh ? '设计选区' : 'Design selection'} · {row.selection.rect[2]} × {row.selection.rect[3]} px</span>
      </div>}
      <blockquote>{row.excerpt}</blockquote>
      {stale ? <p role="alert">{isZh ? '原收件会话已变化；请移除此引用后重新选择。' : 'The original recipient conversation changed. Remove this reference and select it again.'}</p> : null}
    </section>;
  })}</div>;
});
