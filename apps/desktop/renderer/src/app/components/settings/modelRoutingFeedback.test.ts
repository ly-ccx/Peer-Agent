import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import * as protocol from '@peer-agent/protocol';
import type { ModelRoutingView } from '../../../preload/contracts/bootstrapPreloadApi';
import { editRoutingDraft, readRoutingDraft, routingDraftPatch } from './routingDraft.ts';
import * as panelState from './modelRoutingPanelState.ts';
import { createI18n } from '@peer-agent/i18n';
import * as react from 'react';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import * as jsx from 'react/jsx-runtime';
import ts from 'typescript';
import { createEditableResource } from '../../../ui/forms/editableResource.ts';
import type { ModelRoutingFeedback as Feedback } from './ModelRoutingFeedback';

// The desktop node:test runner strips TS but does not transform JSX.
const source = readFileSync(new URL('./ModelRoutingFeedback.tsx', import.meta.url), 'utf8');
const exports: { ModelRoutingFeedback?: typeof Feedback } = {};
runInNewContext(ts.transpileModule(source, {
  compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
}).outputText, { exports, require(id: string) { if (id === 'react/jsx-runtime') return jsx; throw Error(id); } });
const ModelRoutingFeedback = exports.ModelRoutingFeedback!;
const i18n = createI18n('en-US');

function render(form: Parameters<typeof Feedback>[0]['form'], details: Partial<Parameters<typeof Feedback>[0]> = {}) {
  return renderToStaticMarkup(createElement(ModelRoutingFeedback, {
    i18n, form, onReload() {}, onRetry() {}, onDiscard() {}, onRetryPreview() {}, ...details,
  }));
}

