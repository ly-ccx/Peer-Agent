import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

const frost = readFileSync(new URL('./frost-settings.css', import.meta.url), 'utf8');
const providers = readFileSync(new URL('../../app/components/provider-settings.css', import.meta.url), 'utf8');
const llm = readFileSync(new URL('../../styles/llm-settings.css', import.meta.url), 'utf8');
const modelRow = readFileSync(new URL('../../app/components/ConfiguredModelRow.tsx', import.meta.url), 'utf8');

function block(css: string, selector: string) {
  const start = css.indexOf(selector);
  assert.notEqual(start, -1, selector);
  const open = css.indexOf('{', start);
  const close = css.indexOf('}', open);
  return css.slice(open + 1, close);
}

test('settings pages fill the paper instead of a centered reading column', () => {
  const page = block(frost, '.settings-content > .settings-flat-page {');
  assert.match(page, /width:\s*100%/);
  assert.match(page, /max-width:\s*none/);
  assert.match(page, /margin:\s*0/);
  assert.match(page, /padding:\s*28px 32px 36px/);
  assert.doesNotMatch(page, /max-width:\s*var\(--settings-panel-max-width/);
  assert.doesNotMatch(page, /margin-inline:\s*auto/);
  assert.doesNotMatch(frost, /--settings-panel-max-width:\s*920px/);
  const stage = block(frost, '.settings-content > * {');
  assert.match(stage, /max-width:\s*none/);
  assert.match(stage, /padding:\s*28px 32px 36px/);
  const prose = block(frost, '.settings-content :is(.general-panel-header p, .frost-page-heading p, .model-routing-header p, .settings-panel__header p, .shortcuts-panel__header p, .appearance-panel-header p, .usage-page-heading p, .remote-access-panel > header p, .security-page > header p) {');
  assert.match(prose, /max-width:\s*60ch/);
  const narrow = frost.match(/@container settings \(max-width: 620px\) \{([\s\S]*?)\n\}/);
  assert.ok(narrow);
  assert.match(narrow[1]!, /\.settings-content > \.settings-flat-page \{ padding-inline: var\(--space-5\)/);
});

test('provider row text absorbs free space so the disclosure sits with the status', () => {
  const copy = block(providers, '.settings-content .settings-provider-page .llm-service-copy {');
  assert.match(copy, /flex:\s*1 1 auto/);
  assert.match(copy, /min-width:\s*0/);
  const caret = block(providers, '.settings-content .settings-provider-page .llm-group-caret {');
  assert.match(caret, /flex:\s*none/);
  const status = block(providers, '.settings-content .settings-provider-page .llm-group-header > .llm-connection-status {');
  assert.match(status, /flex:\s*none/);
  const actions = block(providers, '.settings-content .settings-provider-page .llm-group-actions {');
  assert.match(actions, /flex:\s*none/);
});

test('model diagnostic checklist uses SVG icons and the details disclosure stays in one row', () => {
  const stages = modelRow.slice(modelRow.indexOf('className="llm-test-stages"'), modelRow.indexOf('className="llm-configured-model-actions"'));
  assert.match(stages, /<PeerIcon name=\{stage\.status === 'passed' \? 'check' : stage\.status === 'failed' \? 'close' : 'minus'\}/);
  assert.match(stages, /<PeerIcon name="chevronRight" size=\{14\} className="llm-diagnostic-caret" \/>/);
  assert.doesNotMatch(stages, /[✓✔✗✘✕]/);
  const summary = block(llm, '.llm-diagnostic-details > summary {');
  assert.match(summary, /display:\s*inline-flex/);
  assert.match(summary, /flex-flow:\s*row nowrap/);
  assert.match(summary, /align-items:\s*center/);
  assert.match(block(llm, '.llm-diagnostic-details > summary::-webkit-details-marker {'), /display:\s*none/);
  assert.match(block(llm, '.llm-diagnostic-details[open] > summary > .llm-diagnostic-caret {'), /transform:\s*rotate\(90deg\)/);
  assert.match(block(llm, '.llm-test-stages li {'), /display:\s*flex/);
  assert.match(block(llm, '.llm-test-stages li {'), /flex-flow:\s*row nowrap/);
});
