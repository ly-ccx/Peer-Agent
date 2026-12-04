import type { Dispatch, SetStateAction } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { LlmChannelDescriptor, LlmReasoningParamStyle } from '@peer-agent/protocol';
import { Switch } from '../../ui/boolean-controls';
import { Dropdown } from './Dropdown';
import type { FormState } from './modelConnectionDraft';

function reasoningStyleLabel(style: string | undefined, locale: string): string {
  const zh = locale === 'zh-CN';
  switch (style) {
    case 'openai-effort':
      return zh ? 'OpenAI reasoning_effort' : 'OpenAI reasoning_effort';
    case 'qwen-enable':
      return zh ? 'Qwen enable_thinking' : 'Qwen enable_thinking';
    case 'anthropic-enabled-budget':
      return zh ? 'Anthropic thinking budget_tokens' : 'Anthropic thinking budget_tokens';
    case 'anthropic-adaptive-effort':
      return zh ? 'Anthropic adaptive effort' : 'Anthropic adaptive effort';
    case 'anthropic-output-effort':
      return zh ? 'Anthropic output reasoning_effort' : 'Anthropic output reasoning_effort';
    case 'none':
      return zh ? '不发送推理参数' : 'Do not send reasoning parameters';
    default:
      return style || (zh ? '不发送推理参数' : 'Do not send reasoning parameters');
  }
}

