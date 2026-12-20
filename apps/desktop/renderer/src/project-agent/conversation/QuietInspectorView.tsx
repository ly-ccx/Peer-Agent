import { useEffect, useReducer, useRef, useState, type ContextType } from 'react';
import {
  safeWaitExternalUrl,
  type QuietItemDetail,
  type QuietInspectTarget,
  type MatterSummary,
} from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { PeerIcon } from '../../ui/icons';
import { quietLabel, quietWaitSummary } from '../state/quietFeedLabels';
import { quietDuration } from '../state/quietFeedGrouping';
import { initialQuietState, quietReducer } from '../state/quietFeedInspectorState';
import { ActorIcon, QuietContext, type RailProps } from './QuietEventRow';

export function useQuietInspector(
  findMatter: (id: string) => MatterSummary | undefined,
  openMatter: (matter: MatterSummary) => void,
  hasSession: (id: string) => boolean,
  openSession: (id: string) => void,
  reveal?: () => void,
) {
  const [state, dispatch] = useReducer(quietReducer, initialQuietState);
  const source = useRef<HTMLElement | null>(null);
  const dismiss = () => {
    dispatch({ type: 'inspect', value: null });
    const trigger = source.current;
    source.current = null;
    requestAnimationFrame(() => trigger?.focus({ preventScroll: true }));
  };
  const open: NonNullable<ContextType<typeof QuietContext>>['open'] = (target, trigger, id) => {
    if (target.kind === 'matter') {
      const matter = findMatter(target.matterId);
      if (matter) {
        dispatch({ type: 'inspect', value: null });
        openMatter(matter);
        return;
      }
    }
    if (target.kind === 'work_session' && hasSession(target.sessionId)) {
      dispatch({ type: 'inspect', value: null });
      openSession(target.sessionId);
      return;
    }
    reveal?.();
    source.current = trigger;
    dispatch({
      type: 'inspect',
      value: {
        target,
        itemId: id,
        triggerRowId: trigger.closest<HTMLElement>('[data-conversation-row]')?.dataset.conversationRow,
      },
    });
  };
  const links: NonNullable<ContextType<typeof QuietContext>>['links'] = {
    onOpenEntity: ({ kind, id }, trigger) =>
      open(
        kind === 'matter'
          ? { kind: 'matter', matterId: id }
          : kind === 'session'
            ? { kind: 'work_session', sessionId: id }
            : kind === 'mail'
              ? { kind: 'cross_bot_mail', messageId: id }
              : { kind: 'event_wait', waitId: id },
        trigger,
      ),
  };
  return { state, dispatch, open, links, dismiss, target: state.activeQuietInspect?.target };
}

