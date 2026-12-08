import { useEffect, useRef, useState } from 'react';
import type { Matter, MatterCollaborationEvent } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { MarkdownDocument } from '../../workbench/file-preview/MarkdownDocument';
import { PeerIcon } from '../../ui/icons';
import { isMatterLifecycleState } from '../state/matterDisplayState';
import {
  artifactEmptyCopy,
  artifactFailureCopy,
  diffArtifactPath,
  diffLinePrefix,
  diffLines,
  diffSummaryReadable,
  eventKindLabel,
  eventRoleLabel,
  formatBytes,
  matterDossierVisible,
  matterRevisionVisible,
  mergeMatterEvents,
  mustFixItems,
  openTimelineArtifact,
  parseDiffDocument,
  readMatterArtifact,
  reportReadTarget,
  revisionOperationId,
  submitMatterRevision,
  type ArtifactText,
  type DiffFileView,
} from './collaboration';

type Tab = 'report' | 'diff' | 'timeline';
type ReportSource = 'report' | 'spec';

export function MatterDossier({ workspaceId, matter, isZh, dossier, diffPath, onRefresh, hideRevision = false }: {
  workspaceId: string;
  matter: Matter;
  isZh: boolean;
  dossier?: 'report' | 'spec' | 'diff' | 'timeline';
  diffPath?: string;
  onRefresh: () => void;
  hideRevision?: boolean;
}) {
  const [tab, setTab] = useState<Tab>(dossier === 'diff' ? 'diff' : dossier === 'timeline' ? 'timeline' : 'report');
  const [source, setSource] = useState<ReportSource>(dossier === 'spec' ? 'spec' : 'report');
  const [filePath, setFilePath] = useState(diffPath && !diffPath.endsWith('diff.json') ? diffPath : '');
  const [diffDocument, setDiffDocument] = useState(diffPath?.endsWith('diff.json') ? diffPath : '');
  const [reportPath, setReportPath] = useState<string | undefined>();
  useEffect(() => {
    if (diffPath?.endsWith('diff.json')) setDiffDocument(diffPath);
    else if (diffPath) setFilePath(diffPath);
  }, [diffPath]);
  useEffect(() => {
    if (!dossier) return;
    setTab(dossier === 'diff' ? 'diff' : dossier === 'timeline' ? 'timeline' : 'report');
    if (dossier === 'spec' || dossier === 'report') {
      setSource(dossier === 'spec' ? 'spec' : 'report');
      setReportPath(undefined);
    }
  }, [dossier]);
  const lifecycle = isMatterLifecycleState(matter.lifecycleState) ? matter.lifecycleState : undefined;
  const terminal = lifecycle === 'done' || lifecycle === 'cancelled' || matter.status === 'delivered' || matter.status === 'cancelled';
  if (!matterDossierVisible(matter)) return null;
  return <section className="matter-dossier" aria-label={isZh ? '交付材料' : 'Delivery'}>
    <div className="matter-dossier-tabs" role="tablist" aria-label={isZh ? '交付材料' : 'Delivery'}>
      {([
        ['report', isZh ? '完整报告' : 'Report'],
        ['diff', isZh ? '代码改动' : 'Changes'],
        ['timeline', isZh ? '协作时间线' : 'Timeline'],
      ] as const).map(([id, label]) => <button key={id} type="button" role="tab" aria-selected={tab === id}
        onClick={() => setTab(id)}>{label}</button>)}
    </div>
    {tab === 'report' ? <ReportPane workspaceId={workspaceId} matter={matter} isZh={isZh} source={source} reportPath={reportPath}
      onSource={next => { setSource(next); setReportPath(undefined); }} /> : null}
    {tab === 'diff' ? <DiffPane workspaceId={workspaceId} matter={matter} isZh={isZh} documentPath={diffDocument} selected={filePath} onSelect={setFilePath} /> : null}
    {tab === 'timeline' ? <TimelinePane workspaceId={workspaceId} matter={matter} isZh={isZh} onOpen={path => {
      const opened = openTimelineArtifact(path);
      setTab(opened.tab);
      if (opened.source) setSource(opened.source);
      setReportPath(opened.reportPath);
      if (opened.diffPath) setDiffDocument(opened.diffPath);
    }} /> : null}
    {matterRevisionVisible(matter) && !hideRevision ? <MatterRevisionForm workspaceId={workspaceId} matterId={matter.matterId} revision={matter.revision}
      active={!terminal} isZh={isZh} onAccepted={onRefresh} /> : null}
  </section>;
}

