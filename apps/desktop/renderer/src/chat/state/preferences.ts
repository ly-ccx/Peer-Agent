import { extendedEffortLabels } from '@peer-agent/i18n';
import { createI18n } from '@peer-agent/i18n';
import { isModelReasoningEffort, modelReasoningLevels, type LocalAccessLevel, type ModelReasoningEffort } from '@peer-agent/protocol';

// chat 表达层的偏好领域定义（类型 + 常量 + 类型守卫）——纯逻辑，无副作用、不依赖 React。
//
// 从 ChatSurface.tsx 下沉而来，行为逐字保持不变。下沉目的：useEffortPreference /
// useLocalAccessPreference 等 hook 与 ChatSurface 组件都需要这些守卫/常量，下沉到 state 层后
// 双方都从这里 import，避免 hook 反向 import 组件文件造成依赖倒置。
//
// 注意 LocalAccessLevel 跨进程契约类型仍来自 @peer-agent/protocol，不在此重复定义。

/** 思考强度：通用档位 + GPT-5.6 等模型暴露的 max 档 + Grok 的 medium 档。 */
export type EffortLevel = ModelReasoningEffort;

/** 通用 provider 的思考强度档位（四档）。 */
export const BASE_EFFORT_LEVELS: readonly EffortLevel[] = ['off', 'low', 'default', 'high'];

/** OpenAI 系 provider 的思考强度档位（五档，含 xhigh）。 */
export const OPENAI_EFFORT_LEVELS: readonly EffortLevel[] = ['off', 'low', 'default', 'high', 'xhigh'];

/**
 * 把后端透传的 provider 原生档位（reasoningEffortLevels）归一化成 UI 可直接渲染的档位列表。
 *
 * 归一化规则（解决 channel 各自档位口径不一致的问题）：
 * - 保留安全的原厂档位（含 minimal / none / ultra），只丢掉空白、控制字符和超长串。
 * - 渠道声明什么就渲染什么：Grok 仅 low/medium/high，不强制补 off。
 * - 已知九档按由低到高排前，未知原厂档位保持首次出现顺序。
 * - 入参为空 / 全部非法 / 未提供时，回退到通用四档 BASE_EFFORT_LEVELS。
 */
export function normalizeEffortLevels(raw: readonly string[] | undefined | null): readonly EffortLevel[] {
  const result = modelReasoningLevels({ reasoningEffortLevels: raw });
  return result.length > 0 ? result : BASE_EFFORT_LEVELS;
}

/**
 * 判断档位列表是否还有可调档位。
 *
 * `off` 与 `none` 都表示不思考。只上报这两档时不渲染强度控件。
 */
export function hasTunableEffortLevels(levels: readonly EffortLevel[] | undefined | null): boolean {
  if (!levels || levels.length === 0) return false;
  return levels.some((level) => level !== 'off' && level !== 'none');
}

/** EffortLevel 类型守卫。 */
export const isEffortLevel = isModelReasoningEffort;

/**
 * 在目标档位中解析渠道默认思考强度。
 * 优先使用渠道声明的 defaultEffort；否则按 high → default → medium → low 回落。
 */
export function resolvePreferredEffort(
  targetLevels: readonly EffortLevel[],
  preferredDefault?: string | null,
): EffortLevel {
  if (preferredDefault && isEffortLevel(preferredDefault) && targetLevels.includes(preferredDefault)) {
    return preferredDefault;
  }
  for (const candidate of ['high', 'default', 'medium', 'low'] as const) {
    if (targetLevels.includes(candidate)) return candidate;
  }
  return targetLevels[0] ?? 'default';
}

/**
 * 切换模型时把会话当前档位投影到目标模型能力集。
 * xhigh/max 都表达“该模型的最高强度”，跨模型切换时优先保持这一语义。
 * preferredDefault 用于 Grok 等渠道把默认落到 high，而不是第一个可用档。
 */
export function resolveModelSwitchEffort(
  current: EffortLevel,
  targetLevels: readonly EffortLevel[],
  preferredDefault?: string | null,
): EffortLevel {
  if (targetLevels.includes(current)) return current;
  if (current === 'xhigh' && targetLevels.includes('max')) return 'max';
  if (current === 'max' && targetLevels.includes('xhigh')) return 'xhigh';
  // default/off 不是 Grok 原生档；切到不可关闭 Thinking 的渠道时按渠道默认。
  if ((current === 'default' || current === 'off') && preferredDefault) {
    return resolvePreferredEffort(targetLevels, preferredDefault);
  }
  if (targetLevels.includes('default')) return 'default';
  return resolvePreferredEffort(targetLevels, preferredDefault);
}

