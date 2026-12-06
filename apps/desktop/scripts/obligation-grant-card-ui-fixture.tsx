import { useState } from 'react';
import { createPortal } from 'react-dom';
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { BotProjectMaterials } from '../renderer/src/project-agent/conversation/BotProjectMaterials';
import { BotWorkPanel } from '../renderer/src/project-agent/conversation/BotWorkPanel';
import { ObligationGrantList } from '../renderer/src/project-agent/conversation/ObligationGrantCard';
import { useObligationGrants } from '../renderer/src/project-agent/state/useObligationGrants';
import { indexBotWork } from '../renderer/src/project-agent/state/botWorkState';
import { WorkspaceWorkDirectory } from '../renderer/src/project-agent/workspace/WorkspaceWorkDirectory';

const i18n = createI18n('zh-CN');
const workIndex = indexBotWork([], true);

function Fixture() {
  const obligations = useObligationGrants('workspace', 'parent', async () => {});
  const [documentsOpen, setDocumentsOpen] = useState(false);
  const [materialsTarget, setMaterialsTarget] = useState<HTMLDivElement | null>(null);
  return <>
    <div inert={documentsOpen} aria-hidden={documentsOpen || undefined}>
      <BotWorkPanel workspaceId="workspace" workIndex={workIndex} messages={[]} covered={documentsOpen}
        headerTarget={null} i18n={i18n} selectedMatterId={null} onOpenMatter={() => {}} onOpenTask={() => {}}
        onRefreshWork={async () => {}} onOpenDocuments={() => setDocumentsOpen(true)} onOpenAutomations={() => {}}
        onOpenBlocker={() => {}} onOpenCard={() => {}} onOpenBot={() => {}}
        onOpenGrant={id => document.getElementById(`obligation-grant-${id}`)?.focus()} obligationGrants={obligations.grants}>
        <div className="bot-convo">
          <div className="bot-thread"><p className="bot-thread-row">刚才的对话还在这里。</p></div>
          <ObligationGrantList grants={obligations.grants} error={obligations.error} writer={obligations.writer} submittingId={obligations.submittingId}
            i18n={i18n} onConfirm={obligations.confirm} onReject={obligations.reject} onRetry={obligations.retry} />
        </div>
      </BotWorkPanel>
    </div>
    {documentsOpen && <WorkspaceWorkDirectory view="pages" workspaceId="workspace" i18n={i18n}
      onBack={() => setDocumentsOpen(false)} onProjectMaterialsTarget={setMaterialsTarget}
      onMatter={() => {}} onWatch={() => {}} targetName={id => id} renderSchedules={() => null} />}
    {materialsTarget && createPortal(<BotProjectMaterials workspaceId="workspace" index={workIndex}
      messages={[]} rows={[]} i18n={i18n} onOpenTask={() => {}} />, materialsTarget)}
  </>;
}

createRoot(document.getElementById('root')!).render(<Fixture />);
