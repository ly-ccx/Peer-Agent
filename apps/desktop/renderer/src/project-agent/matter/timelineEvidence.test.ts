import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import ts from 'typescript';
import type { EvidenceSourceDescription } from '@peer-agent/protocol';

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
const timelineEvidence = load('./timelineEvidence.ts', {}) as typeof import('./timelineEvidence');
const { filterHumanTimelineEvidenceRefs, isHumanTimelineEvidenceRef, isReadableEvidencePathOrUrl } = timelineEvidence;
const seen: string[][] = [];
let mockSources: EvidenceSourceDescription[] = [];
const { MatterEvidence, MatterSettledEvidence } = load('./MatterEvidence.tsx', {
  react, 'react/jsx-runtime': jsx,
  './timelineEvidence': timelineEvidence,
  '../../ui/icons': {
    resolveCraftedObjectKind,
    CraftedObjectIcon: (props: { kind?: string }) => createElement('svg', { 'data-icon': 'object', 'data-kind': props.kind }),
    PeerIcon: (props: { name?: string }) => createElement('svg', { 'data-icon': props.name }),
  },
  '../drawer/EvidenceView': {
    evidenceLabel: (source?: EvidenceSourceDescription) => (source?.browserCapsule ? '浏览器截图' : source?.toolName ? `tool:${source.toolName}` : 'evidence'),
    evidenceTime: () => '',
  },
  '../conversation/useEvidenceSources': {
    useEvidenceSources: (refs: readonly string[]) => {
      seen.push([...refs]);
      return { value: mockSources };
    },
  },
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
  mockSources = [];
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

test('timeline evidence predicates match the human projection and filter machine tool refs', () => {
  const dropped = [
    calls[0], `${calls[0]}.json`, 'TOOL-RESULT://CALL-00491945-902C-46D4-AA1F-5B3C6B1E1234',
    'local-file-artifact://handle', 'local-shell-artifact://handle/stdout', 'local-git-artifact://repo',
    'working-plan://plan-1', 'goal-plan://plan-1',
    'tool-attempt://call-00491945-902c-46d4-aa1f-5b3c6b1e1234',
    'tool-call://call-123', 'TOOL-CALL://edit_file',
    'mcp://server/tool', 'mcp-tool://call-1',
    'mcp-eac14c86-3d70-4d17-b076-a0f049dd6663', 'MCP-1', 'mcp-denied',
    '/tmp/mcp-00491945-902c-46d4-aa1f-5b3c6b1e1234.json',
    'call-1645', 'call_abc123', 'toolu_01AbCdEf', 'fc_9988aabb',
    historical[0], `C:\\tmp\\conversations\\c.tool-results\\${other}.json`,
    'call-00491945-902c-46d4-aa1f-5b3c6b1e1234', 'c'.repeat(32), `${'d'.repeat(64)}.txt`, `${'d'.repeat(64)}.JSON`, '  ',
  ];
  for (const reference of dropped) assert.equal(isHumanTimelineEvidenceRef(reference), false, reference);
  const kept = [
    'runs/run-1/report.md', 'runs/run-1/diff.json', 'src/app.tsx', 'notes.txt',
    'mcp-registry.json', 'docs/mcp-guide.md',
    'https://github.com/org/repo/pull/12', 'local-file://src/app.tsx',
    'e'.repeat(31), 'f'.repeat(65),
  ];
  for (const reference of kept) {
    assert.equal(isHumanTimelineEvidenceRef(reference), true, reference);
  }
  for (const readable of ['runs/run-1/report.md', 'src/app.tsx', 'notes.txt', 'https://github.com/org/repo/pull/12', 'local-file://src/app.tsx']) {
    assert.equal(isReadableEvidencePathOrUrl(readable), true, readable);
  }
  for (const opaque of ['edit_file', 'ev-999', 'opaque-scheme://bare-id', 'tool.edit_file', 'e'.repeat(31)]) {
    assert.equal(isReadableEvidencePathOrUrl(opaque), false, opaque);
  }
});

test('MatterEvidence keeps real deliverables and browserCapsule while dropping metadata-only dead tool refs', () => {
  seen.length = 0;
  mockSources = [
    {
      evidenceRef: 'obs-browser-1',
      toolName: 'browser_screenshot',
      createdAt: '2026-12-14T00:00:00.000Z',
      browserCapsule: {
        targetKind: 'managed_isolated',
        sensitivityClass: 'D1',
        documentEpoch: 1,
        capturedAt: '2026-12-14T00:00:00.000Z',
        preview: { dataUrl: 'data:image/png;base64,AA==', width: 320, height: 200 },
      },
    },
    { evidenceRef: 'ev-edit-1', toolName: 'edit_file' },
    { evidenceRef: 'ev-write-2', toolName: 'write_file' },
    { evidenceRef: 'ev-patch-3', toolName: 'apply_patch' },
    { evidenceRef: 'ev-read-4', toolName: 'read_file' },
    { evidenceRef: 'ev-bash-5', toolName: 'bash' },
  ];
  const refs = [
    'runs/run-1/report.md',
    'src/app.tsx',
    'notes.txt',
    'https://github.com/org/repo/pull/12',
    'obs-browser-1',
    'ev-edit-1',
    'ev-write-2',
    'ev-patch-3',
    'ev-read-4',
    'ev-bash-5',
    'ev-orphan-6',
    'mcp-eac14c86-3d70-4d17-b076-a0f049dd6663',
    'tool-call://call-77',
  ];
  const html = renderToStaticMarkup(createElement(MatterEvidence, {
    refs, owner: '交付快照', i18n: {} as never, context: { workspaceId: 'desktop', matterId: 'm-1' }, onOpen() {},
  }));
  assert.equal(seen[0]?.includes('mcp-eac14c86-3d70-4d17-b076-a0f049dd6663'), false);
  assert.equal(seen[0]?.includes('tool-call://call-77'), false);
  assert.equal((html.match(/class="matter-evidence"/g) ?? []).length, 5);
  assert.match(html, /<strong>report\.md<\/strong>/);
  assert.match(html, /<strong>app\.tsx<\/strong>/);
  assert.match(html, /<strong>notes\.txt<\/strong>/);
  assert.match(html, /<strong>https:\/\/github\.com\/org\/repo\/pull\/12<\/strong>/);
  assert.match(html, /<strong>浏览器截图<\/strong>/);
  assert.doesNotMatch(html, /tool:edit_file|tool:write_file|tool:apply_patch|tool:read_file|tool:bash|ev-orphan-6|>evidence</);

  // When only dead refs remain, MatterEvidence renders nothing while MatterSettledEvidence keeps the trace button.
  const onlyDead = ['ev-edit-1', 'ev-bash-5', 'ev-orphan-6', 'mcp-1', 'tool-call://x'];
  assert.equal(renderToStaticMarkup(createElement(MatterEvidence, {
    refs: onlyDead, owner: '执行已结算', i18n: {} as never, context: { workspaceId: 'desktop' }, onOpen() {},
  })), '');
  const settledDead = renderToStaticMarkup(createElement(MatterSettledEvidence, {
    refs: onlyDead, owner: '执行已结算', traceLabel: '查看执行轨迹', i18n: {} as never, context: { workspaceId: 'desktop' },
    onTrace() {}, onOpen() {},
  }));
  assert.doesNotMatch(settledDead, /matter-object-grid|class="matter-evidence"/);
  assert.match(settledDead, /查看执行轨迹/);
  mockSources = [];
});
