import { useEffect, useId, useRef, useState } from 'react';
import type { WorkingPlanStepStatus, WorkingPlanView } from '@peer-agent/protocol';
import { useMotionAllowed } from '../../app/hooks/useMotionAllowed';
import { PeerIcon, type PeerIconName } from '../../ui/icons';
import '../styles/task-working-plan-strip.css';

type PlanExecutionState = 'running' | 'inactive' | 'stopped' | 'failed' | 'blocked';
type PlanStatus = WorkingPlanStepStatus | 'stopped' | 'failed' | 'inactive';

const stepIcons: Record<Exclude<PlanStatus, 'in_progress'>, PeerIconName> = {
  pending: 'circle',
  completed: 'check',
  blocked: 'warning',
  stopped: 'pause',
  failed: 'warning',
  inactive: 'pause',
};

function PlanIndicator({ status, animate = false }: { status: PlanStatus; animate?: boolean }) {
  return (
    <span className="bot-working-plan-indicator" data-status={status} aria-hidden="true">
      {status === 'in_progress' ? (
        <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" strokeWidth="2" focusable="false">
          <circle className="bot-working-plan-spinner-track" cx="12" cy="12" r="8" />
          <path className={animate ? 'bot-working-plan-spinner motion-spin' : 'bot-working-plan-spinner'}
            d="M12 4a8 8 0 0 1 8 8" strokeLinecap="round" />
        </svg>
      ) : <PeerIcon name={stepIcons[status]} size={16} />}
    </span>
  );
}

