import assert from 'node:assert/strict';
import test from 'node:test';
import { openCraftFixture } from './craft-electron-fixture.mjs';

const fixture = `
import { useState } from 'react';
import { createRoot } from 'react-dom/client';
import { createI18n } from '@peer-agent/i18n';
import { BotComposer } from './renderer/src/project-agent/conversation/BotComposer.tsx';
import { ComposerRuntimeCapsule } from './renderer/src/project-agent/conversation/ComposerRuntimeCapsule.tsx';
import { UnifiedRuntimeModelCapsule } from './renderer/src/project-agent/conversation/UnifiedRuntimeModelCapsule.tsx';
import { RoutingTargetPicker } from './renderer/src/app/components/settings/RoutingTargetPicker.tsx';
import './renderer/src/styles.css';
import './renderer/src/project-agent/styles/bot-list.css';
import './renderer/src/project-agent/styles/bot-conversation.css';
import './renderer/src/project-agent/styles/bot-model-controls.css';

const params = new URLSearchParams(location.search);
document.documentElement.lang = 'zh-CN';
document.documentElement.dataset.theme = params.get('theme') ?? 'light';
const scenario = params.get('view') ?? 'codex';
const modelId = 'gpt-6.2-sol';
const codex = {
  source: 'configured',
  manifest: { id: 'codex', category: 'native_cli', transport: 'codex_app_server', displayName: 'Codex CLI' },
  instance: { instanceId: 'codex-default', enabled: true, displayName: 'Codex CLI' },
  probe: {
    admitted: true,
    version: '0.174.0',
    capabilities: { models: [modelId, 'gpt-fixture'], efforts: ['high'] },
    routingModels: [
      { id: modelId, reasoningEffortLevels: ['high', 'low', 'medium', 'xhigh'] },
      { id: 'gpt-fixture', reasoningEffortLevels: ['high'] },
    ],
  },
};
const modelControls = { views: {}, models: [], loaded: true };
const i18n = createI18n('zh-CN');
const peerEfforts = ['off', 'low', 'default', 'high', 'xhigh'];
const acpEfforts = ['ultra', 'high', 'none', 'minimal', 'low'];
const acp = {
  source: 'configured',
  manifest: { id: 'opencode', category: 'acp_agent', transport: 'acp_stdio', displayName: 'OpenCode' },
  instance: { instanceId: 'opencode-default', enabled: true, displayName: 'OpenCode' },
  probe: {
    admitted: true,
    version: '2.4.5',
    capabilities: { models: ['model-a'], efforts: scenario === 'acp-empty' ? [] : acpEfforts },
    routingModels: [{
      id: 'model-a',
      reasoningEffortLevels: scenario === 'acp-empty' ? [] : acpEfforts,
    }],
  },
};

function Fixture() {
  const [binding, setBinding] = useState({ kind: 'codex', instanceId: 'codex-default', model: modelId });
  const [effort, setEffort] = useState('default');
  const routingModel = {
    id: 'openai-model', label: 'OpenAI Model', family: 'openai', supportsVision: true,
    reasoningEffortLevels: scenario === 'routing-medium'
      ? ['high', 'default', 'medium', 'low', 'xhigh'] : ['xhigh', 'default', 'off', 'high', 'low', 'default', 'max'],
  };
  if (scenario.startsWith('routing')) return <RoutingTargetPicker zh label="选择路由"
    value={{ modelId: routingModel.id, reasoningEffort: scenario === 'routing-medium' ? 'medium' : 'max' }}
    runtimes={[{ instanceId: 'local:peer', manifestId: 'peer', displayName: 'Peer Core', kind: 'peer',
      ready: true, subtitle: '内置协议', models: [routingModel] }]} onSelect={() => {}} />;

  const modelControlsNode = scenario === 'peer'
    ? <UnifiedRuntimeModelCapsule engines={[]} currentEngineId="peer-builtin" modelGroups={[]}
        selectedModelId="openai-model" modelLabel="OpenAI Model" externalDefault={false}
        engineName="Peer Core" kind="peer" effort={effort} effortLevels={peerEfforts} onEffortChange={setEffort}
        locked={false} history={false} allowHandoff={false} globalBot={false} selectionEnabled zh onCommit={() => {}} />
    : <ComposerRuntimeCapsule session={{ edit: ({ runtimeOverride }) => setBinding(runtimeOverride) }}
        directory={{ entries: [scenario.startsWith('acp') ? acp : codex], snapshot: { defaultInstanceId: 'peer-builtin' } }}
        threadRuntime={{ runtimeState: 'empty' }} row={scenario.startsWith('acp') ? acp : codex}
        binding={scenario.startsWith('acp') ? { kind: 'acp', instanceId: 'opencode-default', model: 'model-a', acpProductId: 'opencode' } : binding} modelControls={modelControls}
        runtimeReady zh global={false} preserved={false} generating={false} i18n={i18n}
        onPending={() => {}} onRequestDialog={() => {}} />;
  return <main className="bot-main" style={{ height: '100vh' }}>
    <div className="bot-convo">
      <div className="bot-thread" />
      <BotComposer i18n={i18n} botName="Peer" ready
        draft={{ text: '', quote: null, attachments: [] }} quote=""
        onDraftChange={() => {}} onQuoteRemove={() => {}} onSend={() => {}}
        modelControls={<div className="bot-model-toolbar">{modelControlsNode}</div>} />
    </div>
  </main>;
}
createRoot(document.getElementById('root')).render(<Fixture />);
`;

