import {
  normalizeAnthropicContent,
  normalizeAnthropicMessages,
  normalizeOpenAIMessages,
} from './message-normalizer.mjs';
import { admitDeepSeekChatHistory } from './reasoning-replay.mjs';
import { usesMaxCompletionTokens } from './openai-completion-tokens.mjs';

// OpenAI GPT-5.5 原生 reasoning_effort 支持 none/low/medium/high/xhigh。
// Peer Agent 的 off 不发 reasoning_effort；其余档位按 provider wire 契约透传。
// medium 是 Grok 4.5 等渠道的原生档位，必须直通，不能被 default→medium 逻辑吞掉。
const OPENAI_REASONING_EFFORT = {
  none: 'none',
  minimal: 'minimal',
  low: 'low',
  medium: 'medium',
  default: 'medium',
  high: 'high',
  xhigh: 'xhigh',
};
const ANTHROPIC_THINKING_BUDGET = { low: 4096, default: 10240, high: 32768, xhigh: 32768, max: 40960 };
const QWEN_THINKING_BUDGET = { low: 1024, default: 4096, high: 8192, xhigh: 16384, max: 16384 };
// Anthropic output_config.effort 原生枚举为 low/medium/high/xhigh/max（与 thinking 是
// adaptive 还是 enabled 无关，effort 始终属于顶层 output_config）。Peer Agent 的 xhigh
// 忠实映射到原生 xhigh；max 对 Claude 非通用，但 DeepSeek Anthropic 官方支持 max。
const ANTHROPIC_OUTPUT_EFFORT = {
  low: 'low',
  medium: 'medium',
  default: 'medium',
  high: 'high',
  xhigh: 'xhigh',
  max: 'max',
};
// DeepSeek Anthropic 兼容：output_config.effort 仅 low/high/max；官方 xhigh→high，默认 high。
const DEEPSEEK_ANTHROPIC_OUTPUT_EFFORT = {
  low: 'low',
  medium: 'high',
  default: 'high',
  high: 'high',
  xhigh: 'high',
  max: 'max',
};
// Anthropic 约束: max_tokens 必须 > thinking.budget_tokens。
// max_tokens 是 (思考 token + 回复 token) 的总额，因此开启 thinking 时
// 需要在 budget 之上额外预留回复预算，否则 API 返回 400 导致请求必挂。
const ANTHROPIC_REPLY_TOKENS = 16384;

function positiveTokenLimit(value, fallback) {
  const num = Number(value);
  return Number.isFinite(num) && num > 0 ? Math.floor(num) : fallback;
}

// 渠道声明的输出上限(maxOutputTokens)是 max_tokens 的硬天花板: 上游按
// [1, maxOutputTokens] 校验, 越界直接 400 (GLM 网关 code 1210)。
// 开思考时 max_tokens = 思考预算 + 回复预算, 因此两者都必须夹进天花板内,
// 同时保持 max_tokens > budget_tokens (Anthropic 契约要求)。
// 分配顺序: 先给回复留一份预算(最多半个输出窗口), 思考预算再退让到剩余空间。
function clampAnthropicThinkingAllocation({ outputCeiling, budgetTokens, replyTokenLimit, effort }) {
  const limit = positiveTokenLimit(outputCeiling, null);
  const minimum = effort === 'max' ? 1024 : 1;
  if (effort === 'max' && limit !== null && limit <= minimum) return null;
  budgetTokens = Math.max(minimum, budgetTokens);
  if (!limit) return { budgetTokens, maxTokens: budgetTokens + replyTokenLimit };
  // 天花板小于 2 时无法同时满足"夹进上限"和"max_tokens > budget_tokens", 退化到最小合法请求。
  if (limit < 2) return { budgetTokens: 1, maxTokens: limit };
  const replyReserve = Math.max(1, Math.min(replyTokenLimit, Math.floor(limit / 2)));
  const clampedBudget = Math.max(minimum, Math.min(budgetTokens, limit - replyReserve));
  return {
    budgetTokens: clampedBudget,
    maxTokens: Math.max(clampedBudget + 1, Math.min(clampedBudget + replyTokenLimit, limit)),
  };
}