function ReportPane({ workspaceId, matter, isZh, source, reportPath, onSource }: {
  workspaceId: string; matter: Matter; isZh: boolean; source: ReportSource; reportPath?: string;
  onSource: (source: ReportSource) => void;
}) {
  const target = reportReadTarget({
    source, reportPath,
    specArtifact: matter.specArtifact,
    latestReportArtifact: matter.latestReportArtifact,
  });
  const path = 'read' in target ? target.read : '';
  const loaded = useArtifact(workspaceId, matter.matterId, path, matter.latestSeq, path.length > 0);
  const kind = source === 'spec' ? 'spec' : 'report';
  const failure = loaded?.error ? artifactFailureCopy(loaded.error, kind, isZh) : null;
  return <div className="matter-dossier-pane">
    <div className="matter-dossier-meta">
      <div className="matter-source-switch" role="group" aria-label={isZh ? '报告来源' : 'Report source'}>
        <button type="button" aria-pressed={source === 'report'} onClick={() => onSource('report')}>report.md</button>
        <button type="button" aria-pressed={source === 'spec'} onClick={() => onSource('spec')}>{isZh ? '对照 spec.md' : 'Compare spec.md'}</button>
      </div>
      {loaded?.totalBytes ? <span>{formatBytes(loaded.totalBytes)}</span> : null}
    </div>
    <div className="matter-report-doc" data-matter-report-doc>
      {!path ? <p role="status">{artifactEmptyCopy(kind, isZh)}</p>
        : failure ? <p role="status">{failure}</p>
        : loaded?.error ? <p role="status">{isZh ? '这份材料暂时读不出来。' : 'This document could not be read.'} ({loaded.error})</p>
        : loaded ? <MarkdownDocument isZh={isZh} content={loaded.text} emptyLabel={isZh ? '文档为空。' : 'The document is empty.'}
          copyLabel={isZh ? '复制' : 'Copy'} copiedLabel={isZh ? '已复制' : 'Copied'} /> : null}
    </div>
    {loaded?.truncated ? <button type="button" className="matter-text-button" onClick={() => loaded.more()}>
      {isZh ? '继续加载剩余内容' : 'Load the rest'}
    </button> : null}
  </div>;
}

function DiffPane({ workspaceId, matter, isZh, documentPath, selected, onSelect }: {
  workspaceId: string; matter: Matter; isZh: boolean; documentPath: string; selected: string; onSelect: (path: string) => void;
}) {
  const path = diffArtifactPath({ explicitPath: documentPath, latestDiffArtifact: matter.latestDiffArtifact }) ?? '';
  const loaded = useArtifact(workspaceId, matter.matterId, path, matter.latestSeq, path.length > 0);
  const failure = loaded?.error ? artifactFailureCopy(loaded.error, 'diff', isZh) : null;
  if (!path) {
    const note = diffSummaryReadable(matter.diffSummary)
      ? (isZh ? '这次没有可逐文件展开的代码改动。' : 'There is no file-level diff to open.')
      : artifactEmptyCopy('diff', isZh);
    return <div className="matter-dossier-pane"><p className="matter-diff-note" role="status">{note}</p></div>;
  }
  if (failure) return <div className="matter-dossier-pane"><p className="matter-diff-note" role="status">{failure}</p></div>;
  const parsed = loaded?.text ? parseDiffDocument(loaded.text) : null;
  const summary = matter.diffSummary;
  const quiet = summary && summary.diffStatus !== 'ready' && summary.diffStatus !== 'ok';
  const file = parsed?.files.find(item => item.path === selected) ?? parsed?.files[0];
  return <div className="matter-dossier-pane">
    {quiet ? <p className="matter-diff-note" role="status">{isZh ? '这次没有可展示的代码改动。' : 'This run has no code diff to show.'}</p> : null}
    {parsed?.truncated || summary?.truncated ? <p className="matter-diff-note" role="status">{isZh ? '改动较大，已展示摘要与主要片段。' : 'The change is large. This is the summary and the main excerpts.'}</p> : null}
    <div className="matter-diff-layout">
      <div className="matter-diff-files" role="list">
        {parsed?.files.map(item => <button key={item.path} type="button" role="listitem" aria-current={file?.path === item.path}
          onClick={() => onSelect(item.path)}>
          <span className="matter-diff-mark" data-diff-status={item.status.slice(0, 1)}>{item.status.slice(0, 1)}</span>
          <span className="matter-diff-path">{item.path}</span>
          <span className="matter-diff-stat" data-diff-line="add">{item.insertions === undefined ? '' : `+${item.insertions}`}</span>
          <span className="matter-diff-stat" data-diff-line="del">{item.deletions === undefined ? '' : `-${item.deletions}`}</span>
          <PeerIcon name="chevronRight" size={12} />
        </button>)}
      </div>
      <DiffBody file={file} isZh={isZh} />
    </div>
  </div>;
}

