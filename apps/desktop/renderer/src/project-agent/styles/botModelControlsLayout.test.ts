import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

const css = readFileSync(new URL('./bot-model-controls.css', import.meta.url), 'utf8');

function block(source: string, header: string): string {
  const start = source.indexOf(header);
  assert.notEqual(start, -1, header);
  let depth = 0;
  for (let index = source.indexOf('{', start); index < source.length; index += 1) {
    const char = source[index];
    if (char === '{') depth += 1;
    else if (char === '}') {
      depth -= 1;
      if (depth === 0) return source.slice(start, index + 1);
    }
  }
  throw new Error(`Unclosed ${header}`);
}

function declarations(ruleBlock: string, selector: string): string {
  const rules = [...ruleBlock.matchAll(/([^{}]+)\{([^{}]*)\}/g)];
  const rule = rules.find(([, selectors]) => selectors.split(',').some(item => item.trim() === selector));
  assert.ok(rule, selector);
  return rule[2];
}

const narrow = block(css, '@container composer (max-width: 500px)');

test('a narrow composer keeps the model name, effort, and caret on one row', () => {
  assert.doesNotMatch(narrow, /display:\s*block/);
  const value = declarations(narrow, '.bot-composer-bar .bot-model-toolbar .model-selection-trigger > .pa-cascading-value');
  const label = declarations(narrow, '.bot-composer-bar .bot-model-toolbar .model-selection-trigger > .pa-cascading-value > .model-selection-trigger-label');
  const effort = declarations(narrow, '.bot-composer-bar .bot-model-toolbar .model-selection-trigger .model-selection-trigger-effort');
  for (const rule of [
    declarations(narrow, '.bot-composer-bar .bot-model-toolbar .model-selection-trigger'),
    value,
  ]) {
    assert.match(rule, /display:\s*inline-flex/);
    assert.match(rule, /flex-direction:\s*row/);
    assert.match(rule, /flex-wrap:\s*nowrap/);
    assert.match(rule, /align-items:\s*center/);
  }
  assert.match(value, /min-width:\s*0/);
  assert.doesNotMatch(value, /min-width:\s*min-content/);
  assert.match(label, /overflow:\s*hidden/);
  assert.match(label, /text-overflow:\s*ellipsis/);
  assert.match(label, /white-space:\s*nowrap/);
  assert.doesNotMatch(value, /text-overflow:\s*ellipsis/);
  assert.match(effort, /flex:\s*none/);
  assert.match(effort, /white-space:\s*nowrap/);
  assert.match(declarations(narrow, '.bot-composer-actions > button'), /flex:\s*none/);
});

test('a wide composer still reserves the full model name', () => {
  const wide = css.slice(0, css.indexOf('@container composer (max-width: 500px)'));
  const label = declarations(wide, '.bot-composer-bar .bot-model-toolbar .model-selection-trigger-label');
  assert.match(label, /min-width:\s*max-content/);
  assert.match(label, /text-overflow:\s*clip/);
  assert.match(declarations(wide, '.bot-composer-bar .bot-model-toolbar .pa-cascading-value'), /flex-wrap:\s*nowrap/);
});
