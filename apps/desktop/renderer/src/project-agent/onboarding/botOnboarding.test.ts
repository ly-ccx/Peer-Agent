import assert from 'node:assert/strict';
import test from 'node:test';
import { createI18n } from '@peer-agent/i18n';
import { botOnboardingStep } from './onboardingStep.ts';

test('首启先接入模型，有模型没有机器人时才新建', () => {
  assert.equal(botOnboardingStep({ hasModel: false, botCount: 0, ready: false }), null);
  assert.equal(botOnboardingStep({ hasModel: false, botCount: 0, ready: true }), 'connect-model');
  assert.equal(botOnboardingStep({ hasModel: true, botCount: 0, ready: true }), 'create-bot');
  assert.equal(botOnboardingStep({ hasModel: true, botCount: 2, ready: true }), null);
});

test('onboarding actions are available in both locales', () => {
  for (const locale of ['zh-CN', 'en-US']) {
    const i18n = createI18n(locale);
    for (const key of ['projectAgent.onboarding.connectAction', 'projectAgent.onboarding.createAction'] as const) {
      assert.notEqual(i18n.t(key), key);
    }
  }
});
