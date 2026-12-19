import '../../styles/llm-settings.css';
import { ChoiceStrip } from '../../ui/forms/ChoiceStrip';
import { useRef, useState } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { LlmChannelDescriptor, LlmModelInfo, LlmProviderConfigView } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { useProviderFormGuard } from '../hooks/useProviderFormGuard';
import { ModelCompatibilityFields } from './ModelCompatibilityFields';
import { emptyForm, descriptorFor, parseCustomHeaders, type FormState } from './modelConnectionDraft';
import { modelMetadataPatch, parseReasoningEffortMap } from './llmModelConfiguration';
import { Overlay } from './Overlay';
import { PeerIcon } from '../../ui/icons';

const numericFields = [
  'contextWindow',
  'maxOutputTokens',
  'inputPrice',
  'outputPrice',
  'cacheReadPrice',
  'cacheWritePrice',
] as const;
type Field = 'apiKey' | 'baseUrl' | 'model' | 'advanced';

export function ManualModelConnection({
  i18n,
  channels,
  group,
  inline,
  onLogin,
  onClose,
  onSaved,
}: {
  i18n: I18nRuntime;
  channels: readonly LlmChannelDescriptor[];
  group?: LlmProviderConfigView;
  inline?: boolean;
  onLogin?: (channelId: string) => void;
  onClose: () => void;
  onSaved: () => void | Promise<void>;
}) {
  const zh = i18n.locale.startsWith('zh');
  const [form, setForm] = useState(() => ({
    ...emptyForm(channels, group?.channelId ?? 'anthropic'),
    ...(group ? { model: '', name: group.name, baseUrl: group.baseUrl } : {}),
  }));
  const channel = descriptorFor(form.channelId, channels);
  const [advanced, setAdvanced] = useState(false);
  const [busy, setBusy] = useState(false);
  const [invalid, setInvalid] = useState<Field>();
  const [message, setMessage] = useState('');
  const [matched, setMatched] = useState<LlmModelInfo>();
  const beforeFill = useRef<Partial<FormState>>({});
  const region = useRef<HTMLFieldSetElement>(null);
  const lock = useRef(false);
  const guard = useProviderFormGuard(form, true, busy, onClose);
  const choices = channels.filter((c) => c.authMethods?.api_key);
  const custom = channel.id.includes('compatible');
  function fail(field: Field, text: string) {
    setInvalid(field);
    setMessage(text);
    if (field === 'advanced' || (field === 'baseUrl' && !custom)) setAdvanced(true);
    requestAnimationFrame(() => region.current?.querySelector<HTMLElement>(`[data-field="${field}"]`)?.focus());
  }
  function clearResult() {
    setMessage('');
    setInvalid(undefined);
    setMatched(undefined);
  }
  function changeConnection(field: 'model' | 'baseUrl' | 'apiKey', value: string) {
    const prior = beforeFill.current;
    beforeFill.current = {};
    clearResult();
    setForm((prev) => ({ ...prev, ...prior, [field]: value }));
  }
  async function submit(test: boolean) {
    if (lock.current || (!test && inline && !matched)) return;
    if (!group && !form.apiKey.trim())
      return fail('apiKey', zh ? '请填写服务商提供的 API Key。' : 'Enter your provider API key.');
    if (!form.baseUrl.trim()) return fail('baseUrl', zh ? '请填写服务地址。' : 'Enter the service address.');
    if (!form.model.trim())
      return fail('model', zh ? '请填写服务商使用的模型名称。' : 'Enter the provider model ID.');
    lock.current = true;
    setBusy(true);
    setMessage('');
    setInvalid(undefined);
    try {
      let customHeaders, reasoningEffortMap;
      try {
        customHeaders = parseCustomHeaders(form.customHeadersText);
        reasoningEffortMap = form.supportsReasoning
          ? parseReasoningEffortMap(form.reasoningEffortMapText)
          : undefined;
        if (
          numericFields.some((key) => form[key] && (!Number.isFinite(Number(form[key])) || Number(form[key]) < 0))
        )
          throw Error();
      } catch {
        return fail(
          'advanced',
          zh ? '请检查数值、推理映射和请求头格式。' : 'Check numeric limits, effort mapping and request headers.',
        );
      }
      const connection = {
        channelId: channel.id,
        provider: channel.legacyProvider,
        baseUrl: form.baseUrl.trim(),
        authMethod: 'api_key' as const,
        apiKey: form.apiKey.trim(),
        customHeaders,
      };
      if (test) {
        const result = group
          ? await clientApi.llmListModels({ id: group.id })
          : await clientApi.llmFetchModels(connection);
        if (!result.success || result.source !== 'remote' || result.error)
          throw Error(result.error || 'endpoint_unreachable');
        const item = result.models.find((m) => m.id === form.model.trim());
        if (!item)
          return fail(
            'model',
            zh
              ? '服务已响应，但目录中未找到此名称。请核对模型 ID。'
              : 'The service responded. Check the model ID against its catalog.',
          );
        setMatched(item);
        const previous = { ...form, ...beforeFill.current };
        const keys = numericFields.filter((k) => !previous[k] && item[k] != null);
        beforeFill.current = {
          ...Object.fromEntries(keys.map((k) => [k, previous[k]])),
          supportsVision: previous.supportsVision,
          supportsReasoning: previous.supportsReasoning,
        };
        setForm({
          ...previous,
          ...Object.fromEntries(keys.map((k) => [k, String(item[k])])),
          supportsVision: item.supportsVision ?? previous.supportsVision,
          supportsReasoning: item.supportsReasoning ?? previous.supportsReasoning,
        });
        setMessage(
          [
            zh ? '已连接到模型目录' : 'Connected to model catalog',
            item.contextWindow && `${item.contextWindow.toLocaleString()} tokens`,
            item.supportsVision && (zh ? '图像输入' : 'Vision'),
            item.supportsReasoning && (zh ? '深度思考' : 'Reasoning'),
          ]
            .filter(Boolean)
            .join(' · '),
        );
      } else {
        const model = {
          ...(matched ? modelMetadataPatch(matched, 'remote') : { metadataSource: 'manual' }),
          model: form.model.trim(),
          supportsVision: form.supportsVision,
          supportsReasoning: form.supportsReasoning,
          supportsPromptCaching: form.supportsPromptCaching,
          reasoningParamStyle: form.reasoningParamStyle || undefined,
          reasoningEffortMap,
          customHeaders,
          ...Object.fromEntries(numericFields.filter((k) => form[k] !== '').map((k) => [k, Number(form[k])])),
        };
        if (group) await clientApi.llmAddModel({ groupId: group.groupId ?? group.id, name: group.name, ...model });
        else await clientApi.llmAddProvider({ ...connection, name: channel.label, ...model });
        await onSaved();
      }
    } catch (e) {
      const credential = /401|403|credential|api.?key|unauthor|keychain/i.test(String(e));
      fail(
        credential && !group ? 'apiKey' : group ? 'model' : 'baseUrl',
        credential
          ? zh
            ? '请检查密钥是否有效，并确认账号允许访问此模型。'
            : 'Check the key and the account’s access to this model.'
          : zh
            ? '未能完成连接，请检查服务地址和网络后重试。'
            : 'Check the service address and network, then retry.',
      );
    } finally {
      lock.current = false;
      setBusy(false);
    }
  }
  const title = zh ? '添加模型连接' : 'Add model connection';
  function body(close: () => void) {
    return (
      <>
        <header className="llm-modal-header">
          <div className="llm-provider-modal-title">
            <PeerIcon name="agentFacet" size={20} />
            <div>
              <h3>{title}</h3>
              <p className="llm-provider-modal-subtitle">
                {zh
                  ? '测试连接可读取模型目录中的上下文与能力。'
                  : 'Test the connection to read model limits and capabilities.'}
              </p>
            </div>
          </div>
          <button className="llm-modal-close" aria-label={zh ? '关闭' : 'Close'} onClick={close}>
            <PeerIcon name="close" size={16} />
          </button>
        </header>
        {/* 滚动由这层 div 承担：Chromium 里 fieldset 设了 overflow 也不会滚动，表单长过面板时末尾字段够不到。 */}
        <div className="llm-modal-body">
        <fieldset ref={region} className="llm-form ui-form-fields llm-form-in-modal" disabled={busy}>
          {group ? (
            <p>
              {zh ? '服务商' : 'Provider'} · {group.name} · {zh ? '使用已保存的凭证' : 'Using saved credentials'}
            </p>
          ) : (
            <>
              <div>
                <span>{zh ? '1. 服务商预设' : '1. Provider preset'}</span>
                <ChoiceStrip
                  kind="radio"
                  className="model-presets"
                  value={channel.id}
                  label={zh ? '服务商预设' : 'Provider preset'}
                  options={choices
                    .filter((c) =>
                      ['openai', 'anthropic', 'google-ai', 'openai-compatible', channel.id].includes(c.id),
                    )
                    .map((c) => ({
                      value: c.id,
                      label:
                        c.id === 'openai-compatible'
                          ? zh
                            ? '自定义兼容接口'
                            : 'Custom endpoint'
                          : c.label.replace(' 官方', ''),
                    }))}
                  onChange={(id) => {
                    clearResult();
                    beforeFill.current = {};
                    const next = emptyForm(channels, id);
                    setForm({ ...next, apiKey: '', baseUrl: id.includes('compatible') ? '' : next.baseUrl });
                  }}
                />
              </div>
              {custom && (
                <label>
                  {zh ? '服务地址' : 'Service address'}
                  <input
                    data-field="baseUrl"
                    aria-invalid={invalid === 'baseUrl'}
                    value={form.baseUrl}
                    onChange={(e) => changeConnection('baseUrl', e.target.value)}
                  />
                </label>
              )}
              <label>
                2. API Key
                <input
                  data-field="apiKey"
                  type="password"
                  autoComplete="off"
                  aria-invalid={invalid === 'apiKey'}
                  value={form.apiKey}
                  onChange={(e) => changeConnection('apiKey', e.target.value)}
                />
              </label>
              {onLogin && Object.keys(channel.authMethods ?? {}).some((method) => method.startsWith('oauth_')) && (
                <button className="llm-advanced-toggle" type="button" onClick={() => onLogin(channel.id)}>
                  {zh ? '使用订阅账号登录' : 'Sign in with a subscription'}
                </button>
              )}
            </>
          )}
          <label>
            {zh ? '3. 模型名称' : '3. Model name'}
            <input
              data-field="model"
              aria-invalid={invalid === 'model'}
              value={form.model}
              onChange={(e) => changeConnection('model', e.target.value)}
            />
          </label>
          <button
            data-field="advanced"
            className="llm-advanced-toggle"
            type="button"
            aria-expanded={advanced}
            onClick={() => setAdvanced(!advanced)}
          >
            <PeerIcon name={advanced ? 'chevronDown' : 'chevronRight'} size={14} />
            {zh ? '兼容性与成本参数（高级）' : 'Compatibility and pricing (advanced)'}
          </button>
          {advanced && (
            <>
              {!custom && !group && (
                <label>
                  Base URL
                  <input
                    data-field="baseUrl"
                    value={form.baseUrl}
                    onChange={(e) => changeConnection('baseUrl', e.target.value)}
                  />
                </label>
              )}
              <ModelCompatibilityFields
                i18n={i18n}
                form={form}
                setForm={(update) => {
                  const next = typeof update === 'function' ? update(form) : update;
                  for (const key of Object.keys(beforeFill.current) as (keyof FormState)[]) {
                    if (next[key] !== form[key]) delete beforeFill.current[key];
                  }
                  setForm(next);
                }}
                selectedChannel={channel}
                showCustomHeaders={!group}
              />
            </>
          )}
          {message && (
            <p className={invalid ? 'llm-form-error' : 'settings-status'} role={invalid ? 'alert' : 'status'}>
              {message}
            </p>
          )}
        </fieldset>
        </div>
        <footer className="llm-modal-footer">
          <button className="ui-button" disabled={busy} onClick={() => void submit(true)}>
            {zh ? '测试连接' : 'Test connection'}
          </button>
          <button
            className="ui-button is-primary"
            disabled={busy || (inline && !matched)}
            onClick={() => void submit(false)}
          >
            {zh ? '保存模型' : 'Save model'}
          </button>
        </footer>
      </>
    );
  }
  return inline ? (
    <section className="llm-provider-modal">
      {body(() => {
        if (guard()) onClose();
      })}
    </section>
  ) : (
    <Overlay ariaLabel={title} panelClassName="llm-provider-modal" onClose={onClose} onRequestClose={guard}>
      {({ requestClose }) => body(requestClose)}
    </Overlay>
  );
}
