import type { BotDirectStep } from '@peer-agent/protocol';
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

function duration(ms: number, i18n: I18nRuntime) {
  return i18n.t('projectAgent.direct.duration', { seconds: (ms / 1000).toFixed(ms < 100 ? 2 : 1) });
}

export function DirectProcess({ identity, steps, i18n, beforeToggle }: {
  readonly identity: string;
  readonly steps: readonly BotDirectStep[];
  readonly i18n: I18nRuntime;
  readonly beforeToggle?: () => void;
}) {
  const id = useId();
  const [open, setOpen] = useState(() => expanded.has(identity));
  if (steps.length === 0) return null;
  const counts = new Map<string, number>();
  let elapsed = 0;
  let timed = true;
  for (const step of steps) {
    const title = directActionTitle(step.action, i18n);
    counts.set(title, (counts.get(title) ?? 0) + 1);
    if (step.durationMs === undefined) timed = false;
    else elapsed += step.durationMs;
  }
  const summary = [
    i18n.t(steps.length === 1 ? 'projectAgent.direct.oneStep' : 'projectAgent.direct.steps', { count: steps.length }),
    [...counts].map(([action, count]) => i18n.t('projectAgent.direct.actionCount', { action, count }))
      .join(i18n.locale.startsWith('zh') ? '、' : ', '),
    ...(timed ? [duration(elapsed, i18n)] : []),
  ].join(' · ');
  return <div className="bot-direct-process">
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
    <ul id={id} className="bot-direct-step-list" hidden={!open}>
      {open ? steps.map(step => {
        const [icon, status] = statusLabels[step.status];
        return <li key={step.toolCallId} className="bot-direct-step" data-status={step.status}>
          <span className="bot-direct-step-status" role="img" aria-label={i18n.t(status)} title={i18n.t(status)}><PeerIcon name={icon} size={12} /></span>
          <span className="bot-direct-step-label">{directActionTitle(step.action, i18n)}</span>
          {step.target ? <code className="bot-direct-step-target" title={step.target}>{step.target}</code> : null}
          {step.durationMs === undefined ? null : <span className="bot-direct-step-duration">{duration(step.durationMs, i18n)}</span>}
        </li>;
      }) : null}
    </ul>
  </div>;
}