test('failed save with a dirty draft, detailed error and failed preview renders one feedback row and one action of each type', async () => {
  const detail = i18n.t('modelRouting.reasoningInvalid');
  const resource = createEditableResource('', { read: async () => 'saved', write: async () => { throw Error(detail); } });
  await resource.load();
  resource.edit('edited');
  assert.equal(await resource.save(), false);
  const form = resource.snapshot();
  assert.equal(form.dirty && form.saveError, true);

  const html = render(form, { saveDetail: detail, previewError: true });
  assert.equal((html.match(/class="ui-form-feedback\b/g) ?? []).length, 1);
  assert.equal((html.match(/role="alert"/g) ?? []).length, 1);
  assert.equal((html.match(/<button\b/g) ?? []).length, 2);
  assert.ok(html.includes(`>${i18n.t('forms.retry')}</button>`));
  assert.ok(html.includes(`>${i18n.t('forms.discard')}</button>`));
  assert.ok(html.includes(`<span>${i18n.t('forms.saveFailed')} ${detail}</span>`));
  assert.ok(!html.includes(i18n.t('forms.pendingSelection')));
  assert.ok(!html.includes(i18n.t('forms.previewFailed')));
  assert.doesNotMatch(html, /settings-warning/);

  resource.reset();
  const discarded = render(resource.snapshot(), { saveDetail: detail, previewError: true });
  assert.ok(!discarded.includes(detail));
  assert.ok(discarded.includes(i18n.t('forms.previewFailed')));
  assert.equal((discarded.match(/<button\b/g) ?? []).length, 1);
});

test('an invalid selection is surfaced in the same row without competing with preview retry', () => {
  const form = createEditableResource('', { read: async () => '', write: async () => '' }).snapshot();
  const selectionError = i18n.t('modelRouting.poolInvalid');
  const html = render(form, { selectionError, previewError: true });
  assert.ok(html.includes(`<span>${selectionError}</span>`));
  assert.doesNotMatch(html, /<button\b|settings-warning/);
});

test('initial loading and initial read error are suppressed in the page header when requested', () => {
  const base = createEditableResource('', { read: async () => '', write: async () => '' }).snapshot();
  assert.equal(render({ ...base, loading: true }, { hideInitialLoading: true }), '');
  assert.equal(render({ ...base, readError: true }, { hideInitialReadError: true }), '');
  // Once saving or saveError occurs, header feedback still renders.
  assert.ok(render({ ...base, saving: true }, { hideInitialLoading: true }).includes(i18n.t('forms.saving')));
  assert.ok(render({ ...base, saveError: true }, { hideInitialReadError: true }).includes(i18n.t('forms.saveFailed')));
});

test('the panel uses the same feedback element before its cards without parallel warning or retry rows', () => {
  const panel = readFileSync(new URL('./ModelRoutingPanel.tsx', import.meta.url), 'utf8');
  assert.equal((panel.match(/<ModelRoutingFeedback\b/g) ?? []).length, 1);
  assert.ok(panel.indexOf('<ModelRoutingFeedback') < panel.indexOf('<section className="routing-section-block"'));
  assert.doesNotMatch(panel, /<SettingsGroup\b/);
  assert.doesNotMatch(panel, /<FormFeedback\b|settings-warning|forms\.(retry|discard|pendingSelection)/);
});

test('the optional input suggestions row renders Off before configuration and after clearing its route', () => {
  const moduleExports: { RoutingRoleRow?: React.ComponentType<{
    role: protocol.ModelRole;
    i18n: ReturnType<typeof createI18n>;
    setting?: protocol.RoleSetting;
    preview?: protocol.ModelRoutingPreviewRow;
    runtimes: readonly protocol.RoutingRuntimeOption[];
  }> } = {};
  const rowSource = readFileSync(new URL('./ModelRoutingPanel.tsx', import.meta.url), 'utf8');
  runInNewContext(ts.transpileModule(rowSource + '\nexport { RoutingRoleRow };', {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
  }).outputText, {
    exports: moduleExports,
    require(id: string) {
      switch (id) {
        case 'react': return react;
        case 'react/jsx-runtime': return jsx;
        case '@peer-agent/protocol': return protocol;
        case './modelRoutingPanelState': return panelState;
        case '../Dropdown': return { Dropdown: ({ value, options }: { value: string; options: readonly { value: string; label: string }[] }) =>
          createElement('button', { 'data-options': options.map(option => option.value).join(' ') }, options.find(option => option.value === value)?.label) };
        case './RoutingTargetPicker': return { RoutingTargetLabel: ({ resolvedLabel }: { resolvedLabel: string }) => resolvedLabel };
        case '../../../ui/icons': return { PeerIcon: () => createElement('svg') };
        default: return {};
      }
    },
  });
  const Row = moduleExports.RoutingRoleRow!;
  const view: ModelRoutingView = {
    singleModel: false,
    providers: [],
    routing: { roles: {}, tiers: { fast: { primary: 'deepseek' } }, verifierPreferDifferentFamily: true },
  };
  const failedPreview: protocol.ModelRoutingPreviewRow = {
    role: 'input_predictor', ok: false, modelProviderId: null, label: '', source: null, missing: '没有可用的模型',
    reason: 'empty', spendExceeded: false, sameFamilyAsWorker: null,
  };
  const renderRole = (routing: ModelRoutingView, preview = failedPreview, locale = 'zh-CN') =>
    renderToStaticMarkup(createElement(Row, {
      role: 'input_predictor', i18n: createI18n(locale), setting: routing.routing.roles.input_predictor, preview, runtimes: [],
    }));
  const unconfigured = renderRole(view);
  assert.equal((unconfigured.match(/>未启用</g) ?? []).length, 2);
  assert.doesNotMatch(unconfigured, /跟随「快」档|没有可用的模型/);
  assert.match(unconfigured, /data-options="off strong fast economy vision fixed"/);
  assert.equal((renderRole(view, failedPreview, 'en-US').match(/>Off</g) ?? []).length, 2);

  const saved = readRoutingDraft(view);
  const setting = { mode: 'tier', tier: 'fast' } as const;
  const enabled = editRoutingDraft(saved, { roles: { input_predictor: setting } });
  assert.deepEqual(routingDraftPatch(enabled, saved), { roles: { input_predictor: setting } });
  const configured = renderRole(enabled.view, { ...failedPreview, ok: true, modelProviderId: 'deepseek', label: 'DeepSeek V3.2' });
  assert.match(configured, /跟随「快」档/);
  assert.match(configured, /DeepSeek V3\.2/);

  const cleared = editRoutingDraft(enabled, { roles: { input_predictor: null } });
  assert.deepEqual(routingDraftPatch(cleared, enabled), { roles: { input_predictor: null } });
  assert.equal(renderRole(cleared.view), unconfigured);
  assert.deepEqual(routingDraftPatch(cleared, saved), {});
});
