import { memo, useMemo, type ReactNode } from 'react';
import { PeerIcon } from '../../ui/icons';
import { countDiffLineStats, groupDiffByFile } from './diffLines';
import { DiffFileIndex } from './DiffFileIndex';
import { DiffLines } from './DiffRows';
import { SourceViewer } from './SourceViewer';
import { prepareDiffPresentation, diffFallbackLabel } from './diffPresentationState';
export { buildDiffLines, countDiffLineStats, groupDiffByFile } from './diffLines';
export type { DiffFileGroup, DiffLine, DiffLineKind } from './diffLines';

interface DiffViewerProps {
  readonly diffText: string;
  /** 工作台单文件预览已经有文件名，验收页的 range diff 才需要这条定位。 */
  readonly showFileHeaders?: boolean;
  /** 文件索引支持显式点击阅读；悬停只提供有界的快捷预览。 */
  readonly showFileIndex?: boolean;
  readonly isZh?: boolean;
  readonly comparisonControl?: ReactNode;
  readonly emptyState?: ReactNode;
}

export const DiffViewer = memo(function DiffViewer({
  diffText,
  showFileHeaders = true,
  showFileIndex = false,
  isZh = true,
  comparisonControl,
  emptyState,
}: DiffViewerProps) {
  const presentation = useMemo(() => prepareDiffPresentation(diffText), [diffText]);
  const files = useMemo(() => presentation.mode === 'unified' ? groupDiffByFile(presentation.text) : [], [presentation]);
  const hasControls = Boolean(comparisonControl);
  const stats = useMemo(() => hasControls && diffText && presentation.mode === 'unified' ? files.reduce((total, file) => {
    const counts = countDiffLineStats(file.lines);
    return { additions: total.additions + counts.additions, deletions: total.deletions + counts.deletions };
  }, { additions: 0, deletions: 0 }) : null, [hasControls, diffText, presentation.mode, files]);
  const toolbar = comparisonControl ? <div className="resource-document-diff-toolbar">
    {comparisonControl}
    {stats ? <div className="resource-document-diff-stats" aria-label={isZh ? '变更行数' : 'Changed lines'}>
      <span>+{stats.additions}</span><span>−{stats.deletions}</span>
    </div> : null}
  </div> : null;
  if (showFileIndex && presentation.mode === 'unified') return files.length > 0 ? <DiffFileIndex files={files} isZh={isZh} /> : null;

  return (
    <div className="workbench-diff-files">
      {toolbar}
      {!diffText && emptyState ? emptyState : null}
      {presentation.mode === 'raw' ? <>
        <p className="resource-adapter-notice" role="status">{diffFallbackLabel(presentation.reason, isZh)}</p>
        <SourceViewer content={diffText} isZh={isZh} emptyLabel={isZh ? 'Diff 为空。' : 'The diff is empty.'} />
      </> : null}
      {files.map((file, fileIndex) => (
        <section key={`${file.path}:${fileIndex}`} className="diff-file">
          {showFileHeaders && file.path ? (
            <header className="diff-file-head-wrap">
              <div className="diff-file-head">
                {file.path}
                {file.fromPath && file.fromPath !== file.path ? <><PeerIcon name="back" size={12} className="diff-rename-arrow" /><span className="diff-rename-source">{file.fromPath}</span></> : null}
              </div>
            </header>
          ) : null}
          <DiffLines lines={file.lines} />
        </section>
      ))}
    </div>
  );
});
