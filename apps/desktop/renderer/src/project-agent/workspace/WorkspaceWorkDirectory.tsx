import { useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { PageMatterRef } from '@peer-agent/protocol';
import { isImeKey } from '../../chat/state/compositionGuard';
import { PeerIcon } from '../../ui/icons';
import { WorkspacePages } from './WorkspacePages';
import { WorkspaceRoutines } from './WorkspaceRoutines';

export type WorkDirectory = 'pages' | 'routines';

export function WorkspaceWorkDirectory({
  view, automationId, workspaceId, i18n, onProjectMaterialsTarget, onBack, onMatter, onWatch, targetName, renderSchedules, focusPage,
}: {
  view: WorkDirectory;
  focusPage?: string;
  automationId?: string;
  workspaceId?: string;
  i18n: I18nRuntime;
  onProjectMaterialsTarget?: (node: HTMLDivElement | null) => void;
  onBack: () => void;
  onWatch: (botId: string, objectiveId: string) => void;
  onMatter: (ref: PageMatterRef) => void;
  targetName: (id: string) => string;
  renderSchedules: (botId?: string, automationId?: string) => ReactNode;
}) {
  const zh = i18n.locale.startsWith('zh');
  const title = i18n.t(`workspace.${view}`);
  const [all, setAll] = useState(!workspaceId);
  const botId = all ? undefined : workspaceId;
  const [managing, setManaging] = useState(Boolean(automationId));
  const [scheduleTarget, setScheduleTarget] = useState(automationId);
  const [runPage, setRunPage] = useState<string>();
  const goBack = () => { if (runPage) setRunPage(undefined); else if (managing) { setManaging(false); setScheduleTarget(undefined); } else onBack(); };
  const back = useRef<HTMLButtonElement>(null);
  useLayoutEffect(() => back.current?.focus({ preventScroll: true }), [managing]);
  return (
    <section className="ws-work-directory motion-enter-fade" aria-label={title} onKeyDown={event => {
      if (event.key !== 'Escape' || isImeKey(event.nativeEvent) || event.defaultPrevented) return;
      event.preventDefault();
      event.stopPropagation();
      goBack();
    }}>
      <header className="bot-main-head">
        <button type="button" ref={back} className="bot-back" onClick={goBack}>
          <PeerIcon name="arrowLeft" size={15} />{managing ? i18n.t('workspace.routines') : zh ? '返回工作现场' : 'Back to work panel'}
        </button>
        <h2>{runPage ? i18n.t('workspace.pages') : title}</h2>
        {!managing && <div className="ws-actions" role="group" aria-label={zh ? '项目范围' : 'Project scope'}>
          {workspaceId && <button type="button" aria-pressed={!all} onClick={() => setAll(false)}>
            {zh ? '当前项目' : 'Current project'}
          </button>}
          <button type="button" aria-pressed={all} onClick={() => setAll(true)}>
            {zh ? '全部项目' : 'All projects'}
          </button>
        </div>}
      </header>
      {view === 'pages' && botId && !runPage && <div ref={onProjectMaterialsTarget} />}
      {managing ? <div className="bot-main-page">{renderSchedules(botId, scheduleTarget)}</div> : view === 'pages' || runPage ? <WorkspacePages key={`${botId ?? 'all'}:${view === 'pages' ? (focusPage ?? '') : (runPage ?? '')}`} initialPage={view === 'pages' ? (focusPage ?? runPage) : runPage} zh={zh} botId={runPage ? undefined : botId} onMatter={onMatter} />
        : <WorkspaceRoutines key={botId ?? 'all'} zh={zh} botId={botId} targetName={targetName} onPage={setRunPage} onWatch={onWatch} onManageSchedules={id => { setScheduleTarget(id); setManaging(true); }} />}
    </section>
  );
}
