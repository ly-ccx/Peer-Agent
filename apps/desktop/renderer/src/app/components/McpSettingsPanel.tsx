import type { I18nRuntime } from '@peer-agent/i18n';
import { useDesktopI18n } from '../I18nContext';
import { McpConnectionEditor, publicEndpoint } from './McpConnectionEditor';
import { readMcpCommandConfig } from './mcpCommandConfig';
import { OverflowMenu } from './OverflowMenu';
import { resolveBotMcpEnabled } from '@peer-agent/protocol';
import './settings-controls.css';
import './mcp-settings.css';
import { useProviderFormGuard } from '../hooks/useProviderFormGuard';
import { useResourceRead } from '../../ui/resources/useResourceState';
import { ResourceFeedback } from '../../ui/resources/ResourceFeedback';
import { ChoiceStrip } from '../../ui/forms/ChoiceStrip';
import { isImeKey } from '../../chat/state/compositionGuard';
import type { LocalMcpServerUpsertRequest, McpConnectionProbeResult } from '@peer-agent/protocol';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { clientApi } from '../../clientApi';
import { Switch } from '../../ui/boolean-controls';
import { PeerIcon } from '../../ui/icons';
import { useConfirm } from './ConfirmProvider';
import { Drawer } from './Drawer';
import { Dropdown, type DropdownOption } from './Dropdown';
import { Overlay } from './Overlay';

type McpTransportKind = 'streamable_http' | 'sse' | 'stdio';
type McpAuthMode = 'none' | 'http_bearer' | 'http_header' | 'stdio_env' | 'oauth2';

// 回调地址由应用固定（与 main 进程 DEFAULT_OAUTH_REDIRECT_URL 保持一致），
// 仅作展示/复制用途，不再让用户手填。
const OAUTH_REDIRECT_URL = 'http://127.0.0.1:33418/mcp/oauth/callback';

type McpToolView = {
  readonly name?: string;
  readonly toolName?: string;
  readonly description?: string;
  readonly toolDesc?: string;
  readonly visible?: boolean;
};

type McpResourceView = {
  readonly uri: string;
  readonly name?: string;
  readonly description?: string;
};

type McpPromptView = {
  readonly name: string;
  readonly description?: string;
};

type McpOAuthConfigView = {
  readonly authorizationServerUrl?: string;
  readonly clientId?: string;
  readonly clientSecretConfigured?: boolean;
  readonly scopes?: readonly string[];
  readonly redirectUrl?: string;
  readonly tokenStatus?: 'missing' | 'available';
  readonly expiresAt?: string;
};

type McpCredentialView = {
  readonly credentialRef: string;
  readonly label?: string;
  readonly kind?: string;
  readonly authMode?: string;
  readonly headerName?: string;
  readonly envName?: string;
  readonly oauth?: McpOAuthConfigView;
  readonly lastFour?: string;
  readonly storage?: string;
};

type McpServerView = {
  readonly id?: string | number;
  readonly mcpId?: string | number;
  readonly displayName?: string;
  readonly name?: string;
  readonly description?: string;
  readonly enabled?: boolean;
  readonly transport?: McpTransportKind;
  readonly commandPreview?: string;
  readonly urlPreview?: string;
  readonly serverUrl?: string;
  readonly auth?: { readonly mode?: McpAuthMode; readonly credentialRef?: string; readonly headerName?: string; readonly envName?: string; readonly oauth?: McpOAuthConfigView };
  readonly policy?: { readonly trusted?: boolean };
  readonly toolsCount?: number;
  readonly visibleToolsCount?: number;
  readonly resourcesCount?: number;
  readonly promptsCount?: number;
  readonly tools?: readonly McpToolView[];
  readonly resources?: readonly McpResourceView[];
  readonly prompts?: readonly McpPromptView[];
  readonly health?: { readonly status?: string; readonly lastCheckedAt?: string | null };
  readonly manifestUpdatedAt?: string | null;
  readonly lastError?: string | null;
};

function serverIdOf(server: McpServerView): string | number {
  return server.mcpId ?? server.id ?? server.name ?? server.displayName ?? '';
}

function labelForServer(server: McpServerView): string {
  return String(server.displayName ?? server.name ?? serverIdOf(server));
}

function toolNameOf(tool: McpToolView): string {
  return String(tool.name ?? tool.toolName ?? '').trim();
}

function transportLabel(transport?: McpTransportKind): string {
  if (transport === 'stdio') return 'stdio';
  if (transport === 'sse') return 'SSE';
  return 'streamable HTTP';
}

function authLabel(i18n: I18nRuntime, auth?: McpServerView['auth']): string {
  if (!auth?.mode || auth.mode === 'none') return i18n.t('mcp.noAuth');
  if (auth.mode === 'http_bearer') return 'HTTP Bearer';
  if (auth.mode === 'http_header') return `HTTP Header${auth.headerName ? ` · ${auth.headerName}` : ''}`;
  if (auth.mode === 'stdio_env') return `stdio env${auth.envName ? ` · ${auth.envName}` : ''}`;
  if (auth.mode === 'oauth2') return `OAuth 2.0${auth.oauth?.tokenStatus === 'available' ? ' · '+i18n.t('mcp.signedInShort') : ' · '+i18n.t('mcp.needsSignIn')}`;
  return auth.mode;
}

// Heuristic: does an error message look like an unauthorized / needs-auth failure?
// Used so the auth guidance button can be derived from persisted health/lastError,
// not only from the transient in-session probe result.
function isAuthRequiredMessage(message?: string | null): boolean {
  if (!message) return false;
  const text = String(message).toLowerCase();
  return (
    text.includes('401')
    || text.includes('403')
    || text.includes('unauthorized')
    || text.includes('forbidden')
    || text.includes('www-authenticate')
    || text.includes('needs_auth')
    || text.includes('需要身份验证')
    || text.includes('缺少有效的身份凭证')
    || text.includes('身份凭证')
    || text.includes('未授权')
  );
}

function endpointForServer(i18n: I18nRuntime, server?: McpServerView): string {
  if (!server) return i18n.t('mcp.noneSelected');
  return server.transport === 'stdio' ? i18n.t('mcp.command') : publicEndpoint(server.urlPreview || server.serverUrl) || i18n.t('mcp.noAddress');
}

function formatDateTime(locale: string, value?: string | null): string {
  if (!value) return '—';
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return value;
  return date.toLocaleString(locale, {month:'short', day:'numeric', hour:'2-digit', minute:'2-digit'});
}

