import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createExplorerPromptSource } from '../../packages/system-context/src/sources/explorer-source.mjs';

const fixture = JSON.parse(
  readFileSync(
    new URL('../../packages/protocol/contracts/native-cli/goal-read-tool.json', import.meta.url),
    'utf8',
  ),
);
const source = createExplorerPromptSource();
const observed = source.observe({ mode: 'explorer', explorerContext: fixture.explorerContext });
assert.deepEqual(source.render(observed), fixture.explorerSections);
// Native public Goal create/read/update/explorer tests replay the store and tool vectors.
