import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import {
  externalEffortLevels, filterDirectory, rememberEngine, resolveEnginePick, searchEngines, segmentThumbStyle, triggerLabel, triggerTitle,
  type CapsuleEngineChoice,
} from './unifiedRuntimeCapsuleModel.ts';

function engine(index: number, ready = true): CapsuleEngineChoice {
  return {
    id: `engine-${index}`,
    name: `Engine ${index}`,
    subtitle: index % 2 === 0 ? 'ACP · stdio' : 'App Server',
    kind: 'acp',
    ready,
    selectable: ready,
    modelCount: 2,
    models: [
      { id: ':runtime-default', label: '引擎默认模型', defaultModel: true },
      { id: `model-${index}`, label: `model-${index}` },
    ],
    searchText: `alias-${index} protocol-${index % 3}`,
  };
}

const fleet = Array.from({ length: 32 }, (_, index) => engine(index, index % 4 !== 0));

test('external model efforts are ordered after the engine default', () => {
  assert.deepEqual(externalEffortLevels(['high', 'low', 'medium', 'xhigh']), ['default', 'low', 'medium', 'high', 'xhigh']);
  assert.deepEqual(externalEffortLevels(['max', 'default', 'off', 'max', 'future']), ['default', 'off', 'max', 'future']);
  assert.deepEqual(externalEffortLevels(['default', 'future']), ['default', 'future']);
  assert.deepEqual(externalEffortLevels(['ultra', 'none', 'minimal']), ['default', 'none', 'minimal', 'ultra']);
  assert.deepEqual(externalEffortLevels([]), []);
  assert.deepEqual(externalEffortLevels(undefined), []);
});

test('one pill label keeps the engine name only for an external default model', () => {
  assert.equal(triggerLabel('Codex CLI', '引擎默认模型', true), 'Codex CLI');
  assert.equal(triggerLabel('Peer Core', 'RC Bot model A', false), 'RC Bot model A');
  assert.equal(triggerTitle('Codex CLI', 'gpt-5', '高'), 'Codex CLI · gpt-5 · 高');
  assert.equal(triggerTitle('Peer Core', '跟随全局'), 'Peer Core · 跟随全局');
});

test('global search covers more than thirty engines and returns an engine plus model pair', () => {
  assert.ok(fleet.length > 30);
  const broad = searchEngines(fleet, 'engine');
  assert.ok(broad.engines.length >= 30);
  const direct = searchEngines(fleet, 'model-17');
  assert.deepEqual(direct.pairs.map(hit => [hit.engineId, hit.modelId]), [['engine-17', 'model-17']]);
  assert.equal(direct.pairs[0]?.kind, 'pair');
  const alias = searchEngines(fleet, 'alias-8');
  assert.ok(alias.engines.some(hit => hit.engineId === 'engine-8'));
  assert.deepEqual(searchEngines(fleet, '   '), { pairs: [], engines: [] });
});

test('directory filter keeps recent engines pinned and can show only ready ones', () => {
  const filtered = filterDirectory(fleet, '', true, ['engine-6', 'engine-2', 'engine-10', 'engine-14']);
  assert.deepEqual(filtered.recent.map(item => item.id), ['engine-6', 'engine-2', 'engine-10']);
  assert.ok(filtered.recent.every(item => item.ready));
  assert.ok(filtered.rest.every(item => item.ready && !filtered.recent.some(recent => recent.id === item.id)));
  const queried = filterDirectory(fleet, 'protocol-1', false, ['engine-6']);
  assert.deepEqual(queried.recent, []);
  assert.ok(queried.rest.length > 0);
  assert.ok(queried.rest.every(item => item.searchText.includes('protocol-1')));
});

test('the directory omits the All engines heading when the only engine is recent', () => {
  const onlyEngine = engine(1);
  assert.deepEqual(filterDirectory([onlyEngine], '', false, [onlyEngine.id]), {
    recent: [onlyEngine],
    rest: [],
  });
  const capsule = readFileSync(new URL('./UnifiedRuntimeModelCapsule.tsx', import.meta.url), 'utf8');
  assert.match(capsule, /\{directory\.rest\.length\s*\?\s*<div[^>]+>\{zh \? '全部执行引擎' : 'All engines'\}<\/div>\s*:\s*null\}/);
});

test('a locked thread confirms another engine in place and an unlocked thread selects it', () => {
  assert.deepEqual(resolveEnginePick(true, 'engine-1', 'engine-1'), { type: 'same' });
  assert.deepEqual(resolveEnginePick(true, 'engine-1', 'engine-2'), { type: 'confirm' });
  assert.deepEqual(resolveEnginePick(false, 'engine-1', 'engine-2'), { type: 'select' });
  assert.deepEqual(rememberEngine(['a', 'b', 'c'], 'b'), ['b', 'a', 'c']);
  assert.deepEqual(rememberEngine(['a', 'b', 'c'], 'd'), ['d', 'a', 'b']);
});

