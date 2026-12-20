import { createI18n } from '@peer-agent/i18n';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import ts from 'typescript';
import type { WorkingPlanView } from '@peer-agent/protocol';

const plan: WorkingPlanView = {
  epoch: 0,
  revision: 1,
  updatedAt: '2026-11-27T00:00:00Z',
  completed: 1,
  total: 4,
  blocked: 1,
  invariants: ['Keep the workspace read-only'],
  steps: [
    { title: 'Read the brief', status: 'completed', note: 'Long completed note' },
    { title: 'Verify the output', status: 'in_progress', check: 'Compare results' },
    { title: 'Write the summary', status: 'pending' },
    { title: 'Confirm deployment', status: 'blocked', note: 'Waiting for a maintainer' },
  ],
};

function component(motionAllowed = true) {
  let disclosure = 'closed';
  const jsx = (type: unknown, props: unknown) => typeof type === 'function' ? type(props) : { type, props };
  const imports: Record<string, unknown> = {
    '@peer-agent/i18n': { createI18n },
    react: {
      useEffect() {},
      useLayoutEffect() {},
      useRef: (current: unknown) => ({ current }),
      useId: () => 'working-plan-details',
      useState() {
        return [disclosure, (value: string) => { disclosure = value; }];
      },
    },
    'react/jsx-runtime': { jsx, jsxs: jsx, Fragment: 'fragment' },
    '../../app/hooks/useMotionAllowed': { useMotionAllowed: () => motionAllowed },
    '../../ui/icons': { PeerIcon: 'icon' },
    '../styles/task-working-plan-strip.css': {},
  };
  const exports = {} as typeof import('./TaskWorkingPlanStrip');
  runInNewContext(ts.transpileModule(readFileSync(new URL('./TaskWorkingPlanStrip.tsx', import.meta.url), 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
  }).outputText, { exports, require: (id: string) => imports[id] });
  return (props: Partial<Parameters<typeof exports.TaskWorkingPlanStrip>[0]> = {}) => {
    return exports.TaskWorkingPlanStrip({ executionState: 'running', isZh: false, workingPlan: plan, ...props });
  };
}

function nodes(tree: any, type: string): any[] {
  if (Array.isArray(tree)) return tree.flatMap(child => nodes(child, type));
  if (!tree || typeof tree !== 'object') return [];
  return [...(tree.type === type ? [tree] : []), ...nodes(tree.props?.children, type)];
}

test('native disclosure replaces the pill with the plan and an accessible header close button', () => {
  const render = component();
  const collapsed = render();
  const [toggle] = nodes(collapsed, 'button');
  const [region] = nodes(collapsed, 'div').filter(node => node.props.role === 'region');
  assert.equal(toggle.props.type, 'button');
  assert.equal(toggle.props['aria-expanded'], false);
  assert.equal(toggle.props['aria-controls'], region.props.id);
  assert.equal(toggle.props.inert, false);
  assert.equal(region.props.inert, true);
  assert.match(JSON.stringify(toggle), /In progress .*1 blocked/);

  toggle.props.onClick();
  const expanded = render();
  const [opened, close] = nodes(expanded, 'button');
  assert.equal(opened.props['aria-expanded'], true);
  assert.equal(opened.props.inert, true);
  assert.equal(close.props['aria-label'], 'Collapse working plan');
  assert.equal(close.props.type, 'button');
  const details = nodes(expanded, 'div').find(node => node.props.id === region.props.id);
  assert.equal(details.props.inert, false);
  const directDetailChildren = Array.from<any>(details.props.children).filter(Boolean);
  assert.deepEqual(
    directDetailChildren.map(child => child.props.className),
    ['bot-working-plan-head', 'bot-working-plan-scroll'],
  );
  const head = directDetailChildren[0];
  const headLabel = nodes(head, 'span').find(node => node.props.className === 'bot-working-plan-head-label');
  assert.equal(Array.from(headLabel.props.children).join(''), 'Working plan · In progress (1 blocked)');
  const meterWrap = head.props.children.at(-1);
  assert.equal(meterWrap.props.className, 'bot-working-plan-meter-wrap');
  assert.equal(meterWrap.props.children.at(-1), close);
  const progressbar = nodes(head, 'div').find(node => node.props.role === 'progressbar');
  assert.ok(progressbar, 'progressbar must live inside .bot-working-plan-head');
  assert.equal(progressbar.props.className, 'bot-working-plan-track');
  assert.equal(progressbar.props['aria-valuenow'], 1);
  assert.equal(progressbar.props['aria-valuemax'], 4);
  assert.equal(progressbar.props['aria-valuemin'], 0);
  assert.equal(nodes(expanded, 'li').filter(node => JSON.stringify(node).includes('Verify the output')).length, 1);
  const stepList = nodes(expanded, 'ol')[0];
  const [completed, active, pending, blocked] = nodes(stepList, 'li');
  assert.equal(completed.props['data-status'], 'completed');
  assert.equal(nodes(completed, 'small')[0].props.title, 'Note · Long completed note');
  assert.equal(active.props['aria-current'], 'step');
  assert.equal(pending.props['data-status'], 'pending');
  assert.match(JSON.stringify(blocked), /Blocked.*Waiting for a maintainer/);
  assert.match(JSON.stringify(expanded), /Keep the workspace read-only/);

  close.props.onClick();
  assert.equal(nodes(render(), 'button')[0].props['aria-expanded'], false);
});