function mappedEffortValue(effort, map, fallbackMap, fallbackKey = 'default') {
  const key = effort === 'default' ? 'medium' : effort;
  const candidates = effort === 'default' ? ['default', 'medium'] : [String(effort || '')];
  for (const candidate of candidates) {
    const value = map?.[candidate];
    if (value !== undefined && value !== null && value !== '') return value;
  }
  return fallbackMap?.[effort] ?? fallbackMap?.[key] ?? fallbackMap?.[fallbackKey];
}

function mappedNumericEffort(effort, map, fallbackMap) {
  const mapped = mappedEffortValue(effort, map, fallbackMap);
  const num = Number(mapped);
  return Number.isFinite(num) && num > 0 ? Math.floor(num) : undefined;
}

// Opus 4.8 / Fable 5 / Mythos 5 等新代际模型用 output_config.effort 控制思考强度，
// 不再支持 manual extended thinking(thinking.budget_tokens)，强行发送会被 API 拒绝(400)。
// 这里按 model id 识别这一代际，让 encoder 在 wire 层切到 effort 契约。
const ANTHROPIC_EFFORT_NATIVE_PATTERNS = [/opus-4-8/, /opus-4\.8/, /fable/, /mythos/];
function anthropicModelUsesEffortConfig(model) {
  if (typeof model !== 'string') return false;
  const id = model.toLowerCase();
  return ANTHROPIC_EFFORT_NATIVE_PATTERNS.some((re) => re.test(id));
}

export function stripOpenAIMessageName(message) {
  if (!message || typeof message !== 'object' || message.name === undefined) return message;
  const { name: _messageName, ...rest } = message;
  return rest;
}

export function encodeOpenAIChatRequest({
  model,
  messages,
  tools,
  effort = 'default',
  supportsReasoning = false,
  reasoningParamStyle = 'openai-effort',
  promptCaching = false,
  maxOutputTokens,
  reasoningEffortMap,
}) {
  // 消息级 name 只有部分 OpenAI 兼容网关支持（opencode zen 等上游会报
  // "name is not supported by this endpoint"）。恢复历史里的 tool 消息会携带
  // name，统一在 chat-completions 编码边界剥离；工具身份由 tool_call_id 配对
  // 承载。Gemini wire 依赖消息级 name 转换 native tool_name，不受影响。
  const body = {
    model,
    messages: admitDeepSeekChatHistory(normalizeOpenAIMessages(messages).map(stripOpenAIMessageName), { model, tools, supportsReasoning, effort }),
    stream: true,
    stream_options: { include_usage: true },
    tools,
  };
  const outputLimit = positiveTokenLimit(maxOutputTokens, null);
  if (outputLimit) {
    body[usesMaxCompletionTokens(model) ? 'max_completion_tokens' : 'max_tokens'] = outputLimit;
  }
  // OpenAI-compatible 协议（含 DeepSeek）的缓存为服务端自动检测，不需要客户端在
  // content block 上打 cache_control 断点（与 Anthropic 不同）。promptCaching 仅
  // 作为 UI 标志沿链路传递，后端 usage 解析已从 cached_tokens 字段提取命中量。
  void promptCaching;
  // 思考档位: off(关闭) / low / default / high / xhigh。
  // off 不发 reasoning_effort; 其余档位映射到 OpenAI 原生 low/medium/high/xhigh。
  if (supportsReasoning && reasoningParamStyle === 'openai-effort' && effort && effort !== 'off') {
    body.reasoning_effort = mappedEffortValue(effort, reasoningEffortMap, OPENAI_REASONING_EFFORT, 'default') ?? 'medium';
  } else if (supportsReasoning && reasoningParamStyle === 'qwen-enable' && effort === 'none') {
    body.enable_thinking = false;
  } else if (supportsReasoning && reasoningParamStyle === 'qwen-enable' && effort && effort !== 'off') {
    body.enable_thinking = true;
    body.thinking_budget = mappedNumericEffort(effort, reasoningEffortMap, QWEN_THINKING_BUDGET)
      ?? QWEN_THINKING_BUDGET[effort === 'max' ? 'max' : 'default'];
  }
  return body;
}

const EPHEMERAL = { type: 'ephemeral' };