/** 模型切换的表达层状态；accounting invalidation由共享生命周期负责。 */
export function resolveModelSwitchState({
  providerId,
  currentEffort,
  targetLevels,
  preferredDefault,
}: {
  providerId: string;
  currentEffort: EffortLevel;
  targetLevels: readonly EffortLevel[];
  preferredDefault?: string | null;
}): {
  modelProviderId: string;
  effort: EffortLevel;
} {
  return {
    modelProviderId: providerId,
    effort: resolveModelSwitchEffort(currentEffort, targetLevels, preferredDefault),
  };
}

/**
 * 主聊天「当前/上次」模型的共享记忆键。
 * Quick 漂浮窗与主聊天共用：主聊天切换或恢复会话模型时写入，Quick 优先读取，
 */
export const LAST_MODEL_PROVIDER_KEY = 'peer-agent:last-model-provider';

/** 读取共享的主聊天上次/当前模型 providerId；无有效值时返回 null。 */
export function readLastModelProviderId(): string | null {
  if (typeof localStorage === 'undefined') return null;
  try {
    const value = localStorage.getItem(LAST_MODEL_PROVIDER_KEY);
    return value && value.trim() ? value : null;
  } catch {
    return null;
  }
}

/** 写入共享的主聊天上次/当前模型 providerId；空值不写。 */
export function writeLastModelProviderId(providerId: string | null | undefined): void {
  if (!providerId || !providerId.trim()) return;
  if (typeof localStorage === 'undefined') return;
  try {
    localStorage.setItem(LAST_MODEL_PROVIDER_KEY, providerId);
  } catch {
    // localStorage 不可用时静默忽略（隐私模式 / 配额满）。
  }
}

/**
 * 解析会话/记忆中的 modelProviderId 到当前 providers 列表中的真实记录。
 * 兼容历史 groupId::model 与 groupId 绑定；解析失败返回 null。
 */
export function resolveProviderById<T extends {
  id?: string | null;
  groupId?: string | null;
  model?: string | null;
  apiKeyConfigured?: boolean;
}>(providers: readonly T[] | null | undefined, modelProviderId: string | null | undefined): T | null {
  if (!modelProviderId || !providers?.length) return null;
  const exact = providers.find((provider) => provider.id === modelProviderId) || null;
  if (exact) return exact;

  if (modelProviderId.includes('::')) {
    const separator = modelProviderId.indexOf('::');
    const groupId = modelProviderId.slice(0, separator).trim();
    const model = modelProviderId.slice(separator + 2).trim();
    if (groupId && model) {
      const byComposite = providers.find((provider) => {
        const providerGroupId = typeof provider.groupId === 'string' ? provider.groupId.trim() : '';
        const providerModel = typeof provider.model === 'string' ? provider.model.trim() : '';
        return (
          providerModel === model
          && (providerGroupId === groupId || provider.id === groupId)
        );
      }) || null;
      if (byComposite) return byComposite;
    }
  }

  return providers.find((provider) => {
    const providerGroupId = typeof provider.groupId === 'string' ? provider.groupId.trim() : '';
    return providerGroupId === modelProviderId || provider.id === modelProviderId;
  }) || null;
}

/**
 * 草稿态模型种子：优先上次使用模型；可解析时返回真实 id，否则 null（UI 回退默认显示）。
 */
export function resolveDraftModelProviderId<T extends {
  id?: string | null;
  groupId?: string | null;
  model?: string | null;
  apiKeyConfigured?: boolean;
}>(
  providers: readonly T[] | null | undefined,
  rememberedId: string | null | undefined = readLastModelProviderId(),
): string | null {
  const resolved = resolveProviderById(providers, rememberedId);
  if (!resolved?.id) return null;
  if (resolved.apiKeyConfigured === false) return null;
  return resolved.id;
}

/** LocalAccessLevel 类型守卫（认 4 个合法值，含 restricted_local）。 */
export function isLocalAccessLevel(value: unknown): value is LocalAccessLevel {
  return value === 'ask_before_local'
    || value === 'session_local'
    || value === 'restricted_local'
    || value === 'full_local';
}

// 对话模式:进入 System Context 的 L6_MODE_REMINDER 层。
// 'chat' 为默认直答模式;'plan' 为先规划后执行的审批门模式;'goal' 为自驱目标模式
// (用户给目标+边界,Runner 托管 explore→plan→act→verify 闭环,最小打扰)。
//
// wire 值迁移(见 ADR 41 与 goal-mode-ultrathink-workflow 设计文档十六章):历史 'goal'
// (旧 plan 语义)已由 conversation-store 的一次性数据迁移改写为 'plan','goal' 字面量
// 腾空后重新承载自驱语义。因此这里不再把 'goal' 兼容映射为 'plan'。
export type ChatMode = 'chat' | 'plan' | 'goal';

