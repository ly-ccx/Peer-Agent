import { createContext, useContext, useEffect, useState } from 'react';
import { clientApi } from '../../clientApi';
import { PeerIcon } from '../../ui/icons';

export const BrowserEvidenceContext = createContext<((reference: string, turnId: string) => void) | null>(null);

/** An approval receipt identifies a candidate. The canonical Evidence read establishes whether it exists. */
export function BrowserEvidenceLink({ workspaceId, turnId, toolCallId, isZh }: {
  workspaceId: string; turnId: string; toolCallId: string; isZh: boolean;
}) {
  const open = useContext(BrowserEvidenceContext);
  const reference = 'tool-result://' + toolCallId;
  const [available, setAvailable] = useState('');
  const identity = JSON.stringify([workspaceId, turnId, reference]);
  const enabled = open !== null;
  useEffect(() => {
    if (!enabled) return;
    let live = true, generation = 0;
    async function refresh() {
      const revision = ++generation;
      const result = await clientApi.projectAgentReadEvidence({
        evidenceRefs: [reference], context: { workspaceId, turnId },
      }).catch(() => undefined);
      const capsule = result?.items?.find(row => row.evidenceRef === reference)?.browserCapsule;
      if (live && revision === generation) {
        setAvailable(capsule?.sensitivityClass === 'D1' || capsule?.sensitivityClass === 'D2' ? identity : '');
      }
    }
    void refresh();
    const off = clientApi.onProjectAgentConversationChanged(event => {
      if (!event.workspaceIds.length || event.workspaceIds.includes(workspaceId)) void refresh();
    });
    const revoked = () => { setAvailable(''); void refresh(); };
    window.addEventListener('browser-observation-revoked', revoked);
    return () => { live = false; off(); window.removeEventListener('browser-observation-revoked', revoked); };
  }, [enabled, reference, turnId, workspaceId, identity]);
  if (!open || available !== identity) return null;
  return <button type="button" className="ui-button browser-evidence-link" onClick={() => open(reference, turnId)}>
    <PeerIcon name="image" size={14} />{isZh ? '浏览器观测证据' : 'Browser observation'}
  </button>;
}
