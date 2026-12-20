import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import {
  ACCESS_LEVELS,
  BASE_EFFORT_LEVELS,
  LAST_MODEL_PROVIDER_KEY,
  accessLevelMenuDescription,
  accessLevelTitle,
  effortLabel,
  effortShortLabel,
  hasTunableEffortLevels,
  normalizeEffortLevels,
  readLastModelProviderId,
  resolveDraftModelProviderId,
  resolveModelSwitchEffort,
  resolveModelSwitchState,
  resolvePreferredEffort,
  resolveProviderById,
  writeLastModelProviderId,
} from './preferences.ts';

describe('effortLabel', () => {
  it('uses distinct labels for xhigh and max', () => {
    assert.equal(effortLabel('xhigh', false), 'Extra high');
    assert.equal(effortLabel('max', false), 'Max');
    assert.equal(effortLabel('xhigh', true), '超高');
    assert.equal(effortLabel('max', true), '最大');
    assert.equal(effortLabel('none', true), '无');
    assert.equal(effortLabel('minimal', false), 'Minimal');
    assert.equal(effortLabel('ultra', true), '极高');
    assert.equal(effortLabel('extended', false), 'extended');
    assert.notEqual(effortLabel('xhigh', false), effortLabel('max', false));
  });
});

describe('effortShortLabel', () => {
  it('distinguishes the engine default from a standard intensity', () => {
    assert.equal(effortShortLabel('default', true, true), '默认');
    assert.equal(effortShortLabel('default', false, true), 'Default');
    assert.equal(effortShortLabel('default', true), '默认');
    assert.equal(effortShortLabel('off', true), '关闭');
    assert.equal(effortShortLabel('none', false), 'None');
    assert.equal(effortShortLabel('xhigh', true), '超高');
    assert.equal(effortShortLabel('ultra', false), 'Ultra');
  });
});

describe('normalizeEffortLevels', () => {
  it('falls back to BASE_EFFORT_LEVELS when input is undefined / null / empty', () => {
    assert.deepEqual(normalizeEffortLevels(undefined), BASE_EFFORT_LEVELS);
    assert.deepEqual(normalizeEffortLevels(null), BASE_EFFORT_LEVELS);
    assert.deepEqual(normalizeEffortLevels([]), BASE_EFFORT_LEVELS);
  });

  it('keeps Anthropic/OpenAI native levels without inventing extra off when omitted', () => {
    // channel 的 effortLevels 不含 off 时，不再强制补 off；保持渠道声明。
    const result = normalizeEffortLevels(['low', 'default', 'high', 'xhigh']);
    assert.deepEqual(result, ['low', 'default', 'high', 'xhigh']);
  });

  it('preserves Grok low/medium/high and does not inject off', () => {
    const result = normalizeEffortLevels(['low', 'medium', 'high']);
    assert.deepEqual(result, ['low', 'medium', 'high']);
    assert.equal(result.includes('off'), false);
  });

  it('keeps four levels for a channel that declares off', () => {
    const result = normalizeEffortLevels(['off', 'low', 'default', 'high']);
    assert.deepEqual(result, ['off', 'low', 'default', 'high']);
  });

  it('dedupes off when channel already includes it (e.g. Google off/default)', () => {
    const result = normalizeEffortLevels(['off', 'default']);
    assert.deepEqual(result, ['off', 'default']);
  });

  it('always sorts to canonical order off→low→medium→default→high→xhigh→max', () => {
    const result = normalizeEffortLevels(['xhigh', 'high', 'medium', 'low', 'default']);
    assert.deepEqual(result, ['low', 'medium', 'default', 'high', 'xhigh']);
  });

  it('keeps factory ids and falls back only when nothing legal remains', () => {
    assert.deepEqual(normalizeEffortLevels(['bogus', 'nope']), ['bogus', 'nope']);
    assert.deepEqual(normalizeEffortLevels(['bad effort', '']), BASE_EFFORT_LEVELS);
  });

  it('keeps factory ids beside known levels without inventing off', () => {
    const result = normalizeEffortLevels(['low', 'bogus', 'high', 'ultra']);
    assert.deepEqual(result, ['low', 'high', 'bogus', 'ultra']);
  });

  it('orders the nine known ranks and keeps unknown factory ids after them', () => {
    assert.deepEqual(
      normalizeEffortLevels(['max', 'none', 'ultra', 'minimal', 'off']),
      ['off', 'none', 'minimal', 'max', 'ultra'],
    );
  });

  it('keeps the model-native max level after normalization', () => {
    assert.deepEqual(
      normalizeEffortLevels(['low', 'default', 'high', 'max']),
      ['low', 'default', 'high', 'max'],
    );
  });
});

