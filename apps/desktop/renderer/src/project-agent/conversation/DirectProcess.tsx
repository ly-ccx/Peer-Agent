import { traceDuration } from '../state/replyTraceState';
import '../styles/bot-reply-trace.css';
import { conciergeStepTitle, type ConciergeStep } from '../state/globalConcierge';
import type { I18nRuntime } from '@peer-agent/i18n';
import { useId, useState } from 'react';
import { PeerIcon } from '../../ui/icons';
import { directActionTitle } from '../state/botDirectSteps';
import '../styles/bot-direct-tools.css';

const statusLabels = {
  succeeded: ['check', 'projectAgent.direct.succeeded'],
  failed: ['close', 'projectAgent.direct.failed'],
  skipped: ['minus', 'projectAgent.direct.skipped'],
} as const;

// Rows can unmount when virtualized or when another Bot is opened.
const expanded = new Set<string>();
const MAX_OPEN_REPLIES = 256;

export function DirectProcess({ identity, steps, i18n, beforeToggle, onOpenEvidence }: {
  readonly identity: string;
  readonly steps: readonly ConciergeStep[];
  readonly i18n: I18nRuntime;
  readonly beforeToggle?: () => void;
  readonly onOpenEvidence?: (evidenceRef: string) => void;
}) {
  const id = useId();
  const [open, setOpen] = useState(() => expanded.has(identity));
  if (steps.length === 0) return null;
  const counts = new Map<string, number>();
  let elapsed = 0;
  let timed = true;
  for (const step of steps) {
    const title = stepTitle(step, i18n);
    counts.set(title, (counts.get(title) ?? 0) + 1);
    if (step.durationMs === undefined) timed = false;
    else elapsed += step.durationMs;
  }
  const summary = [
    i18n.t(steps.length === 1 ? 'projectAgent.direct.oneStep' : 'projectAgent.direct.steps', { count: steps.length }),
    [...counts].map(([action, count]) => i18n.t('projectAgent.direct.actionCount', { action, count }))
      .join(i18n.locale.startsWith('zh') ? '、' : ', '),
    ...(timed ? [traceDuration(elapsed)] : []),
  ].join(' · ');
  return <div className="bot-direct-process bot-trace-panel">
    <button className="bot-direct-process-toggle" type="button" aria-expanded={open} aria-controls={id} title={summary}
      onClick={() => {
        beforeToggle?.();
        if (open) expanded.delete(identity);
        else {
          const oldest = expanded.values().next().value;
          if (expanded.size >= MAX_OPEN_REPLIES && oldest) expanded.delete(oldest);
          expanded.add(identity);
        }
        setOpen(!open);
      }}>
      <PeerIcon className="bot-direct-caret" name={open ? 'chevronDown' : 'chevronRight'} size={12} />
      <span className="bot-direct-process-summary">{summary}</span>
    </button>
    <div id={id} className="bot-trace-stream" hidden={!open}>
      {open && steps.map(step => {
        const [icon, status] = statusLabels[step.status];
        return <details key={step.toolCallId} className="bot-trace-step bot-tool-step" data-failed={step.status === 'failed'}>
          <summary className="bot-trace-row">
            <span className="bot-trace-offset"><PeerIcon name="chevronRight" size={12} /></span>
            <span className="bot-trace-icon" role="img" aria-label={i18n.t(status)}><PeerIcon name={icon} size={13} /></span>
            <span className="bot-trace-line"><span className="bot-trace-verb">{stepTitle(step, i18n)}</span>
              {step.target && <code className="bot-trace-target">{step.target}</code>}
            </span>
            <span className="bot-trace-duration">{step.durationMs !== undefined && traceDuration(step.durationMs, true)}</span>
          </summary>
          <div className="bot-trace-step-detail"><code>{step.tool}</code><p>{i18n.t(status)}</p>
            {step.target && <pre>{step.target}</pre>}
            {step.evidenceRef && onOpenEvidence && <button type="button" className="ui-button is-compact" onClick={() => onOpenEvidence(step.evidenceRef!)}>{i18n.t('projectAgent.chat.evidence')}</button>}
          </div>
        </details>;
      })}
    </div>
  </div>;
}


function stepTitle(step: ConciergeStep, i18n: I18nRuntime) {
  const key = conciergeStepTitle.get(step.tool);
  return key ? i18n.t(key) : directActionTitle(step.action, i18n);
}

export function ConciergeDestinations({ steps, onOpenBot, i18n }: {
  readonly steps: readonly ConciergeStep[];
  readonly onOpenBot: (workspaceId: string, toolCallId: string) => Promise<boolean>;
  readonly i18n: I18nRuntime;
}) {
  return <>{steps.flatMap(step => step.destination ? [
    <OpenProjectBot key={step.toolCallId} toolCallId={step.toolCallId} destination={step.destination} onOpen={onOpenBot} i18n={i18n} />,
  ] : [])}</>;
}

function OpenProjectBot({ destination, toolCallId, onOpen, i18n }: {
  readonly destination: NonNullable<ConciergeStep['destination']>;
  readonly toolCallId: string;
  readonly onOpen: (workspaceId: string, toolCallId: string) => Promise<boolean>;
  readonly i18n: I18nRuntime;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(false);
  async function open() {
    setBusy(true);
    setError(false);
    try { setError(!await onOpen(destination.workspaceId, toolCallId)); }
    catch { setError(true); }
    finally { setBusy(false); }
  }
  return <div className="bot-concierge-handoff">
    {destination.alreadyBound ? <span>{i18n.t('globalBot.create.alreadyBound')}</span> : null}
    <button type="button" className="bot-concierge-jump" data-concierge-call={toolCallId} disabled={busy} onClick={() => void open()}>
      <span>{i18n.t('globalBot.create.open', { name: destination.displayName })}</span>
      <PeerIcon name="arrowRight" size={14} />
    </button>
    {error ? <span role="status">{i18n.t('globalBot.create.openFailed')}</span> : null}
  </div>;
}