type McpSettingsPanelProps = {
  /** 嵌入到能力工作台等容器时隐藏自带 eyebrow + 大标题，避免双标题。 */
  readonly embedded?: boolean;
  /** server 列表加载后回传数量，供外部（如标签页计数）使用。 */
  readonly onServersCountChange?: (count: number) => void;
};

export function McpSettingsPanel({ embedded = false, onServersCountChange }: McpSettingsPanelProps = {}) {
  const confirm = useConfirm();
  const operation = useRef(false);
  const reader = useResourceRead('mcp-installed', async () => {
    const [servers, credentials] = await Promise.all([clientApi.mcpListInstalled(), clientApi.mcpListCredentials()]);
    return { servers: servers as readonly McpServerView[], credentials: credentials as readonly McpCredentialView[] };
  });
  const servers = reader.value?.servers ?? [], credentials = reader.value?.credentials ?? [];
  const i18n = useDesktopI18n();
  const [displayName, setDisplayName] = useState('');
  const [transport, setTransport] = useState<McpTransportKind>('streamable_http');
  const [url, setUrl] = useState('');
  const [command, setCommand] = useState('');
  const [argRows, setArgRows] = useState<readonly string[]>(['']);
  const [envRows, setEnvRows] = useState<readonly { readonly key: string; readonly value: string }[]>([
    { key: '', value: '' },
  ]);
  const [cwd, setCwd] = useState('');
  const [authMode, setAuthMode] = useState<McpAuthMode>('none');
  const [credentialLabel, setCredentialLabel] = useState('');
  const [credentialSecret, setCredentialSecret] = useState('');
  const [authHeaderName, setAuthHeaderName] = useState('X-API-Key');
  const [authEnvName, setAuthEnvName] = useState('MCP_TOKEN');
  const [oauthAuthorizationServerUrl, setOauthAuthorizationServerUrl] = useState('');
  const [oauthClientId, setOauthClientId] = useState('');
  const [oauthClientSecret, setOauthClientSecret] = useState('');
  const [oauthScopes, setOauthScopes] = useState('');
  const oauthRedirectUrl = OAUTH_REDIRECT_URL;
  const [oauthAuthorizationCode, setOauthAuthorizationCode] = useState('');
  const [selectedId, setSelectedId] = useState<string | number | null>(null);
  const [busy, setBusy] = useState(false);
  const [status, setStatus] = useState<string | null>(null);
  const [resourcePreview, setResourcePreview] = useState<string | null>(null);
  const [promptPreview, setPromptPreview] = useState<string | null>(null);
  const [showAddForm, setShowAddForm] = useState(false);
  const [showAdvancedSettings, setShowAdvancedSettings] = useState(false);
  const [editing, setEditing] = useState(false);
  const [manualCode, setManualCode] = useState(false);
  const [pasteJson, setPasteJson] = useState(false);
  const [configJson, setConfigJson] = useState('');
  const urlInput = useRef<HTMLInputElement>(null);
  const roster = useResourceRead('mcp-robots', async () => {
    const result = await clientApi.projectAgentList();
    if (!result.ok) throw Error(result.code);
    return result.items ?? [];
  });
  useEffect(() => { setManualCode(false); setOauthAuthorizationCode(''); }, [selectedId]);
  const [lastProbe, setLastProbe] = useState<McpConnectionProbeResult | null>(null);

  const load = useCallback(() => reader.reload(), [reader.reload]);
  useEffect(() => { if (reader.value) onServersCountChange?.(reader.value.servers.length); }, [reader.value, onServersCountChange]);

  const handleDeleteCredential = useCallback(async (credentialRef: string, label?: string) => {
    if (!credentialRef) return;
    const ok = await confirm({
      title: i18n.t('mcp.removeCredential'),
      message: i18n.t('mcp.confirmDelete', { label: label || credentialRef }),
      confirmText: i18n.t('mcp.delete'),
      tone: 'danger',
    });
    if (!ok) return;
    if (operation.current) return;
    operation.current = true; setBusy(true);
    setStatus(i18n.t('mcp.deleting'));
    try {
      await clientApi.mcpDeleteCredential({ credentialRef });
      await load();
      setStatus(i18n.t('mcp.deleted'));
    } catch (error) {
      setStatus(i18n.t('mcp.deleteFailed', { error: error instanceof Error ? error.message : String(error) }));
    } finally {
      operation.current = false; setBusy(false);
    }
  }, [i18n, confirm, load]);

  useEffect(() => {
    if (transport === 'stdio' && (authMode === 'http_bearer' || authMode === 'http_header' || authMode === 'oauth2')) setAuthMode('none');
    if (transport !== 'stdio' && authMode === 'stdio_env') setAuthMode('none');
  }, [authMode, transport]);

  const authModeOptions = useMemo<DropdownOption[]>(() => {
    const options: DropdownOption[] = [{ value: 'none', label: i18n.t('mcp.noAuth') }];
    if (transport !== 'stdio') {
      options.push({ value: 'http_bearer', label: 'HTTP Bearer token' });
      options.push({ value: 'http_header', label: 'HTTP custom header' });
      options.push({ value: 'oauth2', label: 'OAuth 2.0' });
    } else {
      options.push({ value: 'stdio_env', label: 'stdio env secret' });
    }
    return options;
  }, [i18n, transport]);

  const selected = useMemo(
    () => (selectedId == null ? null : servers.find((server) => String(serverIdOf(server)) === String(selectedId)) ?? null),
    [selectedId, servers],
  );
  const selectedProbeNeedsAuth = Boolean(
    selected
      && lastProbe?.state === 'needs_auth'
      && lastProbe.view
      && String(serverIdOf(lastProbe.view as McpServerView)) === String(serverIdOf(selected)),
  );
  // Derive "needs auth" from persisted health/lastError too, so the guidance
  // button stays visible after reload/reselect (when the transient lastProbe is
  // gone) whenever the server last failed with an unauthorized-style error.
  const selectedPersistedNeedsAuth = Boolean(
    selected
      && selected.health?.status === 'failed'
      && isAuthRequiredMessage(selected.lastError),
  );
  const selectedNeedsAuth = selectedProbeNeedsAuth || selectedPersistedNeedsAuth;

  const resetForm = useCallback(() => {
    setPasteJson(false); setConfigJson('');
    setDisplayName('');
    setTransport('streamable_http');
    setUrl('');
    setCommand('');
    setArgRows(['']);
    setEnvRows([{ key: '', value: '' }]);
    setCwd('');
    setAuthMode('none');
    setCredentialLabel('');
    setCredentialSecret('');
    setAuthHeaderName('X-API-Key');
    setAuthEnvName('MCP_TOKEN');
    setOauthAuthorizationServerUrl('');
    setOauthClientId('');
    setOauthClientSecret('');
    setOauthScopes('');
    setOauthAuthorizationCode('');
    setShowAdvancedSettings(false);
    setLastProbe(null);
  }, []);

  const updateArgRow = useCallback((index: number, value: string) => {
    setArgRows((rows) => rows.map((row, i) => (i === index ? value : row)));
  }, []);
  const addArgRow = useCallback(() => {
    setArgRows((rows) => [...rows, '']);
  }, []);
  const removeArgRow = useCallback((index: number) => {
    setArgRows((rows) => {
      const next = rows.filter((_, i) => i !== index);
      return next.length ? next : [''];
    });
  }, []);

  const updateEnvRow = useCallback((index: number, patch: { readonly key?: string; readonly value?: string }) => {
    setEnvRows((rows) => rows.map((row, i) => (i === index ? { ...row, ...patch } : row)));
  }, []);
  const addEnvRow = useCallback(() => {
    setEnvRows((rows) => [...rows, { key: '', value: '' }]);
  }, []);
  const removeEnvRow = useCallback((index: number) => {
    setEnvRows((rows) => {
      const next = rows.filter((_, i) => i !== index);
      return next.length ? next : [{ key: '', value: '' }];
    });
  }, []);

  const handleSave = useCallback(async () => {
    if (operation.current) return;
    operation.current = true; setBusy(true);
    setStatus(i18n.t('mcp.saving'));
    try {
      const args = argRows.map((item) => item.trim()).filter(Boolean);
      const env = envRows.reduce<Record<string, string>>((acc, row) => {
        const key = row.key.trim();
        if (key) acc[key] = row.value;
        return acc;
      }, {});
      let auth: LocalMcpServerUpsertRequest['auth'] = { mode: 'none' };
      if (authMode !== 'none') {
        if (authMode === 'oauth2') {
          const scopes = oauthScopes.split(/[\s,]+/).map((scope) => scope.trim()).filter(Boolean);
          // 按 label 兜底复用已有 oauth 凭证：避免移除后重新添加同名 server 时
          // 又新建一条重复凭证（历史遗留孤儿的防御路径）。
          const reuseLabel = credentialLabel.trim() || displayName.trim();
          const existing = reuseLabel
            ? credentials.find((c) => (c.kind === 'oauth2' || c.authMode === 'oauth2') && c.label === reuseLabel)
            : undefined;
          const credential = await clientApi.mcpPutCredential({
            ...(existing ? { credentialRef: existing.credentialRef } : {}),
            label: credentialLabel.trim() || displayName.trim() || undefined,
            kind: 'oauth2',
            oauth: {
              // 授权服务器地址通常留空：后端会按 MCP Authorization 规范自动发现
              // （.well-known + 动态注册）。仅在自动发现失败时才由用户手填。
              authorizationServerUrl: oauthAuthorizationServerUrl.trim() || undefined,
              clientId: oauthClientId.trim() || undefined,
              clientSecret: oauthClientSecret || undefined,
              scopes,
              // 回调地址由应用固定、后端有默认常量兜底，不再从可编辑输入透传。
            },
          });
          auth = {
            mode: 'oauth2',
            credentialRef: credential.credentialRef,
            oauth: credential.oauth,
          };
        } else {
          if (!credentialSecret.trim()) throw new Error(i18n.t('mcp.credentialRequired'));
          const credential = await clientApi.mcpPutCredential({
            label: credentialLabel.trim() || displayName.trim() || undefined,
            kind: authMode,
            secret: credentialSecret,
            headerName: authMode === 'http_header' ? authHeaderName.trim() : undefined,
            envName: authMode === 'stdio_env' ? authEnvName.trim() : undefined,
          });
          auth = {
            mode: authMode,
            credentialRef: credential.credentialRef,
            headerName: authMode === 'http_header' ? authHeaderName.trim() : undefined,
            envName: authMode === 'stdio_env' ? authEnvName.trim() : undefined,
          };
        }
      }
      const base = {
        ...(lastProbe?.view ? { id: lastProbe.view.id } : {}),
        displayName: displayName.trim() || (transport === 'stdio' ? command.trim() : url.trim()),
        transport,
        enabled: true,
      } satisfies Pick<LocalMcpServerUpsertRequest, 'displayName' | 'transport' | 'enabled'>;
      const item: LocalMcpServerUpsertRequest = transport === 'stdio'
        ? {
          ...base,
          command: command.trim(),
          args,
          env,
          cwd: cwd.trim() || null,
          auth,
        }
        : {
          ...base,
          url: url.trim(),
          serverUrl: url.trim(),
          auth,
        };
      let saved: McpServerView;
      if (transport === 'streamable_http' && authMode === 'none' && !showAdvancedSettings) {
        const probe = lastProbe?.view ? await (async () => {
          await clientApi.mcpUpsertServer(item);
          const {view, manifest} = await clientApi.mcpRefreshManifest({ serverId: lastProbe.view!.id });
          const ok = manifest.health.status === 'ok';
          const state = ok ? 'connected' : isAuthRequiredMessage(manifest.health.message) ? 'needs_auth' : 'failed';
          return {view, manifest, state, ok, health: manifest.health, toolsCount: manifest.tools.length,
            promptsCount: manifest.prompts.length, resourcesCount: manifest.resources.length} satisfies McpConnectionProbeResult;
        })() : await clientApi.mcpConnectAndRegister({
          serverName: item.displayName ?? (displayName.trim() || url.trim()),
          serverUrl: url.trim(),
        });
        setLastProbe(probe);
        if (probe.state !== 'connected') {
          setStatus(probe.state === 'needs_auth' ? i18n.t('mcp.authRequired') : i18n.t('mcp.unreachable'));
          if (probe.state === 'needs_auth') { setAuthMode('oauth2'); setShowAdvancedSettings(true); }
          await load(); return;
        }
        saved = probe.view ?? await clientApi.mcpUpsertServer(item) as McpServerView;
        setStatus(i18n.t('mcp.foundTools', { count: probe.toolsCount }));
      } else {
        saved = await clientApi.mcpUpsertServer(item) as McpServerView;
        setLastProbe(null);
        setStatus(i18n.t('mcp.saved'));
      }
      resetForm();
      setShowAddForm(false);
      await load();
      setSelectedId(serverIdOf(saved as McpServerView));
    } catch (error) {
      setStatus(error instanceof Error ? error.message : i18n.t('mcp.saveFailed'));
    } finally {
      operation.current = false; setBusy(false);
    }
  }, [i18n, credentials, lastProbe, argRows, authEnvName, authHeaderName, authMode, command, credentialLabel, credentialSecret, cwd, displayName, envRows, load, oauthAuthorizationServerUrl, oauthClientId, oauthClientSecret, oauthRedirectUrl, oauthScopes, resetForm, showAdvancedSettings, transport, url]);

  const closeForm = () => { resetForm(); setShowAddForm(false); };
  const requestFormClose = useProviderFormGuard({ displayName, transport, url, command, argRows, envRows, cwd,
    authMode, credentialLabel, credentialSecret, authHeaderName, authEnvName, oauthAuthorizationServerUrl,
    oauthClientId, oauthClientSecret, oauthScopes, configJson }, showAddForm, busy, closeForm);

  const runServerAction = useCallback(async (message: string, action: () => Promise<unknown>) => {
    if (operation.current) return;
    operation.current = true; setBusy(true);
    setStatus(i18n.t('mcp.actionPending', { action: message }));
    try {
      await action();
      await load();
      setStatus(i18n.t('mcp.actionDone', { action: message }));
    } catch (error) {
      setStatus(error instanceof Error ? error.message : i18n.t('mcp.actionFailed', { action: message }));
    } finally {
      operation.current = false; setBusy(false);
    }
  }, [i18n, load]);

  const handleFinishOAuth = useCallback(async (server: McpServerView) => {
    const code = oauthAuthorizationCode.trim();
    if (!code) {
      setStatus(i18n.t('mcp.codeRequired'));
      return;
    }
    await runServerAction(i18n.t('mcp.finishAuth'), async () => {
      await clientApi.mcpFinishOAuth({ serverId: serverIdOf(server), authorizationCode: code });
      setOauthAuthorizationCode('');
    });
  }, [i18n, oauthAuthorizationCode, runServerAction]);

  // 已保存但探测到需认证的服务器：一键将其认证方式提升为 OAuth 2.0。
  // 授权服务器地址留空交后端自动发现；提升后展示“登录授权”按钮，
  // 由用户再点一次完成登录（保留确认步骤）。
  const handlePromoteToOAuth = useCallback(async (server: McpServerView) => {
    if (operation.current) return;
    operation.current = true; setBusy(true);
    setStatus(i18n.t('mcp.switchingAuth'));
    try {
      // 复用 server 已绑定的 credentialRef，避免每次点击都新建一条孤儿 oauth 凭证。
      const existingRef = server.auth?.credentialRef;
      const credential = await clientApi.mcpPutCredential({
        ...(existingRef ? { credentialRef: existingRef } : {}),
        label: labelForServer(server),
        kind: 'oauth2',
        oauth: { scopes: [] },
      });
      await clientApi.mcpUpsertServer({
        id: String(serverIdOf(server)),
        transport: server.transport ?? 'streamable_http',
        auth: { mode: 'oauth2', credentialRef: credential.credentialRef, oauth: credential.oauth },
      });
      await load();
      setStatus(i18n.t('mcp.switchedAuth'));
    } catch (error) {
      setStatus(error instanceof Error ? error.message : i18n.t('mcp.switchFailed'));
    } finally {
      operation.current = false; setBusy(false);
    }
  }, [i18n, load]);

  const handleStartOAuth = useCallback(async (server: McpServerView) => {
    if (operation.current) return;
    operation.current = true; setBusy(true);
    setStatus(i18n.t('mcp.openingBrowser'));
    try {
      await clientApi.mcpStartOAuth({ serverId: serverIdOf(server) });
      setOauthAuthorizationCode('');
      await load();
      setStatus(i18n.t('mcp.authorized'));
    } catch (error) {
      // 把后端归一化错误码翻译成用户可读提示，避免再退化成“无认证”。
      const raw = error instanceof Error ? error.message : String(error);
      const message = raw.includes('MCP_OAUTH_NOT_CONFIGURED')
        ? i18n.t('mcp.missingOAuth')
        : raw.includes('MCP_OAUTH_UNSUPPORTED_TRANSPORT')
          ? i18n.t('mcp.httpOnly')
          : raw.includes('MCP_OAUTH_DISCOVERY_FAILED')
            ? i18n.t('mcp.discoveryFailed')
            : raw.includes('MCP_OAUTH_NO_BROWSER')
              ? i18n.t('mcp.browserFailed')
              : raw.includes('timed out')
                ? i18n.t('mcp.authTimeout')
                : raw;
      setManualCode(true);
      setStatus(i18n.t('mcp.authFailed', { reason: message }));
    } finally {
      operation.current = false; setBusy(false);
    }
  }, [i18n, load]);

  const refreshAll = useCallback(async () => {
    if (operation.current) return;
    operation.current = true; setBusy(true);
    const targets = servers.filter((server) => server.enabled !== false);
    if (targets.length === 0) {
      try {
        const loaded = await load();
        setStatus(loaded ? i18n.t('mcp.noEnabled') : i18n.t('mcp.listStale'));
      } catch (error) {
        setStatus(error instanceof Error ? error.message : i18n.t('mcp.refreshFailed'));
      } finally {
        operation.current = false; setBusy(false);
      }
      return;
    }
    const failures: string[] = [];
    let done = 0;
    for (const server of targets) {
      const name = labelForServer(server);
      setStatus(i18n.t('mcp.syncing', { current: done + 1, total: targets.length, name: name }));
      try {
        await clientApi.mcpRefreshManifest({ serverId: serverIdOf(server) });
      } catch (error) {
        failures.push(`${name}：${error instanceof Error ? error.message : i18n.t('mcp.syncFailed')}`);
      }
      done += 1;
    }
    try {
      await load();
    } catch (error) {
      failures.push(error instanceof Error ? error.message : i18n.t('mcp.reloadFailed'));
    }
    if (failures.length === 0) {
      setStatus(i18n.t('mcp.allSynced', { count: targets.length }));
    } else if (failures.length === targets.length) {
      setStatus(i18n.t('mcp.failedWithReason', { reason: failures.join(i18n.locale === 'zh-CN' ? '；' : '; ') }));
    } else {
      setStatus(i18n.t('mcp.someFailed', { done: targets.length - failures.length, total: targets.length, errors: failures.join(i18n.locale === 'zh-CN' ? '；' : '; ') }));
    }
    operation.current = false; setBusy(false);
  }, [i18n, load, servers]);

  const handleReadResource = useCallback(async (uri: string) => {
    if (!selected) return;
    if (operation.current) return;
    operation.current = true; setBusy(true);
    setStatus(i18n.t('mcp.reading'));
    try {
      const result = await clientApi.mcpReadResource({ serverId: serverIdOf(selected), uri });
      setResourcePreview(JSON.stringify(result, null, 2));
      setStatus(i18n.t('mcp.read'));
    } catch (error) {
      setStatus(error instanceof Error ? error.message : i18n.t('mcp.readFailed'));
    } finally {
      operation.current = false; setBusy(false);
    }
  }, [i18n, selected]);

  const handleGetPrompt = useCallback(async (name: string) => {
    if (!selected) return;
    if (operation.current) return;
    operation.current = true; setBusy(true);
    setStatus(i18n.t('mcp.gettingPrompt'));
    try {
      const result = await clientApi.mcpGetPrompt({ serverId: serverIdOf(selected), name, arguments: {} });
      setPromptPreview(JSON.stringify(result, null, 2));
      setStatus(i18n.t('mcp.gotPrompt'));
    } catch (error) {
      setStatus(error instanceof Error ? error.message : i18n.t('mcp.promptFailed'));
    } finally {
      operation.current = false; setBusy(false);
    }
  }, [i18n, selected]);

  const selectedTools = (selected?.tools ?? []).filter(tool => toolNameOf(tool));
  const selectedResources = selected?.resources ?? [];
  const selectedPrompts = selected?.prompts ?? [];
  const canSave = !pasteJson && (transport === 'stdio' ? Boolean(command.trim()) : Boolean(url.trim()));

  return (
    <div className={`settings-panel settings-panel--mcp${embedded ? ' settings-panel--embedded' : ''}`}>
      <header className="settings-panel__header mcp-hero">
        <div>
          {!embedded ? (
            <>
              <h2>{i18n.t('mcp.title')}</h2>
              <p>{i18n.t('mcp.intro')}</p>
            </>
          ) : null}
        </div>
        <div className="mcp-hero__actions">
          <button type="button" className="ui-button" onClick={() => setShowAddForm(true)}>
            {i18n.t('mcp.add')}
          </button>
          <button type="button" className="ui-button" onClick={() => void refreshAll()} disabled={busy}>{busy ? i18n.t('mcp.refreshing') : i18n.t('mcp.refresh')}</button>
        </div>
      </header>

      <ResourceFeedback i18n={i18n} loading={reader.loading} error={reader.error} onReload={load} />
      {status ? <p className="settings-status mcp-status" role="status">{status}</p> : null}

      {showAddForm ? (
        <Overlay
          onClose={closeForm}
          onRequestClose={requestFormClose}
          closeOnBackdrop={!busy}
          onEscape={() => busy}
          ariaLabel={i18n.t('mcp.add')}
          panelClassName="mcp-modal-card"
        >
          {({ requestClose }) => <>
            <header className="mcp-modal-header">
              <div>
                <h3>{i18n.t('mcp.add')}</h3>
                <p>{i18n.t('mcp.storage')}</p>
              </div>
              <button
                type="button"
                className="ui-button is-icon is-compact mcp-modal-close"
                aria-label={i18n.t('mcp.close')}
                onClick={requestClose}
                disabled={busy}
              >
                <PeerIcon name="close" size={12} />
              </button>
            </header>
            <fieldset className="ui-form-fields mcp-modal-body" disabled={busy}>
            <div className="settings-grid settings-grid--two">
            <ChoiceStrip kind="radio" label={i18n.t('mcp.source')} className="settings-grid__wide" value={pasteJson ? 'json' : transport === 'stdio' ? 'command' : 'address'}
              options={[{value:'address',label:i18n.t('mcp.address')}, {value:'command',label:i18n.t('mcp.command')}, {value:'json',label:i18n.t('mcp.pasteJson')}]}
              onChange={mode => { setPasteJson(mode === 'json'); setTransport(mode === 'address' ? 'streamable_http' : 'stdio'); setShowAdvancedSettings(mode !== 'address'); }} />
            {pasteJson ? <div className="settings-grid__wide"><label>{i18n.t('mcp.configJson')}<textarea value={configJson} onChange={e => setConfigJson(e.target.value)} /></label>
              <button type="button" className="ui-button" onClick={() => {
                try { const value = readMcpCommandConfig(configJson); setCommand(value.command); setCwd(value.cwd);
                  setArgRows(value.args); setEnvRows(Object.entries(value.env).map(([key, value]) => ({key,value})));
                  if (value.name) setDisplayName(value.name); setPasteJson(false); setStatus(i18n.t('mcp.checkCommand'));
                } catch { setStatus(i18n.t('mcp.invalidJson')); }
              }}>{i18n.t('mcp.readConfig')}</button></div> : <>
            <label>
              {i18n.t('mcp.name')}
              <input className="ui-input" value={displayName} onChange={(event) => setDisplayName(event.target.value)} placeholder="filesystem / sentry / internal-tools" />
            </label>
            {transport !== 'stdio' ? (
              <label>
                {i18n.t('mcp.address')}
                <input ref={urlInput} className="ui-input" value={url} onChange={(event) => setUrl(event.target.value)} placeholder="https://mcp.example.com/mcp" />
              </label>
            ) : null}
            {transport !== 'stdio' && <div className="settings-grid__wide mcp-field">
              {lastProbe && <button type="button" className="ui-button" onClick={() => urlInput.current?.focus()}>{i18n.t('mcp.changeAddress')}</button>}
              <button
                type="button"
                className="mcp-row__add"
                onClick={() => setShowAdvancedSettings((value) => !value)}
              >
                {showAdvancedSettings ? i18n.t('mcp.hideAdvanced') : i18n.t('mcp.showAdvanced')}
              </button>
              <small>{i18n.t('mcp.probeHint')}</small>
            </div>}
            {showAdvancedSettings ? (
            <>
            {transport !== 'stdio' ? <ChoiceStrip kind="radio" value={transport} label={i18n.t('mcp.protocol')}
              options={[{value:'streamable_http',label:'Streamable HTTP'}, {value:'sse',label:'SSE'}]} onChange={setTransport} /> : <>
                <label className="settings-grid__wide">
                  Command to launch
                  <input className="ui-input" value={command} onChange={(event) => setCommand(event.target.value)} placeholder="npx / uvx / node" />
                </label>
                <div className="settings-grid__wide mcp-field">
                  <span className="mcp-field__label">Arguments</span>
                  {argRows.map((arg, index) => (
                    <div key={`arg-${index}`} className="mcp-row mcp-row--single">
                      <input
                        value={arg}
                        onChange={(event) => updateArgRow(index, event.target.value)}
                        placeholder="-y / @modelcontextprotocol/server-filesystem / /tmp"
                      />
                      <button
                        type="button"
                        className="mcp-row__remove"
                        aria-label={i18n.t('mcp.removeArg')}
                        onClick={() => removeArgRow(index)}
                      >
                        <PeerIcon name="close" size={12} />
                      </button>
                    </div>
                  ))}
                  <button type="button" className="ui-button mcp-row__add" onClick={addArgRow}>
                    {i18n.t('mcp.addArg')}
                  </button>
                </div>
                <div className="settings-grid__wide mcp-field">
                  <span className="mcp-field__label">Environment variables</span>
                  {envRows.map((row, index) => (
                    <div key={`env-${index}`} className="mcp-row mcp-row--pair">
                      <input
                        value={row.key}
                        onChange={(event) => updateEnvRow(index, { key: event.target.value })}
                        placeholder="Key"
                      />
                      <input
                        value={row.value}
                        onChange={(event) => updateEnvRow(index, { value: event.target.value })}
                        placeholder="Value"
                      />
                      <button
                        type="button"
                        className="mcp-row__remove"
                        aria-label={i18n.t('mcp.removeEnv')}
                        onClick={() => removeEnvRow(index)}
                      >
                        <PeerIcon name="close" size={12} />
                      </button>
                    </div>
                  ))}
                  <button type="button" className="ui-button mcp-row__add" onClick={addEnvRow}>
                    {i18n.t('mcp.addEnv')}
                  </button>
                </div>
                <label className="settings-grid__wide">
                  Working directory
                  <input className="ui-input" value={cwd} onChange={(event) => setCwd(event.target.value)} placeholder={i18n.t('mcp.cwdHint')} />
                </label>
              </>
            }
            <label>
              {i18n.t('mcp.authMethod')}
              <Dropdown
                value={authMode}
                options={authModeOptions}
                onChange={(value) => setAuthMode(value as McpAuthMode)}
                ariaLabel={i18n.t('mcp.authMethod')}
              />
            </label>
            {authMode !== 'none' ? (
              <>
                <label>
                  {i18n.t('mcp.credentialLabel')}
                  <input className="ui-input" value={credentialLabel} onChange={(event) => setCredentialLabel(event.target.value)} placeholder="prod token / staging key" />
                </label>
                {authMode === 'oauth2' ? (
                  <>
                    <label className="settings-grid__wide">
                      {i18n.t('mcp.authUrl')}
                      <input className="ui-input" value={oauthAuthorizationServerUrl} onChange={(event) => setOauthAuthorizationServerUrl(event.target.value)} placeholder={i18n.t('mcp.authUrlHint')} />
                    </label>
                    <label>
                      Client ID
                      <input className="ui-input" value={oauthClientId} onChange={(event) => setOauthClientId(event.target.value)} placeholder={i18n.t('mcp.clientHint')} />
                    </label>
                    <label>
                      Client Secret
                      <input className="ui-input" value={oauthClientSecret} onChange={(event) => setOauthClientSecret(event.target.value)} type="password" placeholder={i18n.t('mcp.secretOptional')} />
                    </label>
                    <label>
                      Scopes
                      <input className="ui-input" value={oauthScopes} onChange={(event) => setOauthScopes(event.target.value)} placeholder={i18n.t('mcp.scopesHint')} />
                    </label>
                    <label className="settings-grid__wide">
                      {i18n.t('mcp.callback')}
                      <div className="settings-readonly-field">
                        <input className="ui-input" value={oauthRedirectUrl} readOnly onFocus={(event) => event.currentTarget.select()} />
                        <button
                          type="button"
                          className="ui-button is-compact"
                          onClick={async () => {
                            try {
                              if (!navigator.clipboard) throw Error('clipboard unavailable');
                              await navigator.clipboard.writeText(oauthRedirectUrl); setStatus(i18n.t('mcp.copied'));
                            } catch { setStatus(i18n.t('mcp.copyFailed')); }
                          }}
                        >
                          {i18n.t('mcp.copy')}
                        </button>
                      </div>
                    </label>
                  </>
                ) : (
                  <>
                    <label>
                      Secret
                      <input className="ui-input" value={credentialSecret} onChange={(event) => setCredentialSecret(event.target.value)} type="password" placeholder={i18n.t('mcp.secretHint')} />
                    </label>
                    {authMode === 'http_header' ? (
                      <label>
                        Header Name
                        <input className="ui-input" value={authHeaderName} onChange={(event) => setAuthHeaderName(event.target.value)} placeholder="X-API-Key" />
                      </label>
                    ) : null}
                    {authMode === 'stdio_env' ? (
                      <label>
                        Env Name
                        <input className="ui-input" value={authEnvName} onChange={(event) => setAuthEnvName(event.target.value)} placeholder="GITHUB_PERSONAL_ACCESS_TOKEN" />
                      </label>
                    ) : null}
                  </>
                )}
              </>
            ) : null}
            </>
            ) : null}
            </>}
            </div>
            <p className="settings-muted">{i18n.t('mcp.saveHint')}</p>
            </fieldset>
            <div className="mcp-modal-footer">
              {status ? <p className="ui-form-feedback" role="status">{status}</p> : null}
              <button type="button" className="ui-button mcp-modal-cancel" onClick={requestClose} disabled={busy}>{i18n.t('mcp.cancel')}</button>
              <button type="button" className="ui-button mcp-modal-confirm" onClick={() => void handleSave()} disabled={busy || !canSave}>{showAdvancedSettings ? i18n.t('mcp.save') : i18n.t('mcp.connect')}</button>
            </div>
          </>}
        </Overlay>
      ) : null}

      <div className="mcp-grid-wrap">
        {reader.loaded && servers.length === 0 ? (
          <div className="mcp-empty-state">
            <strong>{i18n.t('mcp.empty')}</strong>
            <p>{i18n.t('mcp.emptyHint')}</p>
          </div>
        ) : (
          <div className="skill-grid mcp-card-grid">
            {servers.map((server) => {
              const id = serverIdOf(server);
              const unverified = server.enabled !== false && (server.health?.status !== 'ok' || Boolean(server.lastError));
              return (
                <div
                  key={String(id)}
                  className={`skill-card mcp-card${server.enabled === false ? ' disabled' : ''}`}
                  role="button"
                  tabIndex={0}
                  onClick={() => { setSelectedId(id); setResourcePreview(null); setPromptPreview(null); }}
                  onKeyDown={(e) => { if (e.target !== e.currentTarget || isImeKey(e.nativeEvent)) return; if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); setSelectedId(id); setResourcePreview(null); setPromptPreview(null); } }}
                >
                  <span className="skill-avatar" aria-hidden="true">{labelForServer(server).charAt(0).toUpperCase()}</span>
                  <div className="skill-card-body">
                    <div className="skill-card-title-row">
                      <strong className="skill-card-name">{labelForServer(server)}</strong>
                      <span className="skill-card-actions">
                        {unverified ? <span className="mcp-health mcp-health--unverified">{i18n.t('mcp.verify')}</span> : null}
                        <Switch
                          checked={server.enabled !== false}
                          disabled={busy}
                          aria-label={`${labelForServer(server)} ${server.enabled !== false ? i18n.t('mcp.enabled') : i18n.t('mcp.disabled')}`}
                          onClick={(event) => event.stopPropagation()}
                          onCheckedChange={(enabled) => { void runServerAction(enabled ? i18n.t('mcp.enable') : i18n.t('mcp.disable'), () => clientApi.mcpSetEnabled({ serverId: serverIdOf(server), enabled })); }}
                        />
                      </span>
                    </div>
                    <span className="skill-card-desc">{endpointForServer(i18n, server)}</span>
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </div>

      {selected && !showAddForm ? (
        <Drawer
          onClose={() => setSelectedId(null)}
          ariaLabel={i18n.t('mcp.detail', { name: labelForServer(selected) })}
          panelClassName="mcp-drawer"
        >
          <div className="mcp-drawer-body">
            <div className="mcp-server-detail">
              <header className="mcp-detail-header">
                <div>
                  <h3>{labelForServer(selected)}</h3>
                  <p><span className={`mcp-health mcp-health--${selected.enabled === false ? 'disabled' : selected.health?.status === 'ok' ? 'ok' : selected.health?.status === 'failed' ? 'failed' : 'unverified'}`}>
                    {selected.enabled === false ? i18n.t('mcp.disabled') : selected.health?.status === 'ok' ? i18n.t('mcp.connected') : selected.health?.status === 'failed' ? i18n.t('mcp.failed') : i18n.t('mcp.verify')}
                  </span> · {selected.manifestUpdatedAt ? i18n.t('mcp.lastSync', { date: formatDateTime(i18n.locale, selected.manifestUpdatedAt) }) : i18n.t('mcp.neverSynced')}</p>
                  <small>{roster.value ? i18n.t('mcp.availableBots', { count: roster.value.filter(bot => selected.enabled !== false && selected.health?.status === 'ok' && selected.policy?.trusted !== false
                    && resolveBotMcpEnabled(bot.profile.capabilityPolicy, String(serverIdOf(selected)), true)).length }) : i18n.t('mcp.unknownBots')}</small>
                </div>
                <div className="mcp-service-actions">
                  <OverflowMenu zh={i18n.locale === 'zh-CN'} label={i18n.t('mcp.more')} items={[
                    { key: 'sync', label: i18n.t('mcp.syncTools'), disabled: busy, onSelect: () => {
                      void runServerAction(i18n.t('mcp.syncTools'), () => clientApi.mcpRefreshManifest({ serverId: serverIdOf(selected) }));
                    } },
                    { key: 'edit', label: i18n.t('mcp.edit'), onSelect: () => setEditing(true) },
                    { key: 'remove', label: i18n.t('mcp.remove'), danger: true, disabled: busy, onSelect: async () => {
                      if (await confirm({ title: i18n.t('mcp.remove'), message: i18n.t('mcp.confirmRemove', { name: labelForServer(selected) }), confirmText: i18n.t('mcp.remove'), tone: 'danger' })) {
                        await runServerAction(i18n.t('mcp.remove'), () => clientApi.mcpUninstall({ serverId: serverIdOf(selected) }));
                      }
                    } },
                  ]} />
                </div>
              </header>

              {(selected.auth?.mode === 'oauth2' || selectedNeedsAuth) && <div className="settings-actions settings-actions--wrap mcp-detail-actions">
                {selected.auth?.mode === 'oauth2' ? (
                  <button type="button" className="ui-button" disabled={busy} onClick={() => void handleStartOAuth(selected)}>
                    {selected.auth?.oauth?.tokenStatus === 'available' ? i18n.t('mcp.signInAgain') : i18n.t('mcp.signIn')}
                  </button>
                ) : selectedNeedsAuth ? (
                  <button type="button" className="ui-button" disabled={busy} onClick={() => void handlePromoteToOAuth(selected)}>{i18n.t('mcp.authenticate')}</button>
                ) : null}
              </div>}

              {selected.auth?.mode === 'oauth2' ? (
                <div className="settings-inline-form mcp-oauth-finish"><button type="button" aria-expanded={manualCode} onClick={() => setManualCode(!manualCode)}>{i18n.t('mcp.manual')}</button>
                  {manualCode && <>
                  <p className="settings-help">{i18n.t('mcp.oauthHelp', { action: selected.auth?.oauth?.tokenStatus === 'available' ? i18n.t('mcp.signInAgain') : i18n.t('mcp.signIn') })}</p>
                  <label>
                    {i18n.t('mcp.manualCode')}
                    <input className="ui-input" value={oauthAuthorizationCode} onChange={(event) => setOauthAuthorizationCode(event.target.value)} placeholder={i18n.t('mcp.codeHint')} />
                  </label>
                  <button type="button" className="ui-button" disabled={busy || !oauthAuthorizationCode.trim()} onClick={() => void handleFinishOAuth(selected)}>{i18n.t('mcp.finishAuth')}</button></>}
                </div>
              ) : null}

              {status && <p role="status" className="settings-muted">{status}</p>}
              <section className="mcp-manifest-section">
                <header className="mcp-section-header">
                  <div>
                    <h3>{i18n.t('mcp.tools')}</h3>
                    <p>{i18n.t('mcp.toolsHint')}</p>
                  </div>
                </header>
                {selectedTools.length ? (
                  <ul className="mcp-tool-list">
                    {selectedTools.map((tool) => {
                      const toolName = toolNameOf(tool);
                      return (
                        <li key={toolName}>
                          <div>
                            <strong>{toolName}</strong>
                            <p>{tool.description || tool.toolDesc || i18n.t('mcp.toolMissing')}</p>
                          </div>
                          <div className="mcp-toggle">

                            <Switch
                              checked={tool.visible !== false}
                              disabled={busy}
                              aria-label={i18n.t('mcp.toolVisibility', { name: toolName })}
                              onCheckedChange={(visible) => void runServerAction(i18n.t('mcp.setVisibility'), () => clientApi.mcpSetToolVisibility({
                                serverId: serverIdOf(selected),
                                toolName,
                                visible,
                              }))}
                            />
                          </div>
                        </li>
                      );
                    })}
                  </ul>
                ) : <p className="settings-empty">{i18n.t('mcp.emptyTools')}</p>}
              </section>

              <details><summary><PeerIcon name="chevronRight" size={14} />{i18n.t('mcp.diagnostics')}</summary>
                <button type="button" className="ui-button" disabled={busy} onClick={() => void runServerAction(selected.enabled === false ? i18n.t('mcp.enable') : i18n.t('mcp.disable'), () => clientApi.mcpSetEnabled({ serverId: serverIdOf(selected), enabled: selected.enabled === false }))}>{selected.enabled === false ? i18n.t('mcp.turnOn') : i18n.t('mcp.turnOff')}</button>
              <p>{endpointForServer(i18n, selected)}</p>
              {selected.lastError && <p className="settings-warning">{selected.lastError}</p>}
              <dl className="mcp-detail-meta">
                <div>
                  <dt>Transport</dt>
                  <dd>{transportLabel(selected.transport)}</dd>
                </div>
                <div>
                  <dt>Auth</dt>
                  <dd>
                    {selected.auth?.mode === 'oauth2'
                      ? authLabel(i18n, selected.auth)
                      : selectedNeedsAuth
                        ? i18n.t('mcp.configureOAuth')
                        : authLabel(i18n, selected.auth)}
                  </dd>
                </div>
                <div>
                  <dt>Manifest</dt>
                  <dd>{formatDateTime(i18n.locale, selected.manifestUpdatedAt)}</dd>
                </div>
                <div>
                  <dt>Tools</dt>
                  <dd>{selected.visibleToolsCount ?? selectedTools.filter((tool) => tool.visible !== false).length}/{selected.toolsCount ?? selectedTools.length} visible</dd>
                </div>
              </dl>
              {(() => {
                const bound = credentials.filter((c) => (
                  selected.auth?.credentialRef
                    ? c.credentialRef === selected.auth.credentialRef
                    : (c.label && c.label === labelForServer(selected))
                ));
                if (bound.length === 0) return null;
                return (
                  <section className="mcp-manifest-section mcp-drawer-credentials">
                    <header className="mcp-section-header">
                      <div>
                        <h3>{i18n.t('mcp.credentials')}</h3>
                        <p>{i18n.t('mcp.credentialsHint')}</p>
                      </div>
                    </header>
                    <ul className="mcp-credential-list">
                      {bound.map((credential) => (
                        <li key={credential.credentialRef} className="mcp-credential-item">
                          <span className="mcp-credential-meta">
                            <strong>{credential.label || credential.credentialRef}</strong>
                            <small>{credential.kind || credential.authMode || 'secret'}{credential.lastFour ? ` · ••••${credential.lastFour}` : ''}{credential.oauth ? ` · ${credential.oauth.tokenStatus === 'available' ? i18n.t('mcp.signedIn') : i18n.t('mcp.signedOut')}` : ''}</small>
                          </span>
                          <button
                            type="button"
                            className="mcp-credential-delete"
                            disabled={busy}
                            title={i18n.t('mcp.deleteThis')}
                            onClick={() => { void handleDeleteCredential(credential.credentialRef, credential.label); }}
                          >
                            {i18n.t('mcp.delete')}
                          </button>
                        </li>
                      ))}
                    </ul>
                  </section>
                );
              })()}

              <div className="mcp-manifest-grid">
                <section className="mcp-manifest-section">
                  <header className="mcp-section-header">
                    <div>
                      <h3>Resources</h3>
                      <p>{i18n.t('mcp.resourcePreview')}</p>
                    </div>
                  </header>
                  {selectedResources.length ? (
                    <ul className="mcp-resource-list">
                      {selectedResources.map((resource) => (
                        <li key={resource.uri}>
                          <button type="button" className="ui-button" disabled={busy} onClick={() => void handleReadResource(resource.uri)}>{resource.name || resource.uri}</button>
                          <small>{resource.uri}</small>
                        </li>
                      ))}
                    </ul>
                  ) : <p className="settings-empty">{i18n.t('mcp.emptyResources')}</p>}
                  {resourcePreview ? <pre className="mcp-preview">{resourcePreview}</pre> : null}
                </section>

                <section className="mcp-manifest-section">
                  <header className="mcp-section-header">
                    <div>
                      <h3>Prompts</h3>
                      <p>{i18n.t('mcp.promptPreview')}</p>
                    </div>
                  </header>
                  {selectedPrompts.length ? (
                    <ul className="mcp-resource-list">
                      {selectedPrompts.map((prompt) => (
                        <li key={prompt.name}>
                          <button type="button" className="ui-button" disabled={busy} onClick={() => void handleGetPrompt(prompt.name)}>{prompt.name}</button>
                          {prompt.description ? <small>{prompt.description}</small> : null}
                        </li>
                      ))}
                    </ul>
                  ) : <p className="settings-empty">{i18n.t('mcp.emptyPrompts')}</p>}
                  {promptPreview ? <pre className="mcp-preview">{promptPreview}</pre> : null}
                </section>
              </div>
              </details>
            </div>
          </div>
        </Drawer>
      ) : null}
      {selected && editing && <McpConnectionEditor id={String(serverIdOf(selected))} name={labelForServer(selected)}
        transport={selected.transport ?? 'streamable_http'} endpoint={publicEndpoint(selected.serverUrl || selected.urlPreview)}
        onClose={() => setEditing(false)} onSaved={() => { setEditing(false); void load(); }} />}
    </div>
  );
}
