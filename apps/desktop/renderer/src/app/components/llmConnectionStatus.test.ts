import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import { aggregateGroupConnectionState, connectionAdvice, modelConnectionBadge } from './llmConnectionStatus.ts';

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
  it('leaves untested models quiet in both locales', () => {
    for (const state of [undefined, 'draft', 'pending_verification'] as const) {
      assert.equal(modelConnectionBadge(state, true), null);
      assert.equal(modelConnectionBadge(state, false), null);
    }
  });

  it('reports actual test and connection states', () => {
    assert.deepEqual(modelConnectionBadge('available', true), { text: '已连通', tone: 'good' });
    assert.deepEqual(modelConnectionBadge('unavailable', true), { text: '连接异常', tone: 'bad' });
    assert.deepEqual(modelConnectionBadge('needs_attention', true), { text: '连接异常', tone: 'warn' });
    assert.deepEqual(modelConnectionBadge('checking', true), { text: '测试中…', tone: 'neutral' });
    assert.equal(modelConnectionBadge('disabled', false)?.text, 'Disabled');
  });
});

describe('connectionAdvice', () => {
  it('points parameter rejections at the model and protocol', () => {
    const advice = connectionAdvice('request_incompatible', true);
    assert.match(advice, /请求参数或模型与当前接口协议不兼容，请检查所选模型或切换接口协议/);
    assert.equal(advice.includes('请检查网络和服务地址'), false);
  });
});