function DiffBody({ file, isZh }: { file?: DiffFileView; isZh: boolean }) {
  if (!file) return <p className="matter-diff-note">{isZh ? '还没有文件级改动。' : 'No file changes yet.'}</p>;
  const lines = file.patch ? diffLines(file.patch) : [];
  return <div className="matter-diff-view" data-matter-diff-view>
    <header><code>{file.path}</code></header>
    {lines.length ? <pre>{lines.map((line, index) => <span key={index} data-diff-line={line.kind}>{diffLinePrefix(line.kind)}{line.text}</span>)}</pre>
      : <p className="matter-diff-note">{isZh ? '这份摘要记录了文件状态，没有逐行片段。' : 'This summary records file status without line excerpts.'}</p>}
  </div>;
}

function TimelinePane({ workspaceId, matter, isZh, onOpen }: {
  workspaceId: string; matter: Matter; isZh: boolean;
  onOpen: (path: string) => void;
}) {
  const [events, setEvents] = useState<readonly MatterCollaborationEvent[]>([]);
  const [error, setError] = useState('');
  const seen = useRef(0);
  useEffect(() => {
    let live = true;
    const after = seen.current;
    void clientApi.projectMatter({ method: 'events', workspaceId, matterId: matter.matterId, afterSeq: after, limit: 200 })
      .then(result => {
        if (!live) return;
        if (!result.ok) { setError(result.code); return; }
        setEvents(current => mergeMatterEvents(after === 0 ? [] : current, result.events));
        seen.current = result.latestSeq;
        setError('');
      })
      .catch(() => { if (live) setError('MATTER_UNAVAILABLE'); });
    return () => { live = false; };
  }, [workspaceId, matter.matterId, matter.latestSeq, matter.revision]);
  return <div className="matter-dossier-pane" data-matter-timeline>
    {error ? <p role="status">{isZh ? '时间线暂时读不出来。' : 'The timeline could not be read.'} ({error})</p> : null}
    <ol className="matter-timeline">{events.map(event => <li key={event.eventId || event.seq}>
      <header>
        <span className="matter-role">{eventRoleLabel(event.authorRole, isZh)}</span>
        <strong>{eventKindLabel(event.kind, isZh)}</strong>
        <time dateTime={event.createdAt}>{event.createdAt ? new Date(event.createdAt).toLocaleString(isZh ? 'zh-CN' : 'en') : ''}</time>
      </header>
      {event.body ? <p>{event.body}</p> : null}
      {mustFixItems(event).length ? <ul>{mustFixItems(event).map(item => <li key={item}>{item}</li>)}</ul> : null}
      {event.artifactPath ? <button type="button" className="matter-report-chip" onClick={() => onOpen(event.artifactPath!)}>
        <PeerIcon name="fileText" size={12} /><span className="matter-report-chip-name">{event.artifactPath.split('/').at(-1)}</span>
      </button> : null}
    </li>)}</ol>
  </div>;
}