export const ACCESS_LEVELS: readonly LocalAccessLevel[] = ['ask_before_local', 'session_local', 'full_local'];

export function accessLevelLabel(level: LocalAccessLevel, isZh: boolean): string {
  if (level === 'full_local') return isZh ? '完全访问' : 'Full access';
  if (level === 'session_local') return isZh ? '帮我批准' : 'Approve for me';
  if (level === 'restricted_local') return isZh ? '受限' : 'Restricted';
  return isZh ? '每次询问' : 'Ask';
}

export function accessLevelTitle(level: LocalAccessLevel, isZh: boolean): string {
  if (level === 'full_local') return createI18n(isZh ? 'zh-CN' : 'en-US').t('access.full_local_hint');
  if (level === 'session_local') return isZh ? '自动批准低/中风险命令；高风险动作仍会询问' : 'Auto-approve low/medium-risk commands; high-risk actions still ask';
  if (level === 'restricted_local') return isZh ? '使用受限本地访问' : 'Use restricted local access';
  return isZh ? '所有本地动作都先询问' : 'Ask before local actions';
}

export function accessLevelMenuDescription(level: LocalAccessLevel, isZh: boolean): string {
  if (level === 'full_local') return createI18n(isZh ? 'zh-CN' : 'en-US').t('access.full_local_menu_hint');
  return accessLevelTitle(level, isZh);
}

export function modeLabel(mode: ChatMode, isZh: boolean): string {
  if (mode === 'plan') return isZh ? 'Plan' : 'Plan';
  // wire chat = 默认 Agent；legacy goal 兼容显示为 Agent（同一自驱内核）
  if (mode === 'chat' || mode === 'goal') return isZh ? 'Agent' : 'Agent';
  return isZh ? 'Agent' : 'Agent';
}

/**
 * 模式切换器展示/选中用的产品值。
 *
 * wire 仍可能是 legacy `goal`，但产品层只暴露 Agent(chat)/Plan。
 * Dropdown 按 option.value 匹配 label；若不把 goal 映射到 chat，
 * 会在选项里找不到匹配项，直接把原始 wire 值 "goal" 显示出来。
 */
export function modePickerValue(mode: ChatMode): 'chat' | 'plan' {
  if (mode === 'plan') return 'plan';
  return 'chat';
}

export function modeTitle(mode: ChatMode, isZh: boolean): string {
  if (mode === 'plan') {
    return isZh
      ? '先规划，批准后再执行'
      : 'Plan first, then execute after approval';
  }
  // Agent（chat / legacy goal）：自适应规划 + 自驱执行
  return isZh
    ? '自动规划并执行，高风险时再打断'
    : 'Plan and execute automatically; interrupt only for high-risk decisions';
}

const EFFORT_LABELS: Record<string, readonly [string, string]> = {
  off: ['关闭', 'Off'],
  none: ['无', 'None'],
  minimal: ['极低', 'Minimal'],
  low: ['低', 'Low'],
  medium: ['中', 'Medium'],
  default: ['默认', 'Default'],
  high: ['高', 'High'],
  xhigh: ['超高', 'Extra high'],
  ...extendedEffortLabels,
};

/** Known ranks use one short label. Unknown factory ids are shown as declared. */
export function effortLabel(level: EffortLevel, isZh: boolean, _defaultIsAuto = false): string {
  const known = EFFORT_LABELS[level];
  if (!known) return level;
  return known[isZh ? 0 : 1];
}

/** Compact effort shown beside the model name. Same words as `effortLabel`. */
export function effortShortLabel(level: EffortLevel, isZh: boolean, defaultIsAuto = false): string {
  return effortLabel(level, isZh, defaultIsAuto);
}

/** 合法对话模式枚举。 */
// 产品层只暴露 Agent(chat) / Plan；legacy goal 仍可从会话读取，但不进模式切换器。
export const CHAT_MODES: readonly ChatMode[] = ['chat', 'plan'];

/** ChatMode 类型守卫（只接受当前 wire 值）。 */
export function isChatMode(value: unknown): value is ChatMode {
  return value === 'chat' || value === 'plan' || value === 'goal';
}

/**
 * 对持久化/跨进程输入做归一化。
 *
 * 注意:存量会话里历史的 'goal'（旧 plan 语义）由 conversation-store 初始化时的一次性
 * 数据迁移改写为 'plan';迁移完成后,'goal' 一律按新的自驱语义处理,不再兼容映射。
 */
export function normalizeChatMode(value: unknown): ChatMode {
  if (value === 'plan') return 'plan';
  if (value === 'goal') return 'goal';
  return 'chat';
}
