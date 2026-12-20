import { useContext, useEffect, useMemo, useState } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import { clientApi } from '../../clientApi';
import { GlobalConciergeContext } from './GlobalConciergeContext';
import { CardView } from './CardView';
import { ConciergeDestinations, DirectProcess } from './DirectProcess';
import { activeConciergeSteps, type ConciergeStep } from '../state/globalConcierge';
import { replyRowRunning, type BotReplyRow } from '../state/botReplyContinuity';

const history = new Map<string, readonly ConciergeStep[]>();

export function GlobalConciergeTurn({ reply, workspaceId, i18n, beforeToggle }: {
  readonly reply: BotReplyRow;
  readonly workspaceId: string;
  readonly i18n: I18nRuntime;
  readonly beforeToggle?: () => void;
}) {
  const context = useContext(GlobalConciergeContext);
  const live = replyRowRunning(reply);
  const messageId = reply.messages.filter(message => message.kind === 'agent_reply').at(-1)?.id;
  const turnId = reply.activity?.turnId ?? reply.messages.at(-1)?.turnId;
  const key = JSON.stringify([workspaceId, messageId]);
  const [receipt, setReceipt] = useState<{ key: string; steps: readonly ConciergeStep[] }>();
  useEffect(() => {
    if (!context || !messageId || live || history.has(key)) return;
    let current = true;
    let generation = 0;
    const read = async () => {
      const request = ++generation;
      try {
        const result = await clientApi.projectAgentReadConversation({ workspaceId, processFor: messageId });
        // A reply can publish before its paired trace. Re-check on the host's
        // conversation change until a settled projection is available.
        if (!current || request !== generation || !result.ok || !result.conciergeSteps) return;
        const steps = result.conciergeSteps;
        if (history.size >= 256) {
          const oldest = history.keys().next().value;
          if (oldest) history.delete(oldest);
        }
        history.set(key, steps);
        setReceipt({ key, steps });
      } catch { /* The next scoped host notification revalidates the trace. */ }
    };
    const off = clientApi.onProjectAgentConversationChanged(event => {
      if (event.workspaceIds.includes(workspaceId) && !history.has(key)) void read();
    });
    void read();
    return () => { current = false; off(); };
  }, [Boolean(context), messageId, live, key, workspaceId]);

  const active = useMemo(() => activeConciergeSteps(reply.activity), [reply.activity]);
  if (!context || !turnId) return null;
  const stored = receipt?.key === key ? receipt.steps : history.get(key);
  const steps = stored ?? active;
  const cards = context.cards.filter(card => card.refs?.turnId === turnId);
  return <>
    <DirectProcess identity={JSON.stringify([workspaceId, turnId, 'concierge'])} steps={steps} i18n={i18n}
      beforeToggle={beforeToggle} onOpenEvidence={context.onOpenEvidence} />
    <CardView workspaceId={workspaceId} cards={cards} i18n={i18n}
      creating={live ? new Set(cards.filter(card => card.refs?.toolCallId
        && !steps.some(step => step.toolCallId === card.refs?.toolCallId)).map(card => card.cardId)) : undefined} />
    {context.onOpenBot ? <ConciergeDestinations steps={steps} i18n={i18n} onOpenBot={context.onOpenBot} /> : null}
  </>;
}