export function TaskWorkingPlanStrip({ workingPlan, isZh, executionState }: {
  readonly workingPlan?: WorkingPlanView;
  readonly isZh: boolean;
  readonly executionState: PlanExecutionState;
}) {
  const [hovered, setHovered] = useState(false);
  const [pinned, setPinned] = useState(false);
  const hoverTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const root = useRef<HTMLElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const detailsId = useId();
  const motionAllowed = useMotionAllowed();
  const expanded = hovered || pinned;

  function endHover() {
    if (hoverTimer.current !== null) clearTimeout(hoverTimer.current);
    hoverTimer.current = null;
  }

  useEffect(() => () => {
    if (hoverTimer.current !== null) clearTimeout(hoverTimer.current);
  }, []);

  useEffect(() => {
    const element = root.current;
    if (!element || !expanded) return;
    const document = element.ownerDocument;
    function dismiss() {
      setPinned(false);
      setHovered(false);
    }
    const onPointerDown = (event: PointerEvent) => {
      if (event.target instanceof Node && !element.contains(event.target)) dismiss();
    };
    function onKeyDown(event: KeyboardEvent) {
      if (event.key !== 'Escape' || event.defaultPrevented) return;
      if (element?.contains(document.activeElement)) {
        event.preventDefault();
        trigger.current?.focus({ preventScroll: true });
      }
      dismiss();
    }
    document.addEventListener('pointerdown', onPointerDown);
    document.addEventListener('keydown', onKeyDown);
    return () => {
      document.removeEventListener('pointerdown', onPointerDown);
      document.removeEventListener('keydown', onKeyDown);
    };
  }, [expanded]);

  if (!workingPlan?.steps.length) return null;

  const current = workingPlan.steps.find(step => step.status === 'in_progress');
  const { blocked, completed, total } = workingPlan;
  let status: PlanStatus = 'pending';
  if (executionState === 'failed' || executionState === 'stopped' || executionState === 'blocked') {
    status = executionState;
  } else if (current && executionState === 'running') {
    status = 'in_progress';
  } else if (blocked > 0) {
    status = 'blocked';
  } else if (completed === total) {
    status = 'completed';
  } else if (current) {
    status = 'inactive';
  }

  const statuses = isZh
    ? { pending: '待处理', in_progress: '进行中', completed: '已完成', blocked: '受阻', stopped: '已停止', failed: '执行失败', inactive: '未在执行' }
    : { pending: 'Pending', in_progress: 'In progress', completed: 'Completed', blocked: 'Blocked', stopped: 'Stopped', failed: 'Failed', inactive: 'Inactive' };
  const planLabel = isZh ? '执行计划' : 'Working plan';
  const preview = status === 'in_progress' ? current?.title : statuses[status];
  const progressLabel = isZh ? `已完成 ${completed} 项，共 ${total} 项` : `${completed} of ${total} steps completed`;

  return (
    <section ref={root} className="bot-working-plan" aria-label={planLabel}
      onPointerLeave={event => {
        endHover();
        const focus = event.currentTarget.ownerDocument.activeElement;
        if (!event.currentTarget.contains(focus) || focus === trigger.current) setHovered(false);
      }}
      onBlur={event => {
        if (!event.currentTarget.contains(event.relatedTarget)) {
          endHover();
          setHovered(false);
          setPinned(false);
        }
      }}
    >
      <button ref={trigger}
        className="bot-working-plan-strip"
        type="button"
        aria-label={isZh ? (expanded ? '收起执行计划' : '展开执行计划') : (expanded ? 'Collapse working plan' : 'Expand working plan')}
        aria-expanded={expanded}
        aria-controls={detailsId}
        aria-describedby={expanded ? undefined : `${detailsId}-preview ${detailsId}-count`}
        onPointerEnter={event => {
          if (event.pointerType !== 'mouse' || expanded) return;
          hoverTimer.current = setTimeout(() => {
            hoverTimer.current = null;
            setHovered(true);
          }, 120);
        }}
        onClick={() => {
          endHover();
          setHovered(false);
          setPinned(!pinned);
        }}
      >
        {!expanded ? <PlanIndicator status={status} animate={motionAllowed} /> : null}
        <span id={`${detailsId}-preview`} className="bot-working-plan-preview" title={expanded ? undefined : preview}>
          {expanded ? planLabel : preview}
        </span>
        {!expanded ? <span id={`${detailsId}-count`} className="bot-working-plan-count" aria-label={progressLabel}>{completed}/{total}</span> : null}
        <PeerIcon name="chevronUp" className="bot-working-plan-chevron" size={14} />
      </button>
      <div id={detailsId} className="bot-working-plan-details" role="region" inert={!expanded}
        aria-hidden={!expanded} aria-label={isZh ? '计划步骤' : 'Plan steps'} data-open={expanded}>
        <div className="bot-working-plan-head">
          <PlanIndicator status={status} animate={expanded && motionAllowed} />
          <span className="bot-working-plan-count" aria-hidden="true">{completed}/{total}</span>
          <span>{statuses[status]}</span>
        </div>
        <div className="bot-working-plan-track" role="progressbar" aria-label={planLabel}
          aria-valuemin={0} aria-valuemax={total} aria-valuenow={completed} aria-valuetext={progressLabel}>
          <div className="bot-working-plan-fill" style={{ transform: `scaleX(${completed / total})` }} />
        </div>
        <div className="bot-working-plan-scroll" tabIndex={0}>
          <ol className="bot-working-plan-steps" role="list">
            {workingPlan.steps.map((step, index) => {
              const stepStatus = step.status === 'in_progress' && status !== 'in_progress' ? 'inactive' : step.status;
              const supporting = [
                step.check && `${isZh ? '验证' : 'Check'} · ${step.check}`,
                step.note && `${isZh ? '备注' : 'Note'} · ${step.note}`,
              ].filter(Boolean).join('　');
              return (
                <li key={index} data-status={stepStatus} aria-current={stepStatus === 'in_progress' ? 'step' : undefined}>
                  <PlanIndicator status={stepStatus} animate={expanded && motionAllowed} />
                  <div className="bot-working-plan-step-copy">
                    <div className="bot-working-plan-step-title">
                      {stepStatus === 'blocked' || stepStatus === 'inactive'
                        ? <span className="bot-working-plan-step-status">{statuses[stepStatus]}</span>
                        : <span className="bot-sr">{statuses[stepStatus]} </span>}
                      <span>{step.title}</span>
                    </div>
                    {supporting ? <small className="bot-working-plan-note" title={supporting}>{supporting}</small> : null}
                  </div>
                </li>
              );
            })}
          </ol>
          {workingPlan.invariants?.length ? (
            <div className="bot-working-plan-invariants">
              <span>{isZh ? '执行约束' : 'Invariants'}</span>
              <ul>{workingPlan.invariants.map((invariant, index) => <li key={index}>{invariant}</li>)}</ul>
            </div>
          ) : null}
        </div>
      </div>
    </section>
  );
}