test('segment thumb uses the measured button box', () => {
  assert.deepEqual(segmentThumbStyle(null), { transform: 'translateX(0px)', width: '0px', opacity: '0' });
  assert.deepEqual(segmentThumbStyle({ offsetLeft: 42, offsetWidth: 80 }), {
    transform: 'translateX(42px)', width: '80px', opacity: '1',
  });
});

test('the capsule surface uses svg icons and the six damped motions', () => {
  const capsule = readFileSync(new URL('./UnifiedRuntimeModelCapsule.tsx', import.meta.url), 'utf8');
  const css = readFileSync(new URL('../styles/unified-runtime-capsule.css', import.meta.url), 'utf8');
  const motion = readFileSync(new URL('../../styles/motion.css', import.meta.url), 'utf8');
  const glyph = /[▾▸‹›×✓↑🔒→↔]/u;
  assert.doesNotMatch(capsule, glyph);
  assert.doesNotMatch(css, glyph);
  assert.match(capsule, /<ExecutorIcon/);
  assert.match(capsule, /<PeerIcon name="chevronDown"/);
  assert.match(capsule, /<PeerIcon name="check"/);
  assert.match(capsule, /<PeerIcon name="lock"/);
  assert.match(css, /height:\s*30px/);
  assert.match(css, /--ui-radius-pill/);
  assert.match(css, /338px/);
  assert.match(css, /translateY\(8px\) scale\(0\.962\)/);
  assert.match(css, /240ms cubic-bezier\(0\.22, 1, 0\.36, 1\)/);
  assert.match(css, /150ms cubic-bezier\(0\.4, 0, 1, 1\)/);
  assert.match(css, /translateX\(-28px\)/);
  assert.match(css, /translateX\(30px\)/);
  assert.match(css, /grid-template-rows:\s*0fr/);
  assert.match(css, /grid-template-rows:\s*1fr/);
  assert.doesNotMatch(css, /@keyframes/);
  assert.match(motion, /@keyframes motion-label-swap/);
  assert.match(motion, /@keyframes motion-check-pop/);
  assert.match(capsule, /className="reasoning-effort-slider"/);
  assert.match(capsule, /aria-label=\{zh \? '思考强度'/);
  assert.match(capsule, /className="is-primary"/);
  assert.match(css, /flex:\s*0 1 auto/);
  assert.match(css, /margin-left:\s*0/);
  assert.match(css, /--chrome-keycap-bg/);
  assert.match(readFileSync(new URL('./ComposerRuntimeCapsule.tsx', import.meta.url), 'utf8'), /manifestId: entry\.manifest\.id/);
});

test('locked actions use compact type, centered hints, svg marks, and a borderless manage link', () => {
  const capsule = readFileSync(new URL('./UnifiedRuntimeModelCapsule.tsx', import.meta.url), 'utf8');
  const css = readFileSync(new URL('../styles/unified-runtime-capsule.css', import.meta.url), 'utf8');
  assert.match(capsule, /<PeerIcon name="refresh" size=\{14\} \/>/);
  assert.match(capsule, /<PeerIcon name="plus" size=\{14\} \/>/);
  assert.match(capsule, /<PeerIcon name="chevronRight" size=\{14\} \/>/);
  assert.match(capsule, /className="unified-runtime-sep"/);
  assert.doesNotMatch(capsule, /管理执行引擎与模型\s*>/);
  assert.match(css, /\.unified-runtime-actions\s*\{[^}]*border-top:\s*1px solid var\(--chrome-hairline\)/);
  assert.match(css, /\.unified-runtime-action\s*\{[^}]*font-size:\s*12\.5px/);
  assert.match(css, /\.unified-runtime-action \.pa-dropdown-item-label\s*\{[^}]*font-size:\s*12\.5px/);
  assert.match(css, /\.unified-runtime-action \.pa-dropdown-item-hint\s*\{[^}]*align-self:\s*center/);
  assert.match(css, /\.unified-runtime-action \.pa-dropdown-item-hint\s*\{[^}]*margin:\s*0 0 0 auto/);
  assert.match(css, /\.unified-runtime-sep\s*\{[^}]*background:\s*var\(--chrome-hairline\)/);
  assert.match(css, /\.unified-runtime-link\s*\{[^}]*border:\s*0/);
  assert.match(css, /\.unified-runtime-link\s*\{[^}]*box-shadow:\s*none/);
  assert.match(css, /\.unified-runtime-scroll\s*\{[^}]*overflow-y:\s*auto/);
  assert.match(css, /\.unified-runtime-models\s*\{[^}]*max-height:\s*224px/);
  assert.match(capsule, /unified-runtime-scroll unified-runtime-models/);
});
