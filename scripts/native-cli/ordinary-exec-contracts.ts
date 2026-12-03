import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import {
  SHARED_LOCAL_TOOL_CONTRACT_LIST,
  LEGACY_LOCAL_CAPABILITY_ID_ALIASES,
  LEGACY_LOCAL_MODEL_TOOL_NAME_ALIASES,
} from '../../packages/runtime-core/src/local-tool-contracts.ts';
const tokens = [
  'file',
  'bash',
  ...SHARED_LOCAL_TOOL_CONTRACT_LIST.flatMap((c) => [c.capabilityId, c.toolName]),
  ...Object.keys(LEGACY_LOCAL_CAPABILITY_ID_ALIASES),
  ...Object.keys(LEGACY_LOCAL_MODEL_TOOL_NAME_ALIASES),
];
const read = (name: string) =>
  JSON.parse(
    readFileSync(new URL('../../packages/protocol/contracts/native-cli/' + name, import.meta.url), 'utf8'),
  );
const { toolAliases } = read('ordinary-exec.json');
assert.deepEqual(Object.keys(toolAliases).sort(), [...new Set(tokens)].sort());
assert.deepEqual(toolAliases, read('ordinary-exec-tools.json').toolAliases);
// Native ordinary_exec::args and model_catalog::exec replay argv and model vectors.
