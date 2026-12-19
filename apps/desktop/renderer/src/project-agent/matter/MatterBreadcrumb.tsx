import { useState, type Ref } from 'react';
import type { MatterRun } from '@peer-agent/protocol';
import type { MatterTarget } from '../state/botNavigationState';
import type { DrawerSession } from '../state/drawerState';
import { clientApi } from '../../clientApi';
import { ExecutorIcon } from '../ExecutorIcon';
import { PeerIcon } from '../../ui/icons';
import { matterRunExecutor, matterRunModel, matterRunRole } from './MatterPrimitives';
import { matterDisplayTitle } from './matterState';

export function MatterBreadcrumb({ workspaceId, botName, matter, run, session, isZh, titleId, onBot, onMatter, onEvidence, inspectorOpen, inspectorId, detailsButtonRef }: {
  workspaceId: string; botName: string; matter: MatterTarget; run?: MatterRun; session?: DrawerSession;
  isZh: boolean; titleId: string; onBot: () => void; onMatter: () => void; onEvidence?: () => void;
  inspectorOpen?: boolean; inspectorId?: string; detailsButtonRef?: Ref<HTMLButtonElement>;
}) {
  const [copy, setCopy] = useState<'pending' | 'copied' | 'failed' | null>(null);
  const label = matterDisplayTitle(matter);
  const executor = run ? matterRunExecutor(run, session) : null;
  const roleLabel = run ? matterRunRole(run, session, isZh, matter.title) : '';
  const modelLabel = run ? matterRunModel(session, isZh, run) : '';
  async function copyMarkdown() {
    setCopy('pending');
    try {
      const result = await clientApi.projectMatter({ method: 'export_markdown', workspaceId, matterId: matter.matterId });
      if (!result.ok) throw Error(result.code);
      await navigator.clipboard.writeText(result.markdown);
      setCopy('copied');
    } catch { setCopy('failed'); }
  }
  return <>
    <nav className="matter-breadcrumbs" aria-label={isZh ? '当前位置' : 'Breadcrumb'}>
      <button type="button" className="matter-breadcrumb-button" onClick={onBot} title={botName}>{botName}</button>
      <PeerIcon name="chevronRight" size={12} />
      {run && executor ? <>
        <button type="button" className="matter-breadcrumb-button" onClick={onMatter} title={label}>{label}</button>
        <PeerIcon name="chevronRight" size={12} />
        <h1 className="matter-breadcrumb-current matter-role" id={titleId} aria-current="page" title={roleLabel}>
          <ExecutorIcon kind={executor.kind} manifestId={executor.manifestId} size={14} />
          <span>{roleLabel}</span>
        </h1>
      </> : <h1 className="matter-breadcrumb-current" id={titleId} aria-current="page" title={label}>{label}</h1>}
    </nav>
    {run ? <>
      {modelLabel ? <span className="matter-chip matter-breadcrumb-model" title={modelLabel}>{modelLabel}</span> : null}
      {onEvidence ? <button ref={detailsButtonRef} type="button"
        className={`bot-profile is-icon bot-inspector-toggle matter-breadcrumb-details${inspectorOpen ? ' is-active' : ''}`}
        aria-expanded={Boolean(inspectorOpen)}
        aria-controls={inspectorOpen ? inspectorId : undefined}
        aria-label={isZh ? '详情' : 'Details'}
        title={isZh ? '详情' : 'Details'}
        onClick={onEvidence}>
        <PeerIcon name="info" size={16} />
      </button> : null}
    </> : <>
      <button type="button" className="matter-ghost" disabled={copy === 'pending'} onClick={() => void copyMarkdown()}>
        <PeerIcon name="fileText" size={13} />{isZh ? '导出 MD' : 'Export MD'}
      </button>
      {copy === 'copied' || copy === 'failed' ? <span className="matter-copy-status" role="status">
        {copy === 'copied' ? (isZh ? '已复制' : 'Copied') : (isZh ? '复制失败' : 'Copy failed')}
      </span> : null}
    </>}
  </>;
}
