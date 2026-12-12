import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import ts from 'typescript';

function load(name: string, imports: Record<string, unknown>) {
  const exports: Record<string, unknown> = {};
  runInNewContext(ts.transpileModule(readFileSync(new URL(name, import.meta.url), 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX, target: ts.ScriptTarget.ES2022 },
  }).outputText, { exports, require(id: string) { assert.ok(Object.hasOwn(imports, id), id); return imports[id]; } });
  return exports;
}

const react = await import('react');
const jsx = await import('react/jsx-runtime');
const { resolveCraftedObjectKind } = load('../../ui/icons/craftedObjectKind.ts', {}) as typeof import('../../ui/icons/craftedObjectKind');
const { filterHumanTimelineEvidenceRefs, isHumanTimelineEvidenceRef } = load('./timelineEvidence.ts', {}) as typeof import('./timelineEvidence');
const seen: string[][] = [];
const { MatterEvidence, MatterSettledEvidence } = load('./MatterEvidence.tsx', {
  react, 'react/jsx-runtime': jsx,
  './timelineEvidence': { filterHumanTimelineEvidenceRefs, isHumanTimelineEvidenceRef },
  '../../ui/icons': {
    resolveCraftedObjectKind,
    CraftedObjectIcon: () => createElement('svg', { 'data-icon': 'object' }),
    PeerIcon: (props: { name?: string }) => createElement('svg', { 'data-icon': props.name }),
  },
  '../drawer/EvidenceView': { evidenceLabel: () => 'evidence', evidenceTime: () => '' },
  '../conversation/useEvidenceSources': { useEvidenceSources: (refs: readonly string[]) => { seen.push([...refs]); return { value: [] }; } },
}) as typeof import('./MatterEvidence');

const hash = 'a'.repeat(64);
const other = 'b'.repeat(64);
const calls = Array.from({ length: 8 }, (_, index) => `tool-result://call-00491945-902c-46d4-aa1f-5b3c6b1e123${index}`);
const historical = [
  `/var/folders/peer/conversations/matter.tool-results/${hash}.json`,
  `/var/folders/peer/conversations/matter.tool-results/${other}.json`,
  ...calls,
  'runs/run-1/report.md',
];

test('historical settled evidence keeps the deliverable and drops process refs before read', () => {
  assert.deepEqual([...filterHumanTimelineEvidenceRefs(historical)], ['runs/run-1/report.md']);
  seen.length = 0;
  const html = renderToStaticMarkup(createElement(MatterSettledEvidence, {
    refs: historical, owner: '执行已结算', traceLabel: '查看执行轨迹', i18n: {} as never, context: { workspaceId: 'desktop' },
    onTrace() {}, onOpen() {},
  }));
  assert.match(html, /report\.md/);
  assert.match(html, /查看执行轨迹/);
  assert.match(html, /data-icon="terminal"/);
  assert.equal(html.includes('call-'), false);
  assert.equal(html.includes(hash), false);
  assert.equal(html.includes(other), false);
  assert.deepEqual(seen, [['runs/run-1/report.md']]);
  seen.length = 0;
  renderToStaticMarkup(createElement(MatterEvidence, {
    refs: historical, owner: '执行已结算', i18n: {} as never, context: { workspaceId: 'desktop' },
  }));
  assert.deepEqual(seen, [['runs/run-1/report.md']]);
});

test('timeline evidence predicates match the human projection', () => {
  const dropped = [
    calls[0], `${calls[0]}.json`, 'TOOL-RESULT://CALL-00491945-902C-46D4-AA1F-5B3C6B1E1234',
    'local-file-artifact://handle', 'local-shell-artifact://handle/stdout', 'local-git-artifact://repo',
    'working-plan://plan-1', 'tool-attempt://call-00491945-902c-46d4-aa1f-5b3c6b1e1234',
    historical[0], `C:\\tmp\\conversations\\c.tool-results\\${other}.json`,
    'call-00491945-902c-46d4-aa1f-5b3c6b1e1234', 'c'.repeat(32), `${'d'.repeat(64)}.txt`, `${'d'.repeat(64)}.JSON`, '  ',
  ];
  for (const reference of dropped) assert.equal(isHumanTimelineEvidenceRef(reference), false, reference);
  for (const reference of ['runs/run-1/report.md', 'runs/run-1/diff.json', 'src/app.tsx', 'notes.txt', 'https://github.com/org/repo/pull/12', 'local-file://src/app.tsx', 'e'.repeat(31), 'f'.repeat(65)]) {
    assert.equal(isHumanTimelineEvidenceRef(reference), true, reference);
  }
});
