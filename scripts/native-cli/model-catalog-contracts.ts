import assert from 'node:assert/strict';
import {
  MODEL_OAUTH_HINT_FIELDS,
  modelConfigBinding,
} from '../../packages/runtime-node/src/model-config-file.mjs';
import { readFileSync, writeFileSync } from 'node:fs';
import { encodeOpenAICompatibleRequest } from '../../packages/runtime-node/src/openai-compatible-provider.ts';
const requests = ['off', 'low', 'default', 'high'].map((reasoningEffort) => ({
  reasoningEffort,
  expected: JSON.parse(
    encodeOpenAICompatibleRequest({
      model: 'fixture-env',
      messages: [{ role: 'user', content: 'hello' }],
      reasoningEffort,
    }),
  ),
}));
const file = 'packages/protocol/contracts/native-cli/model-catalog.json';
assert.deepEqual(requests, JSON.parse(readFileSync(file, 'utf8')).environmentRequests);
const bindingFile = 'packages/protocol/contracts/native-cli/model-binding.json';
const base = {
  id: 'account',
  authMethod: 'oauth_chatgpt',
  enabled: true,
  customHeaders: { 'X-Key': 'first', 'x-key': 'last' },
};
const bindingCases = [
  base,
  { ...base, oauthConfigured: true, oauthExpires: 123, oauthAccountId: 'hint' },
  { ...base, enabled: false },
  { ...base, customHeaders: { 'x-key': 'last', 'X-Key': 'first' } },
].map((value) => ({ value, expected: modelConfigBinding(value) }));
const binding =
  JSON.stringify({ version: 1, hintFields: MODEL_OAUTH_HINT_FIELDS, cases: bindingCases }, null, 2) + '\n';
if (process.argv.includes('--write')) writeFileSync(bindingFile, binding);
else assert.equal(readFileSync(bindingFile, 'utf8'), binding);
