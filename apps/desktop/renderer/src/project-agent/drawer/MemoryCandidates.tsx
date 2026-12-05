import type { I18nRuntime } from '@peer-agent/i18n';
import type { MemoryCandidateChoice, MemoryReviewCandidate } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { ResourceFeedback } from '../../ui/resources/ResourceFeedback';
import { useResourceActions } from '../../ui/resources/useResourceState';

export function MemoryCandidates({ workspaceId, global, i18n, candidates, onChanged }: {
  readonly workspaceId: string; readonly global: boolean; readonly i18n: I18nRuntime;
  readonly candidates: readonly MemoryReviewCandidate[]; readonly onChanged: () => void;
}) {
  const actions = useResourceActions(workspaceId);
  async function resolve(candidate: MemoryReviewCandidate, choice: MemoryCandidateChoice) {
    const ok = await actions.run(candidate.id, async () => {
      const result = await clientApi.projectMemoryCandidatesResolve({workspaceId, id: candidate.id, revision: candidate.revision, choice});
      if (!result.ok) throw Error(result.code);
    });
    if (ok) onChanged();
  }
  if (!candidates.length) return null;
  return <section><h3>{i18n.t('projectAgent.drawer.memory.review.pending')}</h3>
    {candidates.map(candidate => <div key={candidate.id}><p>{candidate.action ? i18n.t(`projectAgent.drawer.memory.review.${candidate.action}`, { ids: candidate.text }) : candidate.text}</p>
      {(['project','global','ignore'] as const).filter(choice => candidate.action ? choice === 'ignore' : !global || choice !== 'project').map(choice =>
        <button type="button" key={choice} disabled={actions.get(candidate.id).pending} onClick={() => void resolve(candidate, choice)}>{i18n.t(`projectAgent.drawer.memory.review.${choice}`)}</button>)}
      <ResourceFeedback i18n={i18n} action={actions.get(candidate.id)} onReload={onChanged} />
    </div>)}
  </section>;
}