export function ModelCompatibilityFields({
  form,
  setForm,
  selectedChannel,
  i18n,
}: {
  form: FormState;
  setForm: Dispatch<SetStateAction<FormState>>;
  selectedChannel: LlmChannelDescriptor;
  i18n: I18nRuntime;
}) {
  const reasoningStyles: readonly LlmReasoningParamStyle[] =
    selectedChannel.legacyProvider === 'anthropic'
      ? ['anthropic-enabled-budget', 'anthropic-adaptive-effort', 'anthropic-output-effort', 'none']
      : ['openai-effort', 'qwen-enable', 'none'];
  return (
    <>
      <div className="llm-token-row">
        <label>
          <span>{i18n.locale === 'zh-CN' ? '上下文窗口' : 'Context Window'}</span>
          <input
            type="number"
            value={form.contextWindow}
            placeholder={i18n.locale === 'zh-CN' ? '如 200000' : 'e.g. 200000'}
            onChange={(e) => setForm((prev) => ({ ...prev, contextWindow: e.target.value }))}
          />
        </label>
        <label>
          <span>{i18n.locale === 'zh-CN' ? '最大输出 tokens' : 'Max Output Tokens'}</span>
          <input
            type="number"
            value={form.maxOutputTokens}
            placeholder={i18n.locale === 'zh-CN' ? '如 8192' : 'e.g. 8192'}
            onChange={(e) => setForm((prev) => ({ ...prev, maxOutputTokens: e.target.value }))}
          />
        </label>
      </div>

      <div className="llm-price-group">
        <span className="llm-price-group-label">
          {i18n.locale === 'zh-CN' ? '定价（$/百万 tokens）' : 'Pricing ($/M tokens)'}
        </span>
        <div className="llm-price-row">
          <label className="llm-price-field">
            <span>{i18n.locale === 'zh-CN' ? '输入' : 'Input'}</span>
            <input
              type="number"
              step="0.01"
              value={form.inputPrice}
              placeholder="0.00"
              onChange={(e) => setForm((prev) => ({ ...prev, inputPrice: e.target.value }))}
            />
          </label>
          <label className="llm-price-field">
            <span>{i18n.locale === 'zh-CN' ? '输出' : 'Output'}</span>
            <input
              type="number"
              step="0.01"
              value={form.outputPrice}
              placeholder="0.00"
              onChange={(e) => setForm((prev) => ({ ...prev, outputPrice: e.target.value }))}
            />
          </label>
        </div>
        <div className="llm-price-row">
          <label className="llm-price-field">
            <span>{i18n.locale === 'zh-CN' ? '缓存写入' : 'Cache Write'}</span>
            <input
              type="number"
              step="0.01"
              value={form.cacheWritePrice}
              placeholder="0.00"
              onChange={(e) => setForm((prev) => ({ ...prev, cacheWritePrice: e.target.value }))}
            />
          </label>
          <label className="llm-price-field">
            <span>{i18n.locale === 'zh-CN' ? '缓存读取' : 'Cache Read'}</span>
            <input
              type="number"
              step="0.01"
              value={form.cacheReadPrice}
              placeholder="0.00"
              onChange={(e) => setForm((prev) => ({ ...prev, cacheReadPrice: e.target.value }))}
            />
          </label>
        </div>
      </div>

      <div className="llm-vision-toggle">
        <span>{i18n.locale === 'zh-CN' ? '支持多模态（图像输入）' : 'Multimodal (image input) support'}</span>
        <Switch
          checked={form.supportsVision}
          onCheckedChange={(checked) => setForm((prev) => ({ ...prev, supportsVision: checked }))}
          aria-label={i18n.locale === 'zh-CN' ? '支持多模态（图像输入）' : 'Multimodal (image input) support'}
        />
      </div>

      <div className="llm-vision-toggle">
        <span>
          {i18n.locale === 'zh-CN'
            ? '支持原生推理参数（reasoning/thinking）'
            : 'Native reasoning/thinking parameters'}
        </span>
        <Switch
          checked={form.supportsReasoning}
          onCheckedChange={(checked) =>
            setForm((prev) => ({
              ...prev,
              supportsReasoning: checked,
              reasoningEffortMapText: checked ? prev.reasoningEffortMapText : '',
            }))
          }
          aria-label={i18n.locale === 'zh-CN' ? '支持原生推理参数' : 'Native reasoning parameters'}
        />
      </div>

      {form.supportsReasoning ? (
        <>
          <label>
            <span>{i18n.locale === 'zh-CN' ? '推理参数方言' : 'Reasoning Param Style'}</span>
            <Dropdown
              value={form.reasoningParamStyle || selectedChannel.capabilities?.reasoning?.paramStyle || 'none'}
              ariaLabel={i18n.locale === 'zh-CN' ? '选择推理参数方言' : 'Select reasoning parameter style'}
              options={reasoningStyles.map((style) => ({
                value: style,
                label: reasoningStyleLabel(style, i18n.locale),
              }))}
              onChange={(style) =>
                setForm((prev) => ({ ...prev, reasoningParamStyle: style as LlmReasoningParamStyle }))
              }
            />
          </label>

          <label>
            <span>{i18n.locale === 'zh-CN' ? '思考强度映射' : 'Reasoning Effort Map'}</span>
            <textarea
              value={form.reasoningEffortMapText}
              rows={4}
              placeholder={
                '{\n  "minimal": "high",\n  "low": "high",\n  "medium": "high",\n  "high": "high",\n  "xhigh": "max"\n}'
              }
              onChange={(e) => setForm((prev) => ({ ...prev, reasoningEffortMapText: e.target.value }))}
            />
            <small className="llm-field-hint">
              {i18n.locale === 'zh-CN'
                ? '可选。把统一思考档位映射成当前网关真正接受的值；default 会优先匹配 default，其次匹配 medium。'
                : 'Optional. Maps Peer Agent effort levels to values accepted by this gateway; default checks default first, then medium.'}
            </small>
          </label>
        </>
      ) : null}

      <div className="llm-vision-toggle">
        <span>
          {i18n.locale === 'zh-CN'
            ? '启用 Prompt 缓存（仅当网关真正复用缓存时开启，否则纯增成本）'
            : 'Enable prompt caching (only if the gateway actually reuses cache; otherwise pure cost)'}
        </span>
        <Switch
          checked={form.supportsPromptCaching}
          onCheckedChange={(checked) => setForm((prev) => ({ ...prev, supportsPromptCaching: checked }))}
          aria-label={i18n.locale === 'zh-CN' ? '启用 Prompt 缓存' : 'Enable prompt caching'}
        />
      </div>

      <label>
        <span>{i18n.locale === 'zh-CN' ? '自定义 Header' : 'Custom Headers'}</span>
        <textarea
          value={form.customHeadersText}
          rows={3}
          placeholder={'X-Request-Source: peer-agent\nX-Gateway-Project: default'}
          onChange={(e) => setForm((prev) => ({ ...prev, customHeadersText: e.target.value }))}
        />
        <small className="llm-field-hint">
          {i18n.locale === 'zh-CN'
            ? '每行一条 Header。Authorization、x-api-key、Content-Type 等鉴权与协议 Header 由渠道接管。'
            : 'One header per line. Authorization, x-api-key, Content-Type, and protocol headers are managed by the channel.'}
        </small>
      </label>
    </>
  );
}
