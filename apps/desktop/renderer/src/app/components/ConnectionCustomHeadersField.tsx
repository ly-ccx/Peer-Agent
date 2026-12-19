import { useId, type Dispatch, type SetStateAction } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { FormState } from './modelConnectionDraft';

/**
 * 连接级自定义 Header 的编辑字段。
 *
 * Header 按渠道单份保存、组内模型共享，所以只出现在连接表单：编辑连接、从服务目录新建、
 * 手动新建模型连接。给已有连接加模型时不提供，否则会覆盖整个连接的 Header。
 */
export function ConnectionCustomHeadersField({
  form,
  setForm,
  i18n,
}: {
  form: FormState;
  setForm: Dispatch<SetStateAction<FormState>>;
  i18n: I18nRuntime;
}) {
  const zh = i18n.locale.startsWith('zh');
  const label = zh ? '自定义 Header' : 'Custom headers';
  const hintId = useId();
  return (
    <label>
      <span>{label}</span>
      <textarea
        aria-label={label}
        aria-describedby={hintId}
        value={form.customHeadersText}
        rows={3}
        placeholder={'X-Request-Source: peer-agent\nX-Gateway-Project: default'}
        onChange={(e) => setForm((prev) => ({ ...prev, customHeadersText: e.target.value }))}
      />
      <small id={hintId} className="llm-field-hint">
        {zh
          ? '每行一条，格式为 Name: value。Authorization、x-api-key 等鉴权与协议 Header 由渠道接管。Header 值会以明文保存在本机配置文件中，请勿填写长期密钥。'
          : 'One per line as Name: value. Auth and protocol headers such as Authorization and x-api-key are managed by the channel. Header values are stored in plain text in the local config file; do not enter long-lived secrets.'}
      </small>
    </label>
  );
}