describe('hasTunableEffortLevels', () => {
  it('returns false for empty / null / undefined', () => {
    assert.equal(hasTunableEffortLevels(undefined), false);
    assert.equal(hasTunableEffortLevels(null), false);
    assert.equal(hasTunableEffortLevels([]), false);
  });

  it('returns false when the only levels are off or none', () => {
    assert.equal(hasTunableEffortLevels(['off']), false);
    assert.equal(hasTunableEffortLevels(['none']), false);
    assert.equal(hasTunableEffortLevels(['off', 'none']), false);
  });

  it('returns true when there is at least one thinking level', () => {
    assert.equal(hasTunableEffortLevels(['off', 'default']), true);
    assert.equal(hasTunableEffortLevels(['low', 'medium', 'high']), true);
    assert.equal(hasTunableEffortLevels(['high']), true);
    assert.equal(hasTunableEffortLevels(['none', 'minimal']), true);
    assert.equal(hasTunableEffortLevels(['ultra']), true);
  });
});

describe('resolvePreferredEffort', () => {
  it('uses channel defaultEffort when present', () => {
    assert.equal(resolvePreferredEffort(['low', 'medium', 'high'], 'high'), 'high');
  });

  it('falls back to high before medium/low when no preferred default', () => {
    assert.equal(resolvePreferredEffort(['low', 'medium', 'high']), 'high');
  });
});

describe('resolveModelSwitchEffort', () => {
  it('maps the previous highest xhigh level to a target model max level', () => {
    assert.equal(resolveModelSwitchEffort('xhigh', ['off', 'low', 'default', 'high', 'max']), 'max');
  });

  it('preserves an effort level supported by the target model', () => {
    assert.equal(resolveModelSwitchEffort('high', ['off', 'low', 'default', 'high', 'max']), 'high');
  });

  it('falls back to target default when the old level has no equivalent', () => {
    assert.equal(resolveModelSwitchEffort('low', ['off', 'default']), 'default');
  });

  it('maps default/off to Grok preferred high default', () => {
    assert.equal(
      resolveModelSwitchEffort('default', ['low', 'medium', 'high'], 'high'),
      'high',
    );
    assert.equal(
      resolveModelSwitchEffort('off', ['low', 'medium', 'high'], 'high'),
      'high',
    );
  });
});

describe('resolveModelSwitchState', () => {
  it('switches model capability state atomically and discards the previous context snapshot', () => {
    assert.deepEqual(resolveModelSwitchState({
      providerId: 'chatgpt::gpt-5.6-sol',
      currentEffort: 'xhigh',
      targetLevels: ['off', 'low', 'default', 'high', 'max'],
    }), {
      modelProviderId: 'chatgpt::gpt-5.6-sol',
      effort: 'max',
    });
  });

  it('uses preferredDefault when switching onto Grok-like levels', () => {
    assert.deepEqual(resolveModelSwitchState({
      providerId: 'grok::grok-4.5',
      currentEffort: 'default',
      targetLevels: ['low', 'medium', 'high'],
      preferredDefault: 'high',
    }), {
      modelProviderId: 'grok::grok-4.5',
      effort: 'high',
    });
  });
});