test('mini progress meter lives inside the header and switches to danger state when blocked or failed', () => {
  const render = component();
  const [toggle] = nodes(render(), 'button');
  toggle.props.onClick();

  const runningZh = render({ isZh: true, executionState: 'running' });
  const head = nodes(runningZh, 'div').find(node => node.props.className === 'bot-working-plan-head');
  assert.ok(head);
  const headLabel = nodes(head, 'span').find(node => node.props.className === 'bot-working-plan-head-label');
  assert.equal(Array.from(headLabel.props.children).join(''), '执行计划 · 进行中（1 步受阻）');
  const runningTrack = nodes(head, 'div').find(node => node.props.role === 'progressbar');
  assert.ok(runningTrack);
  assert.equal(runningTrack.props['aria-label'], '执行计划');
  assert.equal(runningTrack.props['aria-valuenow'], 1);
  assert.equal(runningTrack.props['aria-valuemax'], 4);
  const runningFill = nodes(runningTrack, 'div').find(node => node.props.className === 'bot-working-plan-fill');
  assert.equal(runningFill.props['data-status'], 'in_progress');
  assert.equal(runningFill.props.style.transform, 'scaleX(0.25)');

  for (const executionState of ['blocked', 'failed'] as const) {
    const tree = render({ executionState });
    const details = nodes(tree, 'div').find(node => node.props.className === 'bot-working-plan-details');
    const track = nodes(tree, 'div').find(node => node.props.role === 'progressbar');
    const fill = nodes(track, 'div').find(node => node.props.className === 'bot-working-plan-fill');
    assert.equal(details.props['data-status'], executionState, executionState);
    assert.equal(track.props['data-status'], executionState, executionState);
    assert.equal(fill.props['data-status'], executionState, executionState);
  }

  const blockedPlan: WorkingPlanView = {
    ...plan,
    steps: [
      { title: 'Read the brief', status: 'completed' },
      { title: 'Confirm deployment', status: 'blocked' },
      { title: 'Write the summary', status: 'pending' },
      { title: 'Publish notes', status: 'pending' },
    ],
  };
  const blockedByStep = render({ workingPlan: blockedPlan, executionState: 'running' });
  const blockedFill = nodes(blockedByStep, 'div').find(node => node.props.className === 'bot-working-plan-fill');
  assert.equal(blockedFill.props['data-status'], 'in_progress');

  const css = readFileSync(new URL('../styles/task-working-plan-strip.css', import.meta.url), 'utf8');
  assert.match(css, /\.bot-working-plan-head\s*\{[^}]*border-bottom:\s*1px solid var\(--chrome-hairline\)/);
  assert.match(css, /\.bot-working-plan-track\s*\{[^}]*width:\s*56px;[^}]*height:\s*5px;/);
  assert.match(css, /\.bot-working-plan-fill\s*\{[^}]*background:\s*var\(--state-success\)/);
  assert.match(css, /\.bot-working-plan-fill:is\(\[data-status="blocked"\],\s*\[data-status="failed"\]\)\s*\{[^}]*background:\s*var\(--state-danger\)/);
});