type Props = {
  workspaceId: string;
  target: QuietInspectTarget;
  i18n: RailProps['i18n'];
  back: () => void;
  close: () => void;
  onMatter: (matter: Pick<MatterSummary, 'matterId' | 'title' | 'number'>) => void;
  onTask: (id: string) => void;
};
export function QuietInspectorView({ target, workspaceId, i18n, back, close, onTask, onMatter }: Props) {
  const [attempt, retry] = useReducer((n) => n + 1, 0);
  const [result, set] = useState<QuietItemDetail | 'missing' | 'failed'>();
  const button = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    let active = true;
    button.current?.focus({ preventScroll: true });
    set(undefined);
    clientApi
      .projectBotReadQuietItemDetail({ workspaceId, target })
      .then((r) => {
        if (active) set(r.ok ? r.detail : r.code === 'NOT_FOUND' ? 'missing' : 'failed');
      })
      .catch(() => {
        if (active) set('failed');
      });
    return () => {
      active = false;
    };
  }, [workspaceId, target, attempt]);
  return (
    <section className="quiet-detail" data-target={target.kind}>
      <header>
        <button ref={button} type="button" onClick={back}>
          <PeerIcon name="arrowLeft" size={14} />
          {i18n.t('projectAgent.quiet.back')}
        </button>
        <button type="button" onClick={close} aria-label={i18n.t('projectAgent.quiet.close')}>
          <PeerIcon name="close" size={16} />
        </button>
      </header>
      {!result ? (
        <p role="status">{i18n.t('projectAgent.chat.loading')}</p>
      ) : result === 'missing' ? (
        <p>{i18n.t('projectAgent.quiet.missing')}</p>
      ) : result === 'failed' ? (
        <p>
          {i18n.t('projectAgent.quiet.failed')}
          <button type="button" onClick={retry}>
            {i18n.t('resources.retryRead')}
          </button>
        </p>
      ) : (
        <Details workspaceId={workspaceId} onMatter={onMatter} detail={result} i18n={i18n} onTask={onTask} />
      )}
    </section>
  );
}
function Details({
  detail: d,
  i18n,
  onTask,
  onMatter,
  workspaceId,
}: Pick<Props, 'i18n' | 'onTask' | 'onMatter' | 'workspaceId'> & { detail: QuietItemDetail }) {
  switch (d.kind) {
    case 'silent_turn': {
      const s = d.summary;
      return (
        <>
          <h3>{quietDuration(s.durationMs, i18n)}</h3>
          <p className="quiet-subtitle">{quietLabel(i18n, 'trigger', s.triggerKind)}</p>
          <dl>
            <dt>{i18n.t('projectAgent.quiet.activity')}</dt>
            <dd>
              {i18n.t('projectAgent.quiet.tools', { count: s.toolCount })} ·{' '}
              {i18n.t('projectAgent.quiet.commands', { count: s.commandCount })}
            </dd>
            {d.traceRef && (
              <>
                <dt>{i18n.t('projectAgent.quiet.trace')}</dt>
                <dd>{d.traceRef}</dd>
              </>
            )}
          </dl>
          {s.stepsPreview.length > 0 && (
            <ol className="quiet-step-list">
              {s.stepsPreview.map((step, i) => (
                <li key={i}>
                  <PeerIcon name="terminal" size={14} />
                  <code title={step.label}>{step.label}</code>
                  {['ok', 'completed', 'success'].includes(step.status) && <PeerIcon name="check" size={13} />}
                  <span>{quietLabel(i18n, 'step', step.status)}</span>
                </li>
              ))}
            </ol>
          )}
        </>
      );
    }
    case 'cross_bot_mail':
      return (
        <>
          <h3>
            <ActorIcon actor={d.sender} />
            {d.sender.displayName}
          </h3>
          <p className="quiet-subtitle">{quietLabel(i18n, 'mail', d.deliveryState)}</p>
          <dl>
            <dt>{i18n.t('projectAgent.quiet.correlation')}</dt>
            <dd>{d.correlationId}</dd>
          </dl>
          <strong>{d.subject}</strong>
          <p className="quiet-body">{d.body}</p>
        </>
      );
    case 'event_wait': {
      const url = safeWaitExternalUrl(d.waitKind, d.externalUrl ?? '');
      const kind = quietLabel(i18n, 'waitKind', d.waitKind);
      const date = (value: string) => new Date(value).toLocaleString(i18n.locale);
      return (
        <>
          <h3>{d.title && d.title !== d.waitKind ? d.title : kind}</h3>
          <p className="quiet-subtitle">
            <i className="quiet-dot" />
            {quietLabel(i18n, 'wait', d.status)}
          </p>
          <dl>
            {d.title && d.title !== d.waitKind && (
              <>
                <dt>{i18n.t('projectAgent.quiet.waitType')}</dt>
                <dd>{kind}</dd>
              </>
            )}
            <dt>{i18n.t('projectAgent.quiet.created')}</dt>
            <dd>{date(d.createdAt)}</dd>
            {d.deadlineAt && (
              <>
                <dt>{i18n.t('projectAgent.quiet.deadline')}</dt>
                <dd>{date(d.deadlineAt)}</dd>
              </>
            )}
          </dl>
          {d.summary && <p className="quiet-body">{quietWaitSummary(i18n, d.summary)}</p>}
          {url && (
            <button type="button" onClick={() => void clientApi.openBrowserExternal(url)}>
              {i18n.t('projectAgent.quiet.github')}
              <PeerIcon name="externalLink" size={14} />
            </button>
          )}
        </>
      );
    }
    default:
      return (
        <>
          <h3>{d.title}</h3>
          <p className="quiet-subtitle">{quietLabel(i18n, 'work', d.status)}</p>
          <p className="quiet-body">{d.summary}</p>
          {d.kind === 'matter' ? (
            <OpenMatter {...{ i18n, workspaceId, onMatter }} matterId={d.matterId} />
          ) : (
            <button type="button" onClick={() => onTask(d.sessionId)}>
              {i18n.t('projectAgent.quiet.task')}
            </button>
          )}
        </>
      );
  }
}

function OpenMatter({
  i18n,
  workspaceId,
  matterId,
  onMatter,
}: Pick<Props, 'i18n' | 'workspaceId' | 'onMatter'> & { matterId: string }) {
  const [status, setStatus] = useState<'idle' | 'pending' | 'missing' | 'failed'>('idle');
  const live = useRef(false);
  useEffect(() => {
    live.current = true;
    return () => {
      live.current = false;
    };
  }, []);
  async function locate() {
    setStatus('pending');
    try {
      const result = await clientApi.projectMatter({
        method: 'get',
        workspaceId,
        matterId,
        page: { activityLimit: 1, runLimit: 1 },
      });
      if (!live.current) return;
      if (result.ok) onMatter(result.matter);
      else setStatus(result.code === 'NOT_FOUND' ? 'missing' : 'failed');
    } catch {
      if (live.current) setStatus('failed');
    }
  }
  return status === 'missing' ? (
    <p role="status">{i18n.t('projectAgent.quiet.missing')}</p>
  ) : (
    <button type="button" onClick={locate} disabled={status === 'pending'}>
      {i18n.t(status === 'failed' ? 'resources.retryRead' : 'projectAgent.quiet.task')}
    </button>
  );
}
