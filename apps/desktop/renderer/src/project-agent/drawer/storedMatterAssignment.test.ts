import assert from 'node:assert/strict';
import test from 'node:test';
import { projectStoredMatterAssignment } from './storedMatterAssignment.ts';

test('legacy handoff bubbles only expose the readable assignment', () => {
  const prefix = 'Continue from the stored Matter files.\n';
  const explanation = 'Continue with the stored Matter specification.';
  const pack = JSON.stringify({ spec: { absolutePath: '/Users/example/.peer-agent/spec.md' }, brief: 'Run the tests.' });
  assert.equal(projectStoredMatterAssignment(prefix + pack, explanation), 'Run the tests.\n\n' + explanation);
  assert.equal(projectStoredMatterAssignment(prefix + pack.slice(0, 66), explanation), explanation);
  assert.equal(projectStoredMatterAssignment(prefix + '{"brief":"Read /Users/example/.peer-agent/spec.md"}', explanation), explanation);
  assert.equal(projectStoredMatterAssignment('Run the tests.', explanation), 'Run the tests.');
});