export function MatterRevisionForm({ workspaceId, matterId, revision, active, isZh, onAccepted }: {
  workspaceId: string; matterId: string; revision: number; active: boolean; isZh: boolean; onAccepted: () => void;
}) {
  const [open, setOpen] = useState(false);
  const [body, setBody] = useState('');
  const [fixes, setFixes] = useState<string[]>([]);
  const [fix, setFix] = useState('');
  const [note, setNote] = useState('');
  const [busy, setBusy] = useState(false);
  const operation = useRef(revisionOperationId());
  const expected = useRef(revision);
  useEffect(() => { expected.current = revision; }, [revision]);
  if (!active) return null;
  async function submit() {
    const text = body.trim();
    if (!text || busy) return;
    setBusy(true);
    setNote('');
    const draft = { body: text, mustFix: fixes, operationId: operation.current, expectedRevision: expected.current };
    try {
      const result = await submitMatterRevision(async current => clientApi.projectMatter({
        method: 'request_revision', workspaceId, matterId,
        expectedRevision: current.expectedRevision, body: current.body, mustFix: current.mustFix, operationId: current.operationId,
      }), draft);
      if (result.status === 'accepted') {
        setBody('');
        setFixes([]);
        setOpen(false);
        operation.current = revisionOperationId();
        onAccepted();
        return;
      }
      if (result.status === 'conflict') {
        if (typeof result.revision === 'number') expected.current = result.revision;
        setNote(isZh ? '任务书已更新。说明还在，请再发送一次。' : 'The Matter changed. Your note is kept. Send it again.');
        onAccepted();
        return;
      }
      setNote(result.code);
    } catch {
      setNote('MATTER_UNAVAILABLE');
    } finally {
      setBusy(false);
    }
  }
  return <form className="matter-revision" data-matter-native-actions onSubmit={event => { event.preventDefault(); void submit(); }}>
    <button type="button" className="matter-text-button" aria-expanded={open} onClick={() => setOpen(value => !value)}>
      {isZh ? '同帖追改' : 'Request a revision'}
    </button>
    {open ? <div className="matter-revision-drawer">
      <textarea aria-label={isZh ? '追改说明' : 'Revision note'} value={body} maxLength={8000}
        placeholder={isZh ? '说明要改什么' : 'Describe what should change'}
        onChange={event => setBody(event.target.value)} />
      <div className="matter-revision-fix">
        <input aria-label={isZh ? '必须改的一项' : 'Required fix'} value={fix} maxLength={240}
          onChange={event => setFix(event.target.value)} />
        <button type="button" className="matter-text-button" onClick={() => {
          const item = fix.trim();
          if (!item) return;
          setFixes(current => [...current, item]);
          setFix('');
        }}>{isZh ? '添加检查项' : 'Add a check'}</button>
      </div>
      {fixes.length ? <ul>{fixes.map(item => <li key={item}>{item}</li>)}</ul> : null}
      <button type="submit" className="matter-solid" disabled={busy || !body.trim()}>{isZh ? '发送追改' : 'Send revision'}</button>
    </div> : null}
    {note ? <p role="status">{note}</p> : null}
  </form>;
}

function useArtifact(workspaceId: string, matterId: string, relativePath: string, token: number | undefined, enabled: boolean) {
  const [value, setValue] = useState<ArtifactText & { error?: string; more: () => void } | null>(null);
  const budget = useRef(256 * 1024);
  useEffect(() => {
    if (!enabled || !relativePath) {
      setValue(null);
      return;
    }
    let live = true;
    budget.current = 256 * 1024;
    const load = (limit: number) => {
      void readMatterArtifact((offset, maxBytes) => clientApi.projectMatter({
        method: 'read_artifact', workspaceId, matterId, relativePath, offset, maxBytes,
      }), limit).then(text => {
        if (live) setValue({ ...text, more: () => { budget.current += 256 * 1024; load(budget.current); } });
      }).catch(error => {
        if (live) setValue({ relativePath, text: '', totalBytes: 0, sha256: null, truncated: false,
          error: error instanceof Error ? error.message : 'MATTER_UNAVAILABLE', more: () => {} });
      });
    };
    load(budget.current);
    return () => { live = false; };
  }, [workspaceId, matterId, relativePath, token, enabled]);
  return value;
}
