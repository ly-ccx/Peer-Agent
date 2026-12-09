import assert from 'node:assert/strict';
import test from 'node:test';
import { handoffCanDiscardQueued, queuedInputHandoffNote, unavailableRuntimeNote } from './conversationRuntimeCopy.ts';

test('an unavailable lock explains a changed engine and a removed engine differently', () => {
  assert.match(unavailableRuntimeNote('runtime_account_generation_changed', true), /路径或配置已变更/);
  assert.match(unavailableRuntimeNote('RUNTIME_INSTANCE_NOT_FOUND', true), /已移除或停用/);
  assert.match(unavailableRuntimeNote('RUNTIME_INSTANCE_DISABLED', true), /已移除或停用/);
  assert.match(unavailableRuntimeNote('', true), /路径或配置已变更/);
  assert.match(unavailableRuntimeNote('runtime_account_generation_changed', false), /cannot continue/);
});

test('queued input is the only handoff blocker that can be discarded', () => {
  assert.equal(handoffCanDiscardQueued(['queued_input']), true);
  assert.equal(handoffCanDiscardQueued(['queued_input', 'active_run']), false);
  assert.equal(handoffCanDiscardQueued(['active_run']), false);
  assert.equal(handoffCanDiscardQueued(['pending_approval']), false);
  assert.equal(handoffCanDiscardQueued([]), false);
  assert.equal(queuedInputHandoffNote(true), '源对话有尚未发送的排队输入；放弃后会继续交接，这些输入不会进入新对话。');
  assert.match(queuedInputHandoffNote(false), /will not enter the new chat/);
});
