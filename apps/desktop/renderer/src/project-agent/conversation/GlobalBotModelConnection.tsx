import { useEffect, useLayoutEffect, useRef, useState, type FormEvent } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { LlmAuthMethod, LlmChannelDescriptor } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { Dropdown } from '../../app/components/Dropdown';

const AUTH_METHODS = ['api_key', 'oauth_chatgpt', 'oauth_grok'] as const;

export function GlobalBotModelConnection({ required, i18n, onConnected }: {
  readonly required: boolean;
  readonly i18n: I18nRuntime;
  readonly onConnected: () => Promise<void>;
}) {
  const [open, setOpen] = useState(false);
  const [channels, setChannels] = useState<readonly LlmChannelDescriptor[]>([]);
  const [channelId, setChannelId] = useState('');
  const [authMethod, setAuthMethod] = useState<LlmAuthMethod>('api_key');
  const [model, setModel] = useState('');
  const [baseUrl, setBaseUrl] = useState('');
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  const [oauthCode, setOauthCode] = useState('');
  const [painted, setPainted] = useState(required);
  const card = useRef<HTMLElement>(null);
  const start = useRef<HTMLButtonElement>(null);
  const channelControl = useRef<HTMLDivElement>(null);
  const key = useRef<HTMLInputElement>(null);
  const saved = useRef<{ id: string; channelId: string } | null>(null);
  const inFlight = useRef(false);
  const focusInFlight = useRef(false);

  const channel = channels.find(item => item.id === channelId);
  const methods = AUTH_METHODS.filter(method => channel?.authMethods?.[method]);
  const oauth = authMethod !== 'api_key';
  const visible = required || painted;

  useEffect(() => {
    if (!open) return;
    const offPending = clientApi.onLlmOAuthPending(pending => setOauthCode(pending.userCode));
    const offAuthorized = clientApi.onLlmOAuthAuthorized(() => setOauthCode(''));
    return () => { offPending(); offAuthorized(); };
  }, [open]);

  useLayoutEffect(() => {
    if (required) {
      if (card.current) card.current.inert = false;
      setPainted(true);
      return;
    }
    const element = card.current;
    if (!element) return;
    const { activeElement, body } = element.ownerDocument;
    if (element.contains(activeElement) || focusInFlight.current && activeElement === body) {
      element.closest('.bot-convo')?.querySelector<HTMLTextAreaElement>('.bot-composer textarea')?.focus({ preventScroll: true });
    }
    element.inert = true;
    if (!element.getAnimations?.().length) {
      setPainted(false);
      return;
    }
    const timer = window.setTimeout(() => setPainted(false), 120);
    return () => window.clearTimeout(timer);
  }, [required]);

  useLayoutEffect(() => {
    if (open) channelControl.current?.querySelector('button')?.focus({ preventScroll: true });
  }, [open]);

  function choose(next: LlmChannelDescriptor) {
    setChannelId(next.id);
    setAuthMethod(AUTH_METHODS.find(method => next.authMethods?.[method]) ?? 'api_key');
    setBaseUrl(next.defaults.baseUrl);
    setModel(next.defaults.model);
    if (key.current) key.current.value = '';
    setFailed(false);
  }

  async function startConnection() {
    try {
      const available = (await clientApi.llmListChannels()).filter(item => AUTH_METHODS.some(method => item.authMethods?.[method]));
      if (!available[0]) throw Error('CHANNELS_UNAVAILABLE');
      setChannels(available);
      choose(available[0]);
      setOpen(true);
    } catch {
      setFailed(true);
    }
  }

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (inFlight.current || !channel) return;
    inFlight.current = true;
    focusInFlight.current = Boolean(card.current?.contains(document.activeElement));
    setBusy(true);
    setFailed(false);
    try {
      const draft = { channelId: channel.id, provider: channel.legacyProvider, name: channel.label,
        authMethod, baseUrl: baseUrl.trim(), model: oauth ? undefined : model.trim() };
      if (oauth) {
        const result = await clientApi.llmOAuthStart({ draft });
        if (!result.success) throw Error('OAUTH_UNAVAILABLE');
      } else {
        const apiKey = key.current?.value.trim();
        if (!apiKey) throw Error('KEY_REQUIRED');
        const prior = saved.current;
        const provider = prior?.channelId === channel.id
          ? await clientApi.llmUpdateProvider({ id: prior.id, ...draft, apiKey })
          : await clientApi.llmAddProvider({ ...draft, apiKey });
        saved.current = { id: provider.id, channelId: channel.id };
        if (key.current) key.current.value = '';
        const checked = await clientApi.llmTestConnection({ id: provider.id });
        if (!checked.success) throw Error('MODEL_UNAVAILABLE');
      }
      await onConnected();
    } catch {
      focusInFlight.current = false;
      setFailed(true);
    } finally {
      inFlight.current = false;
      setBusy(false);
      setOauthCode('');
    }
  }

  if (!visible) return null;
  return <section ref={card} className={`bot-global-connect${required ? '' : ' motion-exit-fade'}`}
  >
    <h2>{i18n.t('globalBot.connect.title')}</h2>
    <p>{i18n.t('globalBot.connect.description')}</p>
    {open ? <form className="bot-global-connect-form ui-form-fields" onSubmit={submit}>
      <fieldset disabled={busy}>
        <div ref={channelControl}>
          <Dropdown ariaLabel={i18n.t('globalBot.connect.channel')} value={channelId}
            options={channels.map(item => ({ value: item.id, label: item.label }))}
            onChange={value => { const next = channels.find(item => item.id === value); if (next) choose(next); }} />
        </div>
        {methods.length > 1 ? <Dropdown ariaLabel={i18n.t('globalBot.connect.auth')} value={authMethod}
          options={methods.map(method => ({ value: method, label: i18n.t(method === 'api_key' ? 'globalBot.connect.key' : 'globalBot.connect.oauth') }))}
          onChange={value => { const method = methods.find(item => item === value); if (method) setAuthMethod(method); }} /> : null}
        {!oauth ? <>
          <label>{i18n.t('globalBot.connect.endpoint')}
            <input className="ui-input" type="url" required value={baseUrl} onChange={event => setBaseUrl(event.target.value)} />
          </label>
          <label>{i18n.t('globalBot.connect.model')}
            <input className="ui-input" required value={model} onChange={event => setModel(event.target.value)} />
          </label>
          <label>{i18n.t('globalBot.connect.key')}
            <input ref={key} className="ui-input" type="password" autoComplete="off" required />
          </label>
        </> : null}
        <div className="bot-global-connect-actions">
          <button className="ui-button is-primary bot-global-connect-cta" type="submit">
            {i18n.t(oauth ? 'globalBot.connect.oauth' : 'globalBot.connect.action')}
          </button>
          <button className="ui-button" type="button" onClick={() => {
            setOpen(false); setFailed(false); requestAnimationFrame(() => start.current?.focus());
          }}>{i18n.t('recovery.cancel')}</button>
        </div>
      </fieldset>
      {busy ? <p role="status">{i18n.t('globalBot.connect.waiting')}</p> : null}
      {oauthCode ? <p>
        <code>{oauthCode}</code>{' '}
        <button className="ui-button" type="button" onClick={() => void clientApi.llmOAuthOpenPending()}>{i18n.t('globalBot.connect.oauth')}</button>
      </p> : null}
      {busy && oauth ? <button className="ui-button" type="button" onClick={() => void clientApi.llmOAuthCancel()}>
        {i18n.t('recovery.cancel')}
      </button> : null}
    </form> : <button ref={start} className="ui-button is-primary bot-global-connect-cta" type="button"
      onClick={() => void startConnection()}>{i18n.t('globalBot.connect.action')}</button>}
    {failed ? <p role="alert" className="bot-global-connect-error">{i18n.t('globalBot.connect.failed')}</p> : null}
  </section>;
}
