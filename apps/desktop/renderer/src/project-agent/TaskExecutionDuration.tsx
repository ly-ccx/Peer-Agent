import { subscribeVisibleClock } from '../app/state/visibleClock';
import { useEffect, useState } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import { isExecutionTicking, taskExecutionLabel, taskExecutionTitle, type TaskExecutionTiming } from './state/taskExecutionDuration.ts';

interface Props {
  readonly surface: 'header' | 'sidebar';
  readonly timing: TaskExecutionTiming;
  readonly i18n: I18nRuntime;
  readonly fallback?: string;
}

function DurationLabel({ surface, timing, i18n, now, title, fallback }: Props & { now: number; title?: string }) {
  const elapsed = taskExecutionLabel(timing, surface, now, i18n);
  const text = elapsed ?? fallback;
  if (!text) return null;
  const finished = surface === 'sidebar' && timing.endedAt && elapsed
    ? i18n.t('projectAgent.matterReview.executionFinished', { duration: elapsed }) : undefined;
  return (
    <span className={surface === 'header' ? 'bot-task-duration' : 'bot-sidebar-task-duration'} title={finished ?? title} aria-label={finished}>
      {text}
    </span>
  );
}

function LiveExecutionDuration(props: Props & { title?: string }) {
  const [now, setNow] = useState(Date.now);
  const intervalMs = props.surface === 'header' ? 1000 : 15000;
  useEffect(() => {
    return subscribeVisibleClock(now => {
      setNow(now);
      return intervalMs;
    });
  }, [intervalMs]);
  return <DurationLabel {...props} now={now} />;
}

export function TaskExecutionDuration(props: Props) {
  const { surface, timing, i18n } = props;
  const title = surface === 'header' ? [i18n.locale.startsWith('zh') ? '累计用时（含等待时间）' : 'Elapsed time including waits', taskExecutionTitle(timing, i18n)].filter(Boolean).join('\n') : undefined;
  return isExecutionTicking(timing)
    ? <LiveExecutionDuration key={timing.startedAt} {...props} title={title} />
    : <DurationLabel {...props} now={0} title={title} />;
}
