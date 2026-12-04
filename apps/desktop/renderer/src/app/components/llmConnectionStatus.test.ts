import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import { aggregateGroupConnectionState, modelConnectionBadge } from './llmConnectionStatus.ts';

describe('aggregateGroupConnectionState', () => {
  it('returns available when every model is available', () => {
    assert.equal(
      aggregateGroupConnectionState([
        { connectionState: 'available' },
        { connectionState: 'available' },
      ]),
      'available',
    );
  });

  it('returns unavailable only when every active model is unavailable', () => {
    assert.equal(
      aggregateGroupConnectionState([
        { connectionState: 'unavailable' },
        { connectionState: 'unavailable' },
      ]),
      'unavailable',
    );
  });

  it('does not report unavailable when the first model failed and another is available', () => {
    assert.equal(
      aggregateGroupConnectionState([
        { connectionState: 'unavailable' },
        { connectionState: 'available' },
      ]),
      'partial',
    );
  });

  it('does not report unavailable when the first model failed and another is untested', () => {
    assert.equal(
      aggregateGroupConnectionState([
        { connectionState: 'unavailable' },
        {},
      ]),
      'partial',
    );
    assert.equal(
      aggregateGroupConnectionState([
        { connectionState: 'unavailable' },
        { connectionState: 'pending_verification' },
      ]),
      'partial',
    );
  });

  it('classifies mixed available and unavailable as partial', () => {
    assert.equal(
      aggregateGroupConnectionState([
        { connectionState: 'available' },
        { connectionState: 'unavailable' },
      ]),
      'partial',
    );
  });
});

describe('modelConnectionBadge', () => {
  it('distinguishes readiness, failed connections and unverified models', () => {
    assert.deepEqual(modelConnectionBadge('available', true), {text:'已就绪', tone:'good'});
    assert.deepEqual(modelConnectionBadge('unavailable', true), {text:'连接失败', tone:'bad'});
    for (const state of [undefined, 'draft', 'pending_verification', 'needs_attention'] as const)
      assert.deepEqual(modelConnectionBadge(state, true), {text:'需验证', tone:'warn'});
    assert.equal(modelConnectionBadge('disabled', false).text, 'Disabled');
  });
});