function installFixtureApi() {
  window.peerAgent = {
    getShortcutStatus: async () => ({ bindings: {}, sendMessage: 'enter' }),
    getSettings: async () => ({}),
    onShortcutsChanged: () => () => {},
  };
}

test('hidden Electron renders ordered reasoning choices and distinct defaults', { timeout: 120_000 }, async t => {
  process.env.PEER_ELECTRON_SHOW_WINDOW = '0';
  const { app, page, open, capture } = await openCraftFixture(t, fixture, installFixtureApi);
  const pageErrors = [];
  const consoleErrors = [];
  page.on('pageerror', error => pageErrors.push(error.message));
  page.on('console', message => {
    if (message.type() === 'error') consoleErrors.push(message.text());
  });
  const window = await app.browserWindow(page);
  const windowState = () => window.evaluate(win => ({ visible: win.isVisible(), focused: win.isFocused() }));
  const capsule = page.locator('.unified-runtime-trigger');
  const options = page.locator('.unified-runtime-pop[data-surface-state="open"] .unified-runtime-effort .unified-runtime-seg button');
  const current = page.locator('.unified-runtime-pop[data-surface-state="open"] .unified-runtime-effort-label strong');
  const pillEffort = capsule.locator('.model-selection-trigger-effort span:not([aria-hidden="true"])');

  for (const [theme, file] of [['light', '01-codex-effort-paper.png'], ['dark', '02-codex-effort-obsidian.png']]) {
    await open('codex', theme);
    await capsule.click().catch(error => {
      assert.deepEqual({ pageErrors, consoleErrors }, { pageErrors: [], consoleErrors: [] });
      throw error;
    });
    await options.first().waitFor();
    assert.deepEqual(await options.allTextContents(), ['默认', '低', '中', '高', '超高']);
    assert.equal(await current.textContent(), '默认');
    assert.equal(await pillEffort.textContent(), '默认');
    assert.deepEqual(await windowState(), { visible: false, focused: false });
    await capture(file);
  }

  await options.filter({ hasText: '超高' }).click();
  await page.waitForFunction(() => {
    const label = document.querySelector('.unified-runtime-effort-label strong')?.textContent;
    const pill = document.querySelector('.model-selection-trigger-effort span:not([aria-hidden="true"])')?.textContent;
    return label === '超高' && pill === '超高';
  });
  assert.equal(await pillEffort.textContent(), '超高');
  const model = page.getByRole('option', { name: 'gpt-fixture', exact: true });
  assert.ok(await model.evaluate(node => node.getBoundingClientRect().top >= 0));
  await model.click();
  if (!(await options.first().isVisible())) await capsule.click();
  await options.first().waitFor();
  assert.deepEqual(await options.allTextContents(), ['默认', '高']);
  assert.equal(await current.textContent(), '默认');

  await open('peer');
  await capsule.click();
  await options.first().waitFor();
  assert.deepEqual(await options.allTextContents(), ['关闭', '低', '默认', '高', '超高']);
  assert.equal(await current.textContent(), '默认');

  const routing = page.locator('.routing-pop-effort-seg button');
  await open('routing');
  await page.getByRole('button', { name: '选择路由' }).click();
  await routing.first().waitFor();
  assert.deepEqual(await routing.allTextContents(), ['默认', '关闭', '低', '标准', '高', '超高', '最大']);
  assert.equal(await routing.filter({ hasText: '最大' }).getAttribute('aria-pressed'), 'true');

  await open('routing-medium');
  await page.getByRole('button', { name: '选择路由' }).click();
  await routing.first().waitFor();
  assert.deepEqual(await routing.allTextContents(), ['默认', '低', '中', '高', '超高']);
  assert.equal(await routing.filter({ hasText: '中' }).getAttribute('aria-pressed'), 'true');

  await open('acp');
  await capsule.click();
  await options.first().waitFor();
  assert.deepEqual(await options.allTextContents(), ['默认', '无', '极低', '低', '高', '极高']);
  assert.deepEqual(await windowState(), { visible: false, focused: false });

  await open('acp-empty');
  await capsule.click();
  await page.locator('.unified-runtime-pop[data-surface-state="open"]').waitFor();
  assert.equal(await page.locator('.unified-runtime-effort').count(), 0);
  assert.deepEqual(await windowState(), { visible: false, focused: false });
  assert.deepEqual(pageErrors, []);
  assert.deepEqual(consoleErrors, []);
});
