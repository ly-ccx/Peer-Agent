import { McpConnectionEditor, publicEndpoint } from './McpConnectionEditor';
import { readMcpCommandConfig } from './mcpCommandConfig';
import { OverflowMenu } from './OverflowMenu';
import { resolveBotMcpEnabled } from '@peer-agent/protocol';
import './settings-controls.css';
import './mcp-settings.css';
import { createI18n } from '@peer-agent/i18n';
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

function authLabel(auth?: McpServerView['auth']): string {
  if (!auth?.mode || auth.mode === 'none') return '无认证';
  if (auth.mode === 'http_bearer') return 'HTTP Bearer';
  if (auth.mode === 'http_header') return `HTTP Header${auth.headerName ? ` · ${auth.headerName}` : ''}`;
  if (auth.mode === 'stdio_env') return `stdio env${auth.envName ? ` · ${auth.envName}` : ''}`;
  if (auth.mode === 'oauth2') return `OAuth 2.0${auth.oauth?.tokenStatus === 'available' ? ' · 已登录' : ' · 需要登录'}`;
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

function endpointForServer(server?: McpServerView): string {
  if (!server) return '未选择连接';
  return server.transport === 'stdio' ? '本机命令行' : publicEndpoint(server.urlPreview || server.serverUrl) || '服务地址未提供';
}

function formatDateTime(value?: string | null): string {
  if (!value) return '—';
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return value;
  return date.toLocaleString('zh-CN', {month:'short', day:'numeric', hour:'2-digit', minute:'2-digit'});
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
  const i18n = useMemo(() => createI18n('zh-CN'), []);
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
      title: '删除凭证',
      message: `确认删除凭证「${label || credentialRef}」？此操作不可撤销。`,
      confirmText: '删除',
      tone: 'danger',
    });
    if (!ok) return;
    if (operation.current) return;
    operation.current = true; setBusy(true);
    setStatus('正在删除凭证…');
    try {
      await clientApi.mcpDeleteCredential({ credentialRef });
      await load();
      setStatus('凭证已删除。');
    } catch (error) {
      setStatus(`删除凭证失败：${error instanceof Error ? error.message : String(error)}`);
    } finally {
      operation.current = false; setBusy(false);
    }
  }, [confirm, load]);

  useEffect(() => {
    if (transport === 'stdio' && (authMode === 'http_bearer' || authMode === 'http_header' || authMode === 'oauth2')) setAuthMode('none');
    if (transport !== 'stdio' && authMode === 'stdio_env') setAuthMode('none');
  }, [authMode, transport]);

  const authModeOptions = useMemo<DropdownOption[]>(() => {
    const options: DropdownOption[] = [{ value: 'none', label: '无认证' }];
    if (transport !== 'stdio') {
      options.push({ value: 'http_bearer', label: 'HTTP Bearer token' });
      options.push({ value: 'http_header', label: 'HTTP custom header' });
      options.push({ value: 'oauth2', label: 'OAuth 2.0' });
    } else {
      options.push({ value: 'stdio_env', label: 'stdio env secret' });
    }
    return options;
  }, [transport]);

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
    setStatus('保存 MCP 连接中…');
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
          if (!credentialSecret.trim()) throw new Error('请填写 MCP 凭证。');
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
          setStatus(probe.state === 'needs_auth' ? '服务要求身份验证，请展开高级连接选择认证方式。' : '未能连接服务，请修改地址或展开高级连接。');
          if (probe.state === 'needs_auth') { setAuthMode('oauth2'); setShowAdvancedSettings(true); }
          await load(); return;
        }
        saved = probe.view ?? await clientApi.mcpUpsertServer(item) as McpServerView;
        setStatus(`已连接，发现 ${probe.toolsCount} 个工具。`);
      } else {
        saved = await clientApi.mcpUpsertServer(item) as McpServerView;
        setLastProbe(null);
        setStatus('MCP 连接已保存。同步工具后，机器人即可按权限请求使用。');
      }
      resetForm();
      setShowAddForm(false);
      await load();
      setSelectedId(serverIdOf(saved as McpServerView));
    } catch (error) {
      setStatus(error instanceof Error ? error.message : '保存 MCP 连接失败');
    } finally {
      operation.current = false; setBusy(false);
    }
  }, [credentials, lastProbe, argRows, authEnvName, authHeaderName, authMode, command, credentialLabel, credentialSecret, cwd, displayName, envRows, load, oauthAuthorizationServerUrl, oauthClientId, oauthClientSecret, oauthRedirectUrl, oauthScopes, resetForm, showAdvancedSettings, transport, url]);

  const closeForm = () => { resetForm(); setShowAddForm(false); };
  const requestFormClose = useProviderFormGuard({ displayName, transport, url, command, argRows, envRows, cwd,
    authMode, credentialLabel, credentialSecret, authHeaderName, authEnvName, oauthAuthorizationServerUrl,
    oauthClientId, oauthClientSecret, oauthScopes, configJson }, showAddForm, busy, closeForm);

  const runServerAction = useCallback(async (message: string, action: () => Promise<unknown>) => {
    if (operation.current) return;
    operation.current = true; setBusy(true);
    setStatus(`${message}中…`);
    try {
      await action();
      await load();
      setStatus(`${message}完成。`);
    } catch (error) {
      setStatus(error instanceof Error ? error.message : `${message}失败`);
    } finally {
      operation.current = false; setBusy(false);
    }
  }, [load]);

  const handleFinishOAuth = useCallback(async (server: McpServerView) => {
    const code = oauthAuthorizationCode.trim();
    if (!code) {
      setStatus('请先粘贴 OAuth authorization code。');
      return;
    }
    await runServerAction('完成 OAuth 授权', async () => {
      await clientApi.mcpFinishOAuth({ serverId: serverIdOf(server), authorizationCode: code });
      setOauthAuthorizationCode('');
    });
  }, [oauthAuthorizationCode, runServerAction]);

  // 已保存但探测到需认证的服务器：一键将其认证方式提升为 OAuth 2.0。
  // 授权服务器地址留空交后端自动发现；提升后展示“登录授权”按钮，
  // 由用户再点一次完成登录（保留确认步骤）。
  const handlePromoteToOAuth = useCallback(async (server: McpServerView) => {
    if (operation.current) return;
    operation.current = true; setBusy(true);
    setStatus('正在切换为 OAuth 2.0…');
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
      setStatus('已切换为 OAuth 2.0，请点击“登录授权”完成登录。');
    } catch (error) {
      setStatus(error instanceof Error ? error.message : '切换为 OAuth 2.0 失败');
    } finally {
      operation.current = false; setBusy(false);
    }
  }, [load]);

  const handleStartOAuth = useCallback(async (server: McpServerView) => {
    if (operation.current) return;
    operation.current = true; setBusy(true);
    setStatus('正在打开浏览器进行 OAuth 授权，请在浏览器中完成登录…');
    try {
      await clientApi.mcpStartOAuth({ serverId: serverIdOf(server) });
      setOauthAuthorizationCode('');
      await load();
      setStatus('OAuth 授权完成，已刷新连接状态。');
    } catch (error) {
      // 把后端归一化错误码翻译成用户可读提示，避免再退化成“无认证”。
      const raw = error instanceof Error ? error.message : String(error);
      const message = raw.includes('MCP_OAUTH_NOT_CONFIGURED')
        ? '该服务未配置 OAuth 凭据，请先在高级设置中填写授权服务器 / Client 信息。'
        : raw.includes('MCP_OAUTH_UNSUPPORTED_TRANSPORT')
          ? '当前仅支持 HTTP / Streamable HTTP 类型的 MCP 进行 OAuth 登录。'
          : raw.includes('MCP_OAUTH_DISCOVERY_FAILED')
            ? '无法按 MCP 授权规范发现授权服务器（服务端可能未提供元数据或不支持动态注册），请改用手动粘贴 code 方式或联系服务方。'
            : raw.includes('MCP_OAUTH_NO_BROWSER')
              ? '无法打开系统浏览器完成授权。'
              : raw.includes('timed out')
                ? 'OAuth 授权超时，请重试。'
                : raw;
      setManualCode(true);
      setStatus(`OAuth 授权失败：${message}`);
    } finally {
      operation.current = false; setBusy(false);
    }
  }, [load]);

  const refreshAll = useCallback(async () => {
    if (operation.current) return;
    operation.current = true; setBusy(true);
    const targets = servers.filter((server) => server.enabled !== false);
    if (targets.length === 0) {
      try {
        const loaded = await load();
        setStatus(loaded ? '暂无启用的 MCP 连接，已重读列表。' : '列表尚未读到最新内容，请重新读取。');
      } catch (error) {
        setStatus(error instanceof Error ? error.message : '刷新列表失败');
      } finally {
        operation.current = false; setBusy(false);
      }
      return;
    }
    const failures: string[] = [];
    let done = 0;
    for (const server of targets) {
      const name = labelForServer(server);
      setStatus(`刷新 Manifest 中…（${done + 1}/${targets.length}）${name}`);
      try {
        await clientApi.mcpRefreshManifest({ serverId: serverIdOf(server) });
      } catch (error) {
        failures.push(`${name}：${error instanceof Error ? error.message : '刷新失败'}`);
      }
      done += 1;
    }
    try {
      await load();
    } catch (error) {
      failures.push(error instanceof Error ? error.message : '重读列表失败');
    }
    if (failures.length === 0) {
      setStatus(`已刷新全部 ${targets.length} 个连接的 Manifest。`);
    } else if (failures.length === targets.length) {
      setStatus(`刷新失败：${failures.join('；')}`);
    } else {
      setStatus(`已刷新 ${targets.length - failures.length}/${targets.length} 个连接，部分失败：${failures.join('；')}`);
    }
    operation.current = false; setBusy(false);
  }, [load, servers]);

  const handleReadResource = useCallback(async (uri: string) => {
    if (!selected) return;
    if (operation.current) return;
    operation.current = true; setBusy(true);
    setStatus('读取 resource…');
    try {
      const result = await clientApi.mcpReadResource({ serverId: serverIdOf(selected), uri });
      setResourcePreview(JSON.stringify(result, null, 2));
      setStatus('Resource 已读取；该内容不会自动进入 system prompt。');
    } catch (error) {
      setStatus(error instanceof Error ? error.message : '读取 resource 失败');
    } finally {
      operation.current = false; setBusy(false);
    }
  }, [selected]);

  const handleGetPrompt = useCallback(async (name: string) => {
    if (!selected) return;
    if (operation.current) return;
    operation.current = true; setBusy(true);
    setStatus('获取 prompt…');
    try {
      const result = await clientApi.mcpGetPrompt({ serverId: serverIdOf(selected), name, arguments: {} });
      setPromptPreview(JSON.stringify(result, null, 2));
      setStatus('Prompt 已获取；该内容仅作为用户可见管理预览，不会提升为 system 指令。');
    } catch (error) {
      setStatus(error instanceof Error ? error.message : '获取 prompt 失败');
    } finally {
      operation.current = false; setBusy(false);
    }
  }, [selected]);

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
              <h2>MCP 连接</h2>
              <p>连接外部工具与资源。可用范围和每次执行仍由本机授权控制。</p>
            </>
          ) : null}
        </div>
        <div className="mcp-hero__actions">
          <button type="button" className="ui-button" onClick={() => setShowAddForm(true)}>
            添加连接
          </button>
          <button type="button" className="ui-button" onClick={() => void refreshAll()} disabled={busy}>{busy ? '刷新中…' : '刷新列表'}</button>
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
          ariaLabel="添加连接"
          panelClassName="mcp-modal-card"
        >
          {({ requestClose }) => <>
            <header className="mcp-modal-header">
              <div>
                <h3>添加连接</h3>
                <p>连接信息保存在本机，访问密钥由本机凭证库保护。</p>
              </div>
              <button
                type="button"
                className="ui-button is-icon is-compact mcp-modal-close"
                aria-label="关闭"
                onClick={requestClose}
                disabled={busy}
              >
                <PeerIcon name="close" size={12} />
              </button>
            </header>
            <fieldset className="ui-form-fields mcp-modal-body" disabled={busy}>
            <div className="settings-grid settings-grid--two">
            <ChoiceStrip kind="radio" label="连接来源" className="settings-grid__wide" value={pasteJson ? 'json' : transport === 'stdio' ? 'command' : 'address'}
              options={[{value:'address',label:'服务地址'}, {value:'command',label:'本机命令行'}, {value:'json',label:'粘贴配置 JSON'}]}
              onChange={mode => { setPasteJson(mode === 'json'); setTransport(mode === 'address' ? 'streamable_http' : 'stdio'); setShowAdvancedSettings(mode !== 'address'); }} />
            {pasteJson ? <div className="settings-grid__wide"><label>服务配置 JSON<textarea value={configJson} onChange={e => setConfigJson(e.target.value)} /></label>
              <button type="button" className="ui-button" onClick={() => {
                try { const value = readMcpCommandConfig(configJson); setCommand(value.command); setCwd(value.cwd);
                  setArgRows(value.args); setEnvRows(Object.entries(value.env).map(([key, value]) => ({key,value})));
                  if (value.name) setDisplayName(value.name); setPasteJson(false); setStatus('请核对本机命令后保存。');
                } catch { setStatus('配置暂时无法读取，请检查 JSON 格式及启动命令。'); }
              }}>读取配置</button></div> : <>
            <label>
              名称
              <input className="ui-input" value={displayName} onChange={(event) => setDisplayName(event.target.value)} placeholder="filesystem / sentry / internal-tools" />
            </label>
            {transport !== 'stdio' ? (
              <label>
                服务地址
                <input ref={urlInput} className="ui-input" value={url} onChange={(event) => setUrl(event.target.value)} placeholder="https://mcp.example.com/mcp" />
              </label>
            ) : null}
            {transport !== 'stdio' && <div className="settings-grid__wide mcp-field">
              {lastProbe && <button type="button" className="ui-button" onClick={() => urlInput.current?.focus()}>修改地址</button>}
              <button
                type="button"
                className="mcp-row__add"
                onClick={() => setShowAdvancedSettings((value) => !value)}
              >
                {showAdvancedSettings ? '收起高级连接' : '展开高级连接'}
              </button>
              <small>默认使用 Streamable HTTP；保存时会自动检测连接与认证状态。</small>
            </div>}
            {showAdvancedSettings ? (
            <>
            {transport !== 'stdio' ? <ChoiceStrip kind="radio" value={transport} label="服务协议"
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
                        aria-label="删除参数"
                        onClick={() => removeArgRow(index)}
                      >
                        <PeerIcon name="close" size={12} />
                      </button>
                    </div>
                  ))}
                  <button type="button" className="ui-button mcp-row__add" onClick={addArgRow}>
                    + 添加参数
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
                        aria-label="删除环境变量"
                        onClick={() => removeEnvRow(index)}
                      >
                        <PeerIcon name="close" size={12} />
                      </button>
                    </div>
                  ))}
                  <button type="button" className="ui-button mcp-row__add" onClick={addEnvRow}>
                    + 添加环境变量
                  </button>
                </div>
                <label className="settings-grid__wide">
                  Working directory
                  <input className="ui-input" value={cwd} onChange={(event) => setCwd(event.target.value)} placeholder="~/code（可选）" />
                </label>
              </>
            }
            <label>
              认证方式
              <Dropdown
                value={authMode}
                options={authModeOptions}
                onChange={(value) => setAuthMode(value as McpAuthMode)}
                ariaLabel="认证方式"
              />
            </label>
            {authMode !== 'none' ? (
              <>
                <label>
                  凭证标签
                  <input className="ui-input" value={credentialLabel} onChange={(event) => setCredentialLabel(event.target.value)} placeholder="prod token / staging key" />
                </label>
                {authMode === 'oauth2' ? (
                  <>
                    <label className="settings-grid__wide">
                      Authorization Server URL（可选）
                      <input className="ui-input" value={oauthAuthorizationServerUrl} onChange={(event) => setOauthAuthorizationServerUrl(event.target.value)} placeholder="通常留空自动发现，仅自动发现失败时手动填" />
                    </label>
                    <label>
                      Client ID
                      <input className="ui-input" value={oauthClientId} onChange={(event) => setOauthClientId(event.target.value)} placeholder="可选；留空则尝试动态注册" />
                    </label>
                    <label>
                      Client Secret
                      <input className="ui-input" value={oauthClientSecret} onChange={(event) => setOauthClientSecret(event.target.value)} type="password" placeholder="可选；不会保存到 renderer" />
                    </label>
                    <label>
                      Scopes
                      <input className="ui-input" value={oauthScopes} onChange={(event) => setOauthScopes(event.target.value)} placeholder="以空格或逗号分隔" />
                    </label>
                    <label className="settings-grid__wide">
                      回调地址（应用固定，如认证服务器要求登记请复制加白名单）
                      <div className="settings-readonly-field">
                        <input className="ui-input" value={oauthRedirectUrl} readOnly onFocus={(event) => event.currentTarget.select()} />
                        <button
                          type="button"
                          className="ui-button is-compact"
                          onClick={async () => {
                            try {
                              if (!navigator.clipboard) throw Error('clipboard unavailable');
                              await navigator.clipboard.writeText(oauthRedirectUrl); setStatus('已复制回调地址。');
                            } catch { setStatus('复制未完成，可选中上方回调地址手动复制。'); }
                          }}
                        >
                          复制
                        </button>
                      </div>
                    </label>
                  </>
                ) : (
                  <>
                    <label>
                      Secret
                      <input className="ui-input" value={credentialSecret} onChange={(event) => setCredentialSecret(event.target.value)} type="password" placeholder="不会保存到 renderer" />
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
            <p className="settings-muted">保存后检查连接与认证状态；访问密钥由本机凭证库保护。</p>
            </fieldset>
            <div className="mcp-modal-footer">
              {status ? <p className="ui-form-feedback" role="status">{status}</p> : null}
              <button type="button" className="ui-button mcp-modal-cancel" onClick={requestClose} disabled={busy}>取消</button>
              <button type="button" className="ui-button mcp-modal-confirm" onClick={() => void handleSave()} disabled={busy || !canSave}>{showAdvancedSettings ? '保存连接' : '连接'}</button>
            </div>
          </>}
        </Overlay>
      ) : null}

      <div className="mcp-grid-wrap">
        {reader.loaded && servers.length === 0 ? (
          <div className="mcp-empty-state">
            <strong>还没有 MCP 连接</strong>
            <p>添加一个服务，查看机器人可以使用的工具。</p>
          </div>
        ) : (
          <div className="skill-grid mcp-card-grid">
            {servers.map((server) => {
              const id = serverIdOf(server);
              const failed = server.enabled !== false && (server.health?.status === 'failed' || Boolean(server.lastError));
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
                        {failed ? <span className="mcp-card-badge">连接未就绪</span> : null}
                        <Switch
                          checked={server.enabled !== false}
                          disabled={busy}
                          aria-label={`${labelForServer(server)} ${server.enabled !== false ? '已启用' : '已停用'}`}
                          onClick={(event) => event.stopPropagation()}
                          onCheckedChange={(enabled) => { void runServerAction(enabled ? '启用连接' : '禁用连接', () => clientApi.mcpSetEnabled({ serverId: serverIdOf(server), enabled })); }}
                        />
                      </span>
                    </div>
                    <span className="skill-card-desc">{endpointForServer(server)}</span>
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
          ariaLabel={`MCP 详情：${labelForServer(selected)}`}
          panelClassName="mcp-drawer"
        >
          <div className="mcp-drawer-body">
            <div className="mcp-server-detail">
              <header className="mcp-detail-header">
                <div>
                  <h3>{labelForServer(selected)}</h3>
                  <p><span className={`mcp-health mcp-health--${selected.enabled === false ? 'disabled' : selected.health?.status}`}>
                    {selected.enabled === false ? '已停用' : selected.health?.status === 'ok' ? '已连接' : selected.health?.status === 'failed' ? '连接失败' : '需验证'}
                  </span> · {selected.manifestUpdatedAt ? `最近同步 ${formatDateTime(selected.manifestUpdatedAt)}` : '尚未同步'}</p>
                  <small>{roster.value ? `${roster.value.filter(bot => selected.enabled !== false && selected.health?.status === 'ok' && selected.policy?.trusted !== false
                    && resolveBotMcpEnabled(bot.profile.capabilityPolicy, String(serverIdOf(selected)), true)).length} 个机器人可用` : '机器人范围暂未读到'}</small>
                </div>
                <div className="mcp-service-actions">
                <button type="button" className="ui-button" disabled={busy} onClick={() => void runServerAction('同步工具', () => clientApi.mcpRefreshManifest({ serverId: serverIdOf(selected) }))}>同步工具</button>
                <button type="button" className="ui-button" onClick={() => setEditing(true)}>编辑连接</button>
                <OverflowMenu zh label="更多连接操作" items={[{key:'remove',label:'移除连接',danger:true,disabled:busy,onSelect:async () => {
                  if (await confirm({title:'移除连接', message:`移除「${labelForServer(selected)}」后，机器人将无法使用此服务的工具。`, confirmText:'移除连接',tone:'danger'})) {
                    await runServerAction('移除连接', () => clientApi.mcpUninstall({serverId: serverIdOf(selected)}));
                  }
                }}]} /></div>
              </header>

              {(selected.auth?.mode === 'oauth2' || selectedNeedsAuth) && <div className="settings-actions settings-actions--wrap mcp-detail-actions">
                {selected.auth?.mode === 'oauth2' ? (
                  <button type="button" className="ui-button" disabled={busy} onClick={() => void handleStartOAuth(selected)}>
                    {selected.auth?.oauth?.tokenStatus === 'available' ? '重新认证' : '登录授权'}
                  </button>
                ) : selectedNeedsAuth ? (
                  <button type="button" className="ui-button" disabled={busy} onClick={() => void handlePromoteToOAuth(selected)}>进行身份验证</button>
                ) : null}
              </div>}

              {selected.auth?.mode === 'oauth2' ? (
                <div className="settings-inline-form mcp-oauth-finish"><button type="button" aria-expanded={manualCode} onClick={() => setManualCode(!manualCode)}>手动粘贴授权码</button>
                  {manualCode && <>
                  <p className="settings-help">推荐直接点击上方“{selected.auth?.oauth?.tokenStatus === 'available' ? '重新认证' : '登录授权'}”：会自动打开浏览器并完成回调换取 token，无需手动粘贴。access token 只会写入 main 进程凭证库。</p>
                  <label>
                    手动粘贴 authorization code（备用）
                    <input className="ui-input" value={oauthAuthorizationCode} onChange={(event) => setOauthAuthorizationCode(event.target.value)} placeholder="若自动回调不可用，浏览器授权后粘贴 code" />
                  </label>
                  <button type="button" className="ui-button" disabled={busy || !oauthAuthorizationCode.trim()} onClick={() => void handleFinishOAuth(selected)}>完成 OAuth 授权</button></>}
                </div>
              ) : null}

              {status && <p role="status" className="settings-muted">{status}</p>}
              <section className="mcp-manifest-section">
                <header className="mcp-section-header">
                  <div>
                    <h3>可见工具</h3>
                    <p>开启后机器人才会看到并请求使用对应工具。</p>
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
                            <p>{tool.description || tool.toolDesc || '服务尚未提供工具说明。'}</p>
                          </div>
                          <div className="mcp-toggle">

                            <Switch
                              checked={tool.visible !== false}
                              disabled={busy}
                              aria-label={`允许机器人看到 ${toolName}`}
                              onCheckedChange={(visible) => void runServerAction('更新工具可见性', () => clientApi.mcpSetToolVisibility({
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
                ) : <p className="settings-empty">尚未发现工具，可尝试同步。</p>}
              </section>

              <details><summary><PeerIcon name="chevronRight" size={14} />技术诊断</summary>
                <button type="button" className="ui-button" disabled={busy} onClick={() => void runServerAction(selected.enabled === false ? '启用连接' : '禁用连接', () => clientApi.mcpSetEnabled({ serverId: serverIdOf(selected), enabled: selected.enabled === false }))}>{selected.enabled === false ? '启用' : '禁用'}</button>
              <p>{endpointForServer(selected)}</p>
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
                      ? authLabel(selected.auth)
                      : selectedNeedsAuth
                        ? '需要认证（请配置 OAuth）'
                        : authLabel(selected.auth)}
                  </dd>
                </div>
                <div>
                  <dt>Manifest</dt>
                  <dd>{formatDateTime(selected.manifestUpdatedAt)}</dd>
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
                        <h3>凭证</h3>
                        <p>该连接绑定的凭证，只显示非密元数据。</p>
                      </div>
                    </header>
                    <ul className="mcp-credential-list">
                      {bound.map((credential) => (
                        <li key={credential.credentialRef} className="mcp-credential-item">
                          <span className="mcp-credential-meta">
                            <strong>{credential.label || credential.credentialRef}</strong>
                            <small>{credential.kind || credential.authMode || 'secret'}{credential.lastFour ? ` · ••••${credential.lastFour}` : ''}{credential.oauth ? ` · ${credential.oauth.tokenStatus === 'available' ? 'OAuth 已登录' : 'OAuth 未登录'}` : ''}</small>
                          </span>
                          <button
                            type="button"
                            className="mcp-credential-delete"
                            disabled={busy}
                            title="删除该凭证"
                            onClick={() => { void handleDeleteCredential(credential.credentialRef, credential.label); }}
                          >
                            删除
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
                      <p>读取结果只作为用户可见预览。</p>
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
                  ) : <p className="settings-empty">尚未发现 resources。</p>}
                  {resourcePreview ? <pre className="mcp-preview">{resourcePreview}</pre> : null}
                </section>

                <section className="mcp-manifest-section">
                  <header className="mcp-section-header">
                    <div>
                      <h3>Prompts</h3>
                      <p>不会自动提升为 system 指令。</p>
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
                  ) : <p className="settings-empty">尚未发现 prompts。</p>}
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