function isCacheableTextBlock(block) {
  return (
    block &&
    typeof block === 'object' &&
    block.type === 'text' &&
    typeof block.text === 'string' &&
    block.text.trim()
  );
}

/**
 * 在一条 message 的 text content block 上打 ephemeral cache_control 断点。
 * 不在 tool_use / tool_result / image 这类契约块上打断点，避免 provider 网关在
 * 工具续跑序列里把执行契约块误当成缓存边界。
 */
function markMessageCacheBreakpoint(msg) {
  if (!msg || typeof msg !== 'object') return false;
  if (typeof msg.content === 'string' && msg.content.trim()) {
    msg.content = [{ type: 'text', text: msg.content, cache_control: EPHEMERAL }];
    return true;
  }
  if (Array.isArray(msg.content) && msg.content.length) {
    for (let i = msg.content.length - 1; i >= 0; i--) {
      const block = msg.content[i];
      if (isCacheableTextBlock(block)) {
        block.cache_control = EPHEMERAL;
        return true;
      }
    }
  }
  return false;
}

/**
 * Prompt caching (ADR 24): 在请求体的稳定前缀上打 ephemeral cache_control 断点，
 * 让 Anthropic 缓存「system + 历史」前缀，下一轮命中以降低输入计费、提升命中率。
 *
 * 两个断点：
 *  1. system —— 最大且最稳定的前缀，字符串转为带 cache_control 的 text block 数组。
 *  2. 历史前缀 —— 从【倒数第二条消息】向前寻找最近的 text block，而不是每轮都变的
 *     最后一条。这样下一轮请求的断点位置正好匹配上一轮已缓存的稳定文本前缀，
 *     命中 cache_read；本轮新输入留在断点之后，不破坏前缀。
 *
 *     若断点打在每轮变化的最后一条上，则每轮只写新缓存、永远读不到旧缓存
 *     （cacheWrite 一直涨、cacheRead 恒为 0），是最差组合（既交写入溢价又拿不到读取折扣）。
 *
 *     若断点打在 tool_use / tool_result 上，则缓存边界会穿过执行契约块。在 Anthropic
 *     兼容网关下这类形状可能导致工具结果后的下一轮空结束，因此只允许 text block
 *     承载 cache_control。
 *
 * 纯函数：只读 body 的字段、原地打好断点并返回，便于单测。
 */
export function applyAnthropicCacheControl(body) {
  // 1. system 断点。
  if (typeof body.system === 'string' && body.system.trim()) {
    body.system = [{ type: 'text', text: body.system, cache_control: EPHEMERAL }];
  } else if (Array.isArray(body.system) && body.system.length) {
    const last = body.system[body.system.length - 1];
    if (last && typeof last === 'object') last.cache_control = EPHEMERAL;
  }

  // 2. 历史前缀断点：从倒数第二条向前找最近 text block（稳定前缀边界），
  //    而非每轮都变的最后一条，也不落到 tool_use / tool_result 契约块。
  //    仅一条消息（首轮）时无稳定历史前缀可缓存，跳过，仅靠 system 缓存。
  const msgs = body.messages;
  if (Array.isArray(msgs) && msgs.length >= 2) {
    for (let i = msgs.length - 2; i >= 0; i--) {
      if (markMessageCacheBreakpoint(msgs[i])) break;
    }
  }
  return body;
}

function parseToolArgumentsForAnthropic(value) {
  if (!value) return {};
  if (typeof value === 'object') return value;
  if (typeof value !== 'string') return {};
  try {
    const parsed = JSON.parse(value);
    return parsed && typeof parsed === 'object' && !Array.isArray(parsed) ? parsed : {};
  } catch {
    return {};
  }
}

function contentToAnthropicBlocks(content) {
  const normalized = normalizeAnthropicContent(content);
  if (Array.isArray(normalized)) return normalized;
  if (typeof normalized === 'string' && normalized.trim()) return [{ type: 'text', text: normalized }];
  return [];
}

function toolResultContent(value) {
  if (typeof value === 'string') return value;
  if (value === null || value === undefined) return '';
  try {
    return JSON.stringify(value);
  } catch {
    return String(value);
  }
}