test('invariants render in an inset sub-card with shieldCheck icon and omit when absent', () => {
  const render = component();
  const [toggle] = nodes(render(), 'button');
  toggle.props.onClick();

  const withInvariants = render({
    isZh: true,
    workingPlan: {
      ...plan,
      invariants: ['本地原片只读', '保留原始验证证据'],
    },
  });
  const scroll = nodes(withInvariants, 'div').find(node => node.props.className === 'bot-working-plan-scroll');
  const invariantsBox = nodes(scroll, 'div').find(node => node.props.className === 'bot-working-plan-invariants');
  assert.ok(invariantsBox, 'expected .bot-working-plan-invariants inside .bot-working-plan-scroll');
  const invariantsHead = nodes(invariantsBox, 'div').find(node => node.props.className === 'bot-working-plan-invariants-head');
  assert.ok(invariantsHead, 'expected .bot-working-plan-invariants-head');
  const [shieldIcon] = nodes(invariantsHead, 'icon');
  assert.equal(shieldIcon?.props.name, 'shieldCheck');
  assert.equal(shieldIcon?.props.size, 13);
  assert.match(JSON.stringify(invariantsHead), /执行约束/);
  const items = nodes(invariantsBox, 'li');
  assert.equal(items.length, 2);
  assert.equal(items[0].props.children, '本地原片只读');
  assert.equal(items[1].props.children, '保留原始验证证据');

  for (const empty of [undefined, [] as const]) {
    const withoutInvariants = render({ workingPlan: { ...plan, invariants: empty } });
    assert.equal(
      nodes(withoutInvariants, 'div').filter(node => node.props.className === 'bot-working-plan-invariants').length,
      0,
    );
    assert.equal(
      nodes(withoutInvariants, 'icon').filter(node => node.props.name === 'shieldCheck').length,
      0,
    );
  }
});

test('only visible, genuinely active indicators get a spin class', () => {
  const render = component();
  const spinners = (tree: unknown) => nodes(tree, 'path').filter(node => node.props.className.includes('motion-spin'));
  const [trigger] = nodes(render(), 'button');
  assert.equal(spinners(render()).length, 1);

  trigger.props.onClick();
  assert.equal(spinners(render()).length, 2);
  for (const executionState of ['inactive', 'stopped', 'failed', 'blocked'] as const) {
    assert.equal(spinners(render({ executionState })).length, 0, executionState);
  }
  const finished: WorkingPlanView = {
    ...plan, total: 1, completed: 1, blocked: 0, steps: [{ title: 'Verify the output', status: 'completed' }],
  };
  assert.equal(spinners(render({ workingPlan: finished })).length, 0);
  assert.equal(spinners(component(false)()).length, 0);
});

test('working plan strip is absent for missing and empty plans', () => {
  const render = component();
  assert.equal(render({ workingPlan: undefined }), null);
  assert.equal(render({ workingPlan: { ...plan, steps: [] } }), null);
});

test('Bot wait is neutral while hard blockers retain their warning', () => {
  const render = component();
  const workingPlan = { ...plan, total: 3, completed: 0, blocked: 0, steps: [plan.steps[1]!, plan.steps[2]!, plan.steps[2]!] };
  const preview = (state: 'waiting_parent_agent' | 'blocked', isZh: boolean, value = workingPlan) => {
    const [button] = nodes(render({ workingPlan: value, executionState: state, isZh }), 'button');
    return nodes(button, 'span').flatMap(node => node.props.children).join(' ');
  };
  assert.match(preview('waiting_parent_agent', true), /等待主 Bot · 0 \/ 3/);
  assert.match(preview('waiting_parent_agent', false), /Waiting on Bot ·/);
  assert.match(preview('blocked', true), /受阻/);
  assert.match(preview('waiting_parent_agent', true, { ...workingPlan, blocked: 1 }), /受阻/);
});