describe('last model provider shared memory', () => {
  const memory = new Map<string, string>();

  const installLocalStorage = () => {
    const storage = {
      getItem(key: string) {
        return memory.has(key) ? memory.get(key)! : null;
      },
      setItem(key: string, value: string) {
        memory.set(key, String(value));
      },
      removeItem(key: string) {
        memory.delete(key);
      },
      clear() {
        memory.clear();
      },
    };
    Object.defineProperty(globalThis, 'localStorage', {
      configurable: true,
      value: storage,
    });
  };

  it('writes and reads the shared last-model-provider key', () => {
    memory.clear();
    installLocalStorage();
    writeLastModelProviderId('chatgpt::gpt-5.6-sol');
    assert.equal(localStorage.getItem(LAST_MODEL_PROVIDER_KEY), 'chatgpt::gpt-5.6-sol');
    assert.equal(readLastModelProviderId(), 'chatgpt::gpt-5.6-sol');
  });

  it('ignores empty values and blank strings', () => {
    memory.clear();
    installLocalStorage();
    writeLastModelProviderId(null);
    writeLastModelProviderId('');
    writeLastModelProviderId('   ');
    assert.equal(readLastModelProviderId(), null);
  });
});

describe('resolveProviderById / resolveDraftModelProviderId', () => {
  const providers = [
    {
      id: 'uuid-default',
      groupId: 'grok-official',
      model: 'grok-3',
      apiKeyConfigured: true,
      isDefault: true,
    },
    {
      id: 'uuid-grok-45',
      groupId: 'grok-official',
      model: 'grok-4.5',
      apiKeyConfigured: true,
      isDefault: false,
    },
    {
      id: 'uuid-disabled',
      groupId: 'other',
      model: 'x',
      apiKeyConfigured: false,
      isDefault: false,
    },
  ] as const;

  it('resolves exact id and legacy groupId::model', () => {
    assert.equal(resolveProviderById(providers, 'uuid-grok-45')?.id, 'uuid-grok-45');
    assert.equal(resolveProviderById(providers, 'grok-official::grok-4.5')?.id, 'uuid-grok-45');
    assert.equal(resolveProviderById(providers, 'missing::model'), null);
  });

  it('seeds draft from remembered last model when resolvable and configured', () => {
    assert.equal(
      resolveDraftModelProviderId(providers, 'grok-official::grok-4.5'),
      'uuid-grok-45',
    );
    assert.equal(resolveDraftModelProviderId(providers, 'uuid-disabled'), null);
    assert.equal(resolveDraftModelProviderId(providers, null), null);
  });
});

describe('accessLevelMenuDescription / accessLevelTitle', () => {
  it('uses a compact menu description for full_local while preserving the OS isolation warning and full title disclosure', () => {
    const zhMenu = accessLevelMenuDescription('full_local', true);
    const enMenu = accessLevelMenuDescription('full_local', false);
    const zhTitle = accessLevelTitle('full_local', true);
    const enTitle = accessLevelTitle('full_local', false);

    assert.match(zhMenu, /无系统级隔离/);
    assert.match(zhMenu, /越界仍拦截/);
    assert.ok(zhMenu.length < zhTitle.length && zhMenu.length <= 36, `zh menu description too long: ${zhMenu.length}`);

    assert.match(enMenu, /no OS isolation/i);
    assert.ok(enMenu.length < enTitle.length && enMenu.length <= 72, `en menu description too long: ${enMenu.length}`);

    assert.match(zhTitle, /符合规则.*工作目录.*重新签署后的复核.*没有操作系统级的文件隔离保护/);
    assert.match(enTitle, /admitted.*worktree.*reissue checks.*lack OS filesystem isolation/);
  });

  it('keeps other access level menu descriptions identical to accessLevelTitle', () => {
    for (const level of [...ACCESS_LEVELS, 'restricted_local'] as const) {
      if (level === 'full_local') continue;
      assert.equal(accessLevelMenuDescription(level, true), accessLevelTitle(level, true));
      assert.equal(accessLevelMenuDescription(level, false), accessLevelTitle(level, false));
    }
  });
});
