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
  let state: boolean[] = [];
  let index = 0;
  const jsx = (type: unknown, props: unknown) => typeof type === 'function' ? type(props) : { type, props };
  const imports: Record<string, unknown> = {
    react: {
      useEffect() {},
      useRef: (current: unknown) => ({ current }),
      useId: () => 'working-plan-details',
      useState() {
        const id = index++;
        return [state[id] ?? false, (value: boolean) => { state[id] = value; }];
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
    index = 0;
    return exports.TaskWorkingPlanStrip({ executionState: 'running', isZh: false, workingPlan: plan, ...props });
  };
}

function nodes(tree: any, type: string): any[] {
  if (Array.isArray(tree)) return tree.flatMap(child => nodes(child, type));
  if (!tree || typeof tree !== 'object') return [];
  return [...(tree.type === type ? [tree] : []), ...nodes(tree.props?.children, type)];
}

test('native disclosure keeps one trigger and removes the repeated current title when expanded', () => {
  const render = component();
  const collapsed = render();
  const [toggle] = nodes(collapsed, 'button');
  const [region] = nodes(collapsed, 'div').filter(node => node.props.role === 'region');
  assert.equal(toggle.props.type, 'button');
  assert.equal(toggle.props['aria-expanded'], false);
  assert.equal(toggle.props['aria-controls'], region.props.id);
  assert.equal(region.props.inert, true);
  assert.match(JSON.stringify(toggle), /Verify the output/);

  toggle.props.onClick();
  const expanded = render();
  const [opened] = nodes(expanded, 'button');
  assert.equal(opened.props['aria-expanded'], true);
  assert.equal(opened.props['aria-label'], 'Collapse working plan');
  assert.equal(nodes(expanded, 'div').find(node => node.props.id === region.props.id).props.inert, false);
  assert.equal(JSON.stringify(expanded).match(/Verify the output/g)?.length, 1);
  assert.equal(nodes(expanded, 'div').find(node => node.props.role === 'progressbar').props['aria-valuenow'], 1);
  const [completed, active, pending, blocked] = nodes(expanded, 'li');
  assert.equal(completed.props['data-status'], 'completed');
  assert.equal(nodes(completed, 'small')[0].props.title, 'Note · Long completed note');
  assert.equal(active.props['aria-current'], 'step');
  assert.equal(pending.props['data-status'], 'pending');
  assert.match(JSON.stringify(blocked), /Blocked.*Waiting for a maintainer/);
  assert.match(JSON.stringify(expanded), /Keep the workspace read-only/);

  opened.props.onClick();
  assert.equal(nodes(render(), 'button')[0].props['aria-expanded'], false);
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
