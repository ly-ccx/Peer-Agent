import { useEffect, useState } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import { subscribeVisibleClock } from '../../app/state/visibleClock';
import { PeerIcon } from '../../ui/icons';
import { ExecutorIcon, executorKindFromRuntime, executorDisplayName } from '../ExecutorIcon';
import type { BotWorkRow } from '../state/botWorkState';
import {
  formatInlineWorkerElapsed,
  inlineElapsedNextDelay,
  resolveInlineWorkerElapsed,
  type InlineWorkerElapsedSpec,
} from '../state/taskExecutionDuration';
import { workerStatus } from '../state/workerStatus';
import { useProjection } from '../state/useBotProjection';

function LiveInlineWorkerRow({
  row,
  kind,
  title,
  status,
  showDot,
  zh,
  startedMs,
  onOpen,
}: {
  readonly row: BotWorkRow;
  readonly kind: ReturnType<typeof executorKindFromRuntime>;
  readonly title: string;
  readonly status: ReturnType<typeof workerStatus>;
  readonly showDot: boolean;
  readonly zh: boolean;
  readonly startedMs: number;
  readonly onOpen: (sessionId: string) => void;
}) {
  const [now, setNow] = useState(Date.now);

  useEffect(() => {
    return subscribeVisibleClock(tickNow => {
      setNow(tickNow);
      return inlineElapsedNextDelay(Math.max(0, tickNow - startedMs));
    });
  }, [startedMs]);

  const elapsed = formatInlineWorkerElapsed({ kind: 'live', startedMs }, now);
  const fullTitle = elapsed ? `${title} · ${status.text} · ${elapsed}` : `${title} · ${status.text}`;

  return (
    <button
      type="button"
      className="bot-inline-worker-row"
      data-session-id={row.id}
      data-tone={status.tone}
      title={fullTitle}
      onClick={() => onOpen(row.id)}
    >
      <ExecutorIcon className="bot-inline-worker-cli" kind={kind} title={executorDisplayName(kind, zh)} />
      <span className="bot-inline-worker-title">{title}</span>
      <span className="bot-inline-worker-status">
        {showDot ? <span className="bot-inline-worker-dot" aria-hidden="true" /> : null}
        <span>{status.text}</span>
      </span>
      {elapsed ? <span className="bot-inline-worker-elapsed">{elapsed}</span> : null}
      <PeerIcon name="chevronRight" size={13} className="bot-inline-worker-arrow" />
    </button>
  );
}

function StaticInlineWorkerRow({
  row,
  kind,
  title,
  status,
  showDot,
  zh,
  elapsedSpec,
  onOpen,
}: {
  readonly row: BotWorkRow;
  readonly kind: ReturnType<typeof executorKindFromRuntime>;
  readonly title: string;
  readonly status: ReturnType<typeof workerStatus>;
  readonly showDot: boolean;
  readonly zh: boolean;
  readonly elapsedSpec: Extract<InlineWorkerElapsedSpec, { kind: 'settled' } | null>;
  readonly onOpen: (sessionId: string) => void;
}) {
  const elapsed = formatInlineWorkerElapsed(elapsedSpec, 0);
  const fullTitle = elapsed ? `${title} · ${status.text} · ${elapsed}` : `${title} · ${status.text}`;

  return (
    <button
      type="button"
      className="bot-inline-worker-row"
      data-session-id={row.id}
      data-tone={status.tone}
      title={fullTitle}
      onClick={() => onOpen(row.id)}
    >
      <ExecutorIcon className="bot-inline-worker-cli" kind={kind} title={executorDisplayName(kind, zh)} />
      <span className="bot-inline-worker-title">{title}</span>
      <span className="bot-inline-worker-status">
        {showDot ? <span className="bot-inline-worker-dot" aria-hidden="true" /> : null}
        <span>{status.text}</span>
      </span>
      {elapsed ? <span className="bot-inline-worker-elapsed">{elapsed}</span> : null}
      <PeerIcon name="chevronRight" size={13} className="bot-inline-worker-arrow" />
    </button>
  );
}

export function ReplyTaskReferences({ rows, i18n, onOpen }: {
  readonly rows: readonly BotWorkRow[];
  readonly i18n: I18nRuntime;
  readonly onOpen: (sessionId: string) => void;
}) {
  const projection = useProjection();
  if (!rows.length) return null;
  const zh = Boolean(i18n.locale?.startsWith('zh'));

  return (
    <div className="bot-reply-task-references bot-inline-worker-feed" role="group" aria-label={i18n.t('projectAgent.chat.work.heading')}>
      {rows.map((row) => {
        const kind = executorKindFromRuntime(row.session?.runtimeIdentity?.runRuntimeKind);
        const title = row.session?.title && row.session.title !== row.id
          ? row.session.title
          : i18n.t('projectAgent.chat.work.related');
        const matterId = row.session?.matterId;
        const projected = matterId
          ? projection?.snapshot?.items.find(m => m.matterId === matterId)
          : undefined;
        const presentation = projected?.presentation ?? row.session?.presentation;
        const statusInput = presentation
          ? { ...(row.session ?? { status: row.status }), presentation }
          : row.verificationReceipt
            ? { ...(row.session ?? {}), status: 'verification_failed' as const }
            : row.session ?? { status: row.status };
        const status = workerStatus(statusInput, i18n);
        const showDot = status.tone !== 'muted';
        const elapsedSpec = resolveInlineWorkerElapsed(row.session, status.tone, presentation?.durationMs);
        if (elapsedSpec?.kind === 'live') {
          return (
            <LiveInlineWorkerRow
              key={row.id}
              row={row}
              kind={kind}
              title={title}
              status={status}
              showDot={showDot}
              zh={zh}
              startedMs={elapsedSpec.startedMs}
              onOpen={onOpen}
            />
          );
        }
        return (
          <StaticInlineWorkerRow
            key={row.id}
            row={row}
            kind={kind}
            title={title}
            status={status}
            showDot={showDot}
            zh={zh}
            elapsedSpec={elapsedSpec}
            onOpen={onOpen}
          />
        );
      })}
    </div>
  );
}
