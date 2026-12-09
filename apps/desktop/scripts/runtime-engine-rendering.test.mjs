import assert from 'node:assert/strict';
import test from 'node:test';
import { readFileSync } from 'node:fs';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { createServer } from 'vite';
import { fileURLToPath } from 'node:url';
import { loadManifestCatalog, validateManifest } from '../../../packages/runtime-manifest/src/index.ts';
import { newRuntimeInstance, runtimeDirectoryEntries } from '../renderer/src/settings/runtimeDirectoryState.ts';

test('catalog and setup form render an additional engine from its manifest', async () => {
  const manifests = loadManifestCatalog();
  const template = manifests.find(manifest => manifest.category === 'custom_acp');
  assert.ok(template);
  const manifest = { ...template, id: 'test_new_acp', displayName: 'Test local ACP' };
  assert.equal(validateManifest(manifest), true);
  const entries = runtimeDirectoryEntries([...manifests, manifest], {
    schemaVersion: 1, revision: 7, defaultInstanceId: 'peer-builtin', instances: [], discoveredInstances: [],
  }, {});
  const root = fileURLToPath(new URL('../', import.meta.url));
  const vite = await createServer({ root, configFile: false, server: { middlewareMode: true, ws: false },
    optimizeDeps: { noDiscovery: true, include: [] }, esbuild: { jsx: 'automatic' }, appType: 'custom' });
  try {
    const { RuntimeWizardCatalog } = await vite.ssrLoadModule('/renderer/src/settings/RuntimeWizardCatalog.tsx');
    const { RuntimeEditorDialog } = await vite.ssrLoadModule('/renderer/src/settings/RuntimeEngineDialogs.tsx');
    const noop = () => {};
    const catalog = renderToStaticMarkup(createElement(RuntimeWizardCatalog, {
      catalog: entries, entries, zh: false, disabled: false, select: noop, quickEnable: noop,
    }));
    assert.equal((catalog.match(/data-manifest-id=/g) ?? []).length, manifests.length);
    assert.doesNotMatch(catalog, /data-manifest-id="peer"/);
    assert.match(catalog, /data-manifest-id="github_copilot_cli"[\s\S]*?<svg[^>]+data-runtime-brand="github-copilot-cli"/);
    assert.match(catalog, /data-manifest-id="test_new_acp"[\s\S]*Test local ACP/);
    const editor = renderToStaticMarkup(createElement(RuntimeEditorDialog, {
      editor: { mode: 'connect', manifest, initial: newRuntimeInstance(manifest), revision: 7 },
      zh: false, saving: false, error: '', onSave: noop, onClose: noop,
    }));
    assert.match(editor, /Test local ACP/);
    assert.match(editor, /Executable/);
    assert.match(editor, /ACP launch arguments/);
    assert.match(editor, /Idle release threshold/);
    const { ManagedInstallOffer, ManagedInstallAction, ManagedInstallSteps, installStepStates, formatInstallAmount } = await vite.ssrLoadModule('/renderer/src/settings/managedInstallWizard.tsx');
    const offer = renderToStaticMarkup(createElement(ManagedInstallOffer, {
      install: { supported: true, kind: 'binary', version: '1.5.2', website: 'https://antigravity.google/docs/ide/extensions' },
      zh: true, busy: false, checking: false, manualOpen: false, onProbe() {},
    }));
    const action = renderToStaticMarkup(createElement(ManagedInstallAction, { zh: true, disabled: false, onClick() {} }));
    const progress = renderToStaticMarkup(createElement(ManagedInstallSteps, {
      zh: true, failed: false, cached: false, probing: false,
      progress: { operationId: 'op', manifestId: 'antigravity_acp', phase: 'downloading', downloadedBytes: 13002342, totalBytes: 29360128, percent: 44 },
    }));
    assert.match(offer, /尚未检测到本机 CLI，可直接一键安装到 Peer 受管目录/);
    assert.match(offer, /将从官方源下载并隔离部署（v1\.5\.2/);
    assert.match(action, /一键安装并接入/);
    assert.match(progress, /12\.4 \/ 28\.0 MB · 44%/);
    assert.equal(formatInstallAmount({ downloadedBytes: 524288 }, true), '已下载 0.5 MB');
    assert.doesNotMatch(formatInstallAmount({ downloadedBytes: 524288 }, true), /\/ .*MB/);
    const unknown = renderToStaticMarkup(createElement(ManagedInstallSteps, {
      zh: true, failed: false, cached: false, probing: false,
      progress: { operationId: 'op', manifestId: 'antigravity_acp', phase: 'downloading', downloadedBytes: 524288 },
    }));
    assert.match(unknown, /已下载 0\.5 MB/);
    assert.match(unknown, /is-indeterminate/);
    assert.doesNotMatch(unknown, /\/ .*MB/);
    assert.doesNotMatch(unknown, /M5 12h14/);
    const timedOut = installStepStates({
      phase: 'done', failed: false, cached: false, probing: false,
      probe: { diagnostic: 'runtime_probe_timeout' },
    });
    assert.deepEqual(timedOut, ['done', 'done', 'failed', 'pending']);
    assert.equal(timedOut.includes('active'), false);
    const blocked = installStepStates({
      phase: 'failed', phaseBeforeFailure: 'extracting', failed: true, cached: false, probing: false,
    });
    assert.deepEqual(blocked, ['done', 'failed', 'pending', 'pending']);
    const signedInPending = installStepStates({
      phase: 'done', failed: false, cached: false, probing: false,
      probe: { protocol: 'acp_stdio', diagnostic: 'runtime_acp_auth_required' },
    });
    assert.deepEqual(signedInPending, ['done', 'done', 'done', 'pending']);
    assert.equal(signedInPending.includes('failed'), false);
    assert.equal(signedInPending.includes('active'), false);
    const signedInWithoutProtocol = installStepStates({
      phase: 'done', failed: false, cached: false, probing: false,
      probe: { diagnostic: 'runtime_auth_required' },
    });
    assert.deepEqual(signedInWithoutProtocol, ['done', 'done', 'pending', 'pending']);
    assert.equal(signedInWithoutProtocol.includes('failed'), false);
    assert.equal(signedInWithoutProtocol.includes('active'), false);
    const login = renderToStaticMarkup(createElement(ManagedInstallSteps, {
      zh: true, failed: false, cached: false, probing: false,
      progress: { operationId: 'op', manifestId: 'antigravity_acp', phase: 'done' },
      probe: { protocol: 'acp_stdio', diagnostic: 'runtime_acp_auth_required', version: '1.5.27' },
    }));
    assert.match(login, /acp_stdio · 待登录/);
    assert.doesNotMatch(login, /握手未完成/);
    assert.doesNotMatch(`${offer}${action}${progress}${unknown}`, /agy_acp_server\.par|#[0-9a-f]{3,8}|blue/i);
  } finally {
    await vite.close();
  }
});

test('detail secondary actions live in the overflow menu', () => {
  const engines = readFileSync(new URL('../renderer/src/settings/RuntimeEngines.tsx', import.meta.url), 'utf8');
  const detail = readFileSync(new URL('../renderer/src/settings/RuntimeEngineDetail.tsx', import.meta.url), 'utf8');
  assert.match(detail, /export function RuntimeDetailMenu/);
  assert.match(detail, /aria-label=\{zh \? '更多操作'/);
  assert.match(engines, /key: 'edit', label: zh \? '编辑配置'/);
  assert.match(engines, /key: 'clone', label: zh \? '克隆账号'/);
  assert.match(engines, /key: 'delete', label: zh \? '删除实例'/);
  assert.match(engines, /设为新对话默认/);
  assert.match(engines, /一键安装/);
  assert.match(engines, /重新检测/);
  assert.doesNotMatch(engines, /ui-button is-ghost[\s\S]{0,80}克隆账号/);
  assert.doesNotMatch(engines, /ui-button is-ghost[\s\S]{0,80}删除实例/);
});