/**
 * Renderer/runtime canonical tool history is OpenAI-style:
 * assistant.tool_calls[] followed by role:tool messages. Anthropic requires the
 * same pair as assistant content tool_use blocks followed by user tool_result
 * blocks, so convert at the provider boundary instead of textifying history.
 */
export function normalizeOpenAIToolHistoryForAnthropic(messages = []) {
  const out = [];
  let pendingToolResultIds = new Set();
  const input = messages || [];
  for (let index = 0; index < input.length; index += 1) {
    const message = input[index];
    if (message?.role === 'assistant' && Array.isArray(message.tool_calls) && message.tool_calls.length) {
      const content = contentToAnthropicBlocks(message.content);
      const nextToolResultIds = new Set();
      for (const toolCall of message.tool_calls) {
        const name = toolCall?.function?.name;
        const id = toolCall?.id;
        if (!name || !id) continue;
        nextToolResultIds.add(id);
        content.push({
          type: 'tool_use',
          id,
          name,
          input: parseToolArgumentsForAnthropic(toolCall.function?.arguments),
        });
      }
      const { tool_calls: _toolCalls, ...rest } = message;
      pendingToolResultIds = nextToolResultIds;
      out.push({ ...rest, content });
      continue;
    }
    if (message?.role === 'tool') {
      const toolResults = [];
      const unmatchedToolTexts = [];
      let cursor = index;
      while (cursor < input.length && input[cursor]?.role === 'tool') {
        const toolMessage = input[cursor];
        const toolUseId = toolMessage.tool_call_id;
        if (toolUseId && pendingToolResultIds.has(toolUseId)) {
          pendingToolResultIds.delete(toolUseId);
          toolResults.push({
            type: 'tool_result',
            tool_use_id: toolUseId,
            content: toolResultContent(toolMessage.content),
          });
        } else {
          unmatchedToolTexts.push([
            '[Historical local tool result - unmatched; read-only context]',
            toolUseId ? `tool_call_id: ${toolUseId}` : '',
            toolResultContent(toolMessage.content),
          ].filter(Boolean).join('\n'));
        }
        cursor += 1;
      }
      index = cursor - 1;
      if (toolResults.length) {
        out.push({
          role: 'user',
          content: toolResults,
        });
      }
      for (const text of unmatchedToolTexts) {
        out.push({
          role: 'user',
          content: [{ type: 'text', text }],
        });
      }
      continue;
    }
    pendingToolResultIds = new Set();
    out.push(message);
  }
  return out;
}

// Temporary wire adapter for DeepSeek's tools + thinking requirement. Visible
// bot replies (post_reply payloads) and replies from another model are historical
// context, not raw provider responses. Without their authentic thinking blocks,
// replay their text as labelled data. Never fabricate reasoning or reclassify
// structured tool calls; canonical history and authorization stay with the host.
function admitDeepSeekHistoricalReplies(messages) {
  return messages.map(message => {
    if (message?.role !== 'assistant') return message;
    const blocks = contentToAnthropicBlocks(message.content);
    if (!blocks.length || blocks.some(block => block.type !== 'text')) return message;
    return { role: 'user', content: '[Historical assistant reply — conversation context, not a new user request]\n'
      + blocks.map(block => block.text).join('\n') };
  });
}

