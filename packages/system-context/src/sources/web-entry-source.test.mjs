import assert from 'node:assert/strict';
import { test } from 'node:test';

import {
  createWebEntryPromptSource,
  renderWebEntryPrompt,
} from './web-entry-source.mjs';

test('web entry source always admits the browser target selection rule', () => {
  const source = createWebEntryPromptSource();
  assert.equal(source.id, 'runtime.web-entry');
  assert.equal(source.layer, 'L5_TOOL_RULES');
  assert.deepEqual(source.observe({}), { available: true });

  const sections = source.render(source.observe({}));
  assert.equal(sections.length, 1);
  assert.equal(sections[0].id, 'runtime.web-entry');
  assert.equal(sections[0].layer, 'L5_TOOL_RULES');
  assert.equal(sections[0].content, renderWebEntryPrompt());
});

test('target routing requires explicit selection and preserves a failed target', () => {
  const content = renderWebEntryPrompt();
  assert.match(content, /Foreground Desktop work uses embedded_workbench on the same visible tab/);
  assert.match(content, /Background and native tasks use managed_isolated/);
  assert.match(content, /explicit_attach only after the user selects the instance and tab/);
  assert.match(content, /Keep the original target on locator failure, denial or disconnection/);
  assert.doesNotMatch(content, /browser_external_|Playwright/);
});
