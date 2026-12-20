import { useMemo } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import { MotionDetails } from '../../app/components/MotionDetails';
import { PeerIcon } from '../../ui/icons';
import { useResourceWorkspaceActions, useResourceWorkspaceOwner } from '../../workbench/ResourceWorkspaceContext';
import type { BotChatMessage, ConversationDisplayRow } from '../state/botConversationState';
import type { BotWorkIndex } from '../state/botWorkState';
import { workPanelActivity, workPanelInteractiveRefs, workPanelMaterials, workPanelMaterialSections } from '../state/botWorkPanelState';
import { useBotWorkPanelData } from '../state/useBotWorkPanelData';
import { useBotWorkPanelGitStatus } from '../state/useBotWorkPanelGitStatus';
import { useBotSwitchSlot } from '../state/useBotSwitchView';
import { BotWorkGitSection } from './BotWorkGitSection';
import { BotWorkMaterials } from './BotWorkMaterials';
import { InlineInteractiveReplies } from './InlineInteractiveReplies';

export function BotProjectMaterials({ workspaceId, index, messages, rows, i18n, onOpenTask }: {
  workspaceId: string; index: BotWorkIndex; messages: readonly BotChatMessage[];
  rows: readonly ConversationDisplayRow[]; i18n: I18nRuntime; onOpenTask: (id: string) => void;
}) {
  const actions = useResourceWorkspaceActions();
  const owner = useResourceWorkspaceOwner();
  const path = owner?.workspaceId === workspaceId && owner.ready ? owner.path : null;
  const slot = useBotSwitchSlot(workspaceId);
  const data = useBotWorkPanelData(workspaceId, path, true);
  const activity = workPanelActivity(rows);
  const workRevision = JSON.stringify([...index.byId.values()].map(session => [session.sessionId, session.status]));
  const git = useBotWorkPanelGitStatus(workspaceId, path, Boolean(path), workRevision, slot);
  const { outputs, references } = useMemo(() => workPanelMaterialSections(workPanelMaterials(workspaceId, index, data.items, messages, activity)),
    [workspaceId, index, data.items, messages, activity]);
  const interactiveRefs = useMemo(() => workPanelInteractiveRefs(messages), [messages]);
  return <div className="ws-project-materials">
    <MotionDetails>
      <summary><PeerIcon name="chevronDown" size={12} />{i18n.t('projectAgent.workPanel.outputs')}</summary>
      {data.error && <p role="status">{i18n.t(path ? 'resources.readFailed' : 'projectAgent.workPanel.scopeUnavailable')}
        {path && <button type="button" className="matter-text-button" onClick={data.reload}>{i18n.t('resources.retryRead')}</button>}</p>}
      {!data.loaded && data.loading && <p role="status">{i18n.t('resources.loading')}</p>}
      {path && <button type="button" className="ui-button is-compact" onClick={() =>
        actions?.openComparison({ workspaceId, path: '.', kind: 'directory' }, { fromRef: 'HEAD', comparison: 'working' })}>
        {i18n.t('projectAgent.workPanel.projectChanges')}</button>}
      <BotWorkMaterials materials={outputs} i18n={i18n} onOpenTask={onOpenTask} />
      {interactiveRefs.length > 0 && <InlineInteractiveReplies workspaceId={workspaceId} evidenceRefs={interactiveRefs}
        isZh={i18n.locale.startsWith('zh')} />}
      {!outputs.length && !interactiveRefs.length && !data.loading && !data.error &&
        <p>{i18n.t('projectAgent.workPanel.emptyOutputs')}</p>}
      {data.loaded && <button type="button" className="matter-text-button" disabled={data.loading} onClick={data.loadMore}>
        {i18n.t('projectAgent.workPanel.loadMore')}</button>}
      {(git.status || git.repos?.length || git.error) && <BotWorkGitSection {...git} i18n={i18n}
        onOpen={path ? (value, kind) => actions?.openReference({ workspaceId, path: value, kind }, { literalPath: true }) : undefined} />}
    </MotionDetails>
    <MotionDetails>
      <summary><PeerIcon name="chevronDown" size={12} />{i18n.t('projectAgent.workPanel.references')}</summary>
      <BotWorkMaterials materials={references} i18n={i18n} onOpenTask={onOpenTask} />
      {!references.length && <p>{i18n.t('projectAgent.workPanel.emptyReferences')}</p>}
    </MotionDetails>
  </div>;
}