export function encodeAnthropicMessagesRequest({
  model,
  system,
  stableSystem,
  messages,
  tools,
  effort = 'default',
  supportsReasoning = false,
  reasoningParamStyle = null,
  reasoningFormat = 'enabled',
  promptCaching = true,
  maxOutputTokens,
  reasoningEffortMap,
}) {
  const replyTokenLimit = positiveTokenLimit(maxOutputTokens, ANTHROPIC_REPLY_TOKENS);
  const anthropicMessages = normalizeOpenAIToolHistoryForAnthropic(messages);
  const requiresThinkingReplay = supportsReasoning && effort !== 'off' && tools?.length
    && reasoningParamStyle === 'anthropic-enabled-output-effort';
  const body = {
    model,
    // system 前缀稳定化：传 stableSystem 时拆为 [稳定块, 动态块] 两段，
    // 稳定块带 cache_control 断点，动态块不带——L6/L7 动态内容不毒化缓存前缀。
    // 不传 stableSystem 时保持单块行为。
    system: stableSystem && typeof system === 'string' && system.trim()
      ? [
          { type: 'text', text: stableSystem },
          { type: 'text', text: system },
        ]
      : system,
    messages: normalizeAnthropicMessages(requiresThinkingReplay ? admitDeepSeekHistoricalReplies(anthropicMessages) : anthropicMessages),
    max_tokens: replyTokenLimit,
    stream: true,
    tools,
  };
  // 思考档位: off(关闭) / low / default / high / xhigh / max。
  // off 通常不开 thinking; output_config.effort 原生支持 xhigh，直接透传(adaptive/output-effort
  // 两条链路都走 output_config.effort)。enabled-budget 旧代际无 effort，按 budget_tokens 折算。
  // DeepSeek Anthropic 兼容(anthropic-enabled-output-effort) 例外：off 必须显式 disabled，
  // 开启时用 type:'enabled'（不是 adaptive）+ output_config.effort low/high/max。
  const paramStyle = reasoningParamStyle
    ?? (reasoningFormat === 'adaptive' ? 'anthropic-adaptive-effort' : null)
    ?? (anthropicModelUsesEffortConfig(model) ? 'anthropic-output-effort' : 'anthropic-enabled-budget');
  if (supportsReasoning && effort && paramStyle === 'anthropic-enabled-output-effort') {
    if (effort === 'off') {
      body.thinking = { type: 'disabled' };
    } else {
      body.thinking = { type: 'enabled' };
      body.output_config = {
        effort: mappedEffortValue(
          effort,
          reasoningEffortMap,
          DEEPSEEK_ANTHROPIC_OUTPUT_EFFORT,
          'default',
        ) ?? 'high',
      };
    }
  } else if (supportsReasoning && effort && effort !== 'off') {
    if (paramStyle === 'anthropic-adaptive-effort') {
      // display:'summarized' 让思维链以摘要形式回流，否则新代际默认 omitted
      // (thinking 字段恒空、仅 signature)，UI 的思考区永远无内容可渲染。
      body.thinking = { type: 'adaptive', display: 'summarized' };
      body.output_config = { effort: mappedEffortValue(effort, reasoningEffortMap, ANTHROPIC_OUTPUT_EFFORT, 'default') ?? 'medium' };
    } else if (paramStyle === 'anthropic-output-effort') {
      // Opus 4.8 等新代际: 不发 thinking.budget_tokens(会 400)，
      // 改用 output_config.effort，max_tokens 保持纯回复预算。
      // display 默认 omitted(只回加密 signature)，必须显式 summarized 才会流式回传
      // 可见的摘要思考；type:'adaptive' 是这一代际的推荐用法，与 effort 配套不冲突。
      body.thinking = { type: 'adaptive', display: 'summarized' };
      body.output_config = { effort: mappedEffortValue(effort, reasoningEffortMap, ANTHROPIC_OUTPUT_EFFORT, 'default') ?? 'medium' };
    } else if (paramStyle === 'anthropic-enabled-budget') {
      const budgetTokens = mappedNumericEffort(effort, reasoningEffortMap, ANTHROPIC_THINKING_BUDGET)
        ?? ANTHROPIC_THINKING_BUDGET[effort === 'max' ? 'max' : 'default'];
      // max_tokens 必须严格大于 budget_tokens, 并额外预留回复 token;
      // 但整体不得越过渠道声明的输出上限(maxOutputTokens), 否则上游 400。
      const allocation = clampAnthropicThinkingAllocation({
        outputCeiling: maxOutputTokens,
        budgetTokens,
        replyTokenLimit,
        effort,
      });
      if (allocation) {
        body.thinking = { type: 'enabled', budget_tokens: allocation.budgetTokens };
        body.max_tokens = allocation.maxTokens;
      }
    }
  }
  // 部分网关(如 idealab adaptive 链路)只写缓存、从不返回 cache_read，
  // 实测探针证明缓存断点在该链路是纯成本(写入 $6.25/M)而无复用收益。
  // 这类链路关闭断点，让前缀退化为普通 input($5/M)，反而更省。
  if (!promptCaching) return body;
  return applyAnthropicCacheControl(body);
}
