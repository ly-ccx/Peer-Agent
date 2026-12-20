import { emptyForm, descriptorFor, isAdvancedFieldError, parseCustomHeaders, FALLBACK_CHANNELS, type FormState } from './modelConnectionDraft';
import { ConnectionCustomHeadersField } from './ConnectionCustomHeadersField';
import { ManualModelConnection } from './ManualModelConnection';
import './settings-section-header.css';
import '../../styles/llm-settings.css';
import { useFallbackVisionSetting } from '../hooks/useFallbackVisionSetting';
import { useProviderCollection } from '../hooks/useProviderCollection';
import { useProviderFormGuard } from '../hooks/useProviderFormGuard';
import { FormFeedback } from '../../ui/forms/FormFeedback';
import { useGuardedNavigation } from '../../ui/forms/UnsavedChanges';
import type { I18nRuntime } from '@peer-agent/i18n';
import type {
  LlmAuthMethod,
  LlmChannelDescriptor,
  LlmServiceTemplateDescriptor,
  LlmModelInfo,
  LlmModelListResult,
  LlmProviderConfigView,
  LlmProviderTestResult,
  LlmProviderType,
  LlmWireProtocol,
} from '@peer-agent/protocol';
import { useCallback, useEffect, useId, useMemo, useRef, useState } from 'react';
import { clientApi } from '../../clientApi';
import { PeerIcon } from '../../ui/icons';
import { groupProviderModels, type SelectionProviderGroup } from '../../ui/model-picker/modelSelection';
import { FallbackVisionSetting } from './FallbackVisionSetting';
import './provider-settings.css';
import { ConfiguredModelRow } from './ConfiguredModelRow';
import { useConfirm } from './ConfirmProvider';
import { LlmBrandIcon } from './LlmBrandIcon';
import { Dropdown } from './Dropdown';
import { ModelCatalogDialog } from './ModelCatalogDialog';
import { ModelSettingsDialog } from './ModelSettingsDialog';
import { Overlay } from './Overlay';
import { connectionRepairField } from './llmConnectionStatus';
import {
  buildModelImportPatches,
  calculateModelSelectionChanges,
  formatReasoningEffortMap,
  metadataSourceFromList,
  modelMetadataPatch,
} from './llmModelConfiguration';
import {
  shouldOpenOAuthModelCatalog,
  subscriptionLoginLabel,
} from './llmSubscriptionAuth';
import { isOAuthMethod } from './llmSubscriptionQuota';
import { useChannelSpendBudgets } from '../hooks/useChannelSpendBudgets';
import { OverflowMenu } from './OverflowMenu';
import { accountUsageViewIdentity } from './accountUsageIdentity';
import { ModelConnectionFeedback } from './ModelConnectionFeedback';
import { ProviderDirectory, providerGroups, providerOAuthStatus } from './ProviderDirectory';
import { ProviderUsagePanel, useProviderUsage } from './ProviderUsagePanel';
import { selectionNavigation } from './selectionNavigation';
import { isImeKey } from '../../chat/state/compositionGuard';

interface PendingProviderDraft extends Record<string, unknown> {
  readonly channelId: string;
  readonly wireOverride?: string;
  readonly baseUrl: string;
  readonly apiKey: string;
  readonly customHeaders?: Record<string, string>;
  readonly name: string;
  readonly authMethod: LlmAuthMethod;
}

function oauthLabel(method: LlmAuthMethod, locale: string): string {
  const zh = locale === 'zh-CN';
  if (method === 'oauth_chatgpt') return zh ? 'ChatGPT 订阅登录' : 'ChatGPT Subscription';
  if (method === 'oauth_grok') return zh ? 'Grok 官方登录' : 'Grok Official';
  return 'API Key';
}

function wireLabel(wire: string | undefined, locale: string): string {
  const zh = locale === 'zh-CN';
  switch (wire) {
    case 'openai-chat':
      return zh ? 'Chat Completions' : 'Chat Completions';
    case 'openai-responses':
      return zh ? 'Responses API' : 'Responses API';
    case 'anthropic-messages':
      return zh ? 'Messages API' : 'Messages API';
    case 'gemini':
      return zh ? 'Gemini GenerateContent' : 'Gemini GenerateContent';
    default:
      return wire || (zh ? '未解析' : 'Unresolved');
  }
}

function formatCustomHeaders(headers: Readonly<Record<string, string>> | undefined): string {
  return Object.entries(headers || {}).map(([key, value]) => `${key}: ${value}`).join('\n');
}

function validateForm(
  form: FormState,
  selectedChannel: LlmChannelDescriptor,
  existingApiKeyConfigured = false,
): string | null {
  if (!selectedChannel.id) return 'unknown_channel';
  if (isOAuthMethod(form.authMethod)) {
    if (!selectedChannel.authMethods?.[form.authMethod]) return 'unsupported_auth_method';
    return null;
  }
  if (!form.baseUrl.trim()) return 'base_url_required';
  if (!existingApiKeyConfigured && !form.apiKey.trim()) return 'api_key_required';
  try {
    parseCustomHeaders(form.customHeadersText);
  } catch (err: unknown) {
    return err instanceof Error ? err.message : 'custom_header_invalid_line';
  }
  return null;
}

// 把后端连通性测试的错误码映射为可读文案；未知码原样透传(便于排障)。
function friendlyTestError(error: string | undefined, locale: string): string {
  const zh = locale === 'zh-CN';
  if (error?.startsWith('custom_header_protected:')) {
    const name = error.slice('custom_header_protected:'.length);
    return zh
      ? `${name} 这项请求头由连接设置管理，无法在这里覆盖`
      : `${name} is managed by channel auth and cannot be set as a custom header`;
  }
  if (error?.startsWith('oauth_port_in_use:')) {
    const port = error.slice('oauth_port_in_use:'.length);
    return zh
      ? `本地登录回调端口 ${port} 被占用，请关闭可能占用该端口的程序（或上一次未完成的登录窗口）后重试`
      : `Local login callback port ${port} is in use. Close the program occupying it (or a leftover login window) and try again`;
  }
  switch (error) {
    case 'oauth_not_logged_in':
      return zh ? '未登录，请先完成 OAuth 登录' : 'Not logged in — please complete OAuth login';
    case 'oauth_session_expired':
      return zh ? '登录已过期，请重新登录' : 'Session expired — please re-login';
    case 'unsupported_auth_method':
      return zh ? '这项服务不支持所选的验证方式' : 'This channel does not support the selected auth method';
    default:
      return error || (zh ? '测试失败' : 'Test failed');
  }
}


const ACCESS_CATEGORY_ORDER = [
  'oauth',
  'official_api',
  'cloud',
  'third_party',
  'local',
  'custom_compatible',
  'recommended',
] as const;

function accessCategoryLabel(category: string, zh: boolean): string {
  switch (category) {
    case 'oauth':
      return zh ? '授权登录' : 'Sign-in';
    case 'official_api':
      return zh ? '官方 API（直连）' : 'Official API';
    case 'cloud':
      return zh ? '云平台' : 'Cloud platforms';
    case 'third_party':
      return zh ? '第三方与套餐' : 'Third-party & plans';
    case 'local':
      return zh ? '本地服务' : 'Local services';
    case 'custom_compatible':
      return zh ? '自定义兼容' : 'Custom compatible';
    case 'recommended':
      return zh ? '推荐' : 'Recommended';
    default:
      return category;
  }
}

function supportTierLabel(tier: string, zh: boolean): string {
  switch (tier) {
    case 'native':
      return zh ? '原生适配' : 'Native';
    case 'verified':
      return zh ? '验证兼容' : 'Verified';
    case 'custom':
      return zh ? '自定义兼容' : 'Custom';
    case 'experimental':
      return zh ? '实验性' : 'Experimental';
    default:
      return tier;
  }
}

const providerTabs = ['models', 'usage', 'connection'] as const;
type ProviderTab = (typeof providerTabs)[number];

function testIdentity(provider: LlmProviderConfigView) {
  return JSON.stringify([accountUsageViewIdentity(provider), provider.model, provider.resolvedWire, provider.configVersion, provider.customHeaders]);
}

export function LlmSettingsPanel({
  i18n,
  onBack,
}: {
  readonly i18n: I18nRuntime;
  readonly onBack?: () => void;
}) {
  const confirm = useConfirm();
  const { providers, refresh, loading: providersLoading, error: providersError } = useProviderCollection();
  const zh = i18n.locale === 'zh-CN';
  const tabId = useId();
  const [selectedGroupId, setSelectedGroupId] = useState<string | null>(null);
  const [tab, setTab] = useState<ProviderTab>('models');
  const groups = useMemo(() => providerGroups(providers), [providers]);
  const group = groups.find(item => item.groupId === selectedGroupId) ?? groups[0];
  const head = group?.head;
  const navigate = useGuardedNavigation();
  const fallbackVision = useFallbackVisionSetting();
  const fallbackVisionProviderId = fallbackVision.draft, fallbackVisionSaving = !fallbackVision.loaded || fallbackVision.saving;
  const [channels, setChannels] = useState<readonly LlmChannelDescriptor[]>(FALLBACK_CHANNELS);
  const [serviceTemplates, setServiceTemplates] = useState<readonly LlmServiceTemplateDescriptor[]>([]);
  const [catalogOpen, setCatalogOpen] = useState(false);
  const [catalogQuery, setCatalogQuery] = useState('');
  const [editingId, setEditingId] = useState<string | null>(null);
  const [manual, setManual] = useState<LlmProviderConfigView | 'new' | null>(null);
  const [showForm, setShowForm] = useState(false);
  const [addTemplate, setAddTemplate] = useState<LlmServiceTemplateDescriptor>();
  const [showAdvancedFields, setShowAdvancedFields] = useState(false);
  const [form, setForm] = useState<FormState>(emptyForm());
  const [saving, setSaving] = useState(false);
  const saveLock = useRef(false);
  const [formError, setFormError] = useState<string | null>(null);
  const [testResults, setTestResults] = useState<Record<string, { identity: string; result: LlmProviderTestResult }>>({});
  const getTestResult = (model: LlmProviderConfigView) => {
    const observation = testResults[model.id];
    return observation?.identity === testIdentity(model) ? observation.result : undefined;
  };
  const channelBudgets = useChannelSpendBudgets(providers);
  const usage = useProviderUsage(providers, tab === 'usage' ? head : undefined);
  const [testingId, setTestingId] = useState<string | null>(null);
  const testLock = useRef(false);
  const [actionError, setActionError] = useState<{ groupId: string; message: string } | null>(null);
  const [savedFormRevision, setSavedFormRevision] = useState(0);
  const [connectionSaved, setConnectionSaved] = useState(false);
  const repairInputRef = useRef<HTMLDivElement>(null);
  const [oauthBusyId, setOauthBusyId] = useState<string | null>(null);
  const [oauthPending, setOauthPending] = useState<{
    verificationUrl: string;
    userCode: string;
    expiresAt: string;
  } | null>(null);
  const [duplicatingId, setDuplicatingId] = useState<string | null>(null);
  const [removingGroupId, setRemovingGroupId] = useState<string | null>(null);
  // 远程模型目录只作为候选，不直接替换已配置模型。
  const [catalogTargetId, setCatalogTargetId] = useState<string | null>(null);
  const [pendingProviderDraft, setPendingProviderDraft] = useState<PendingProviderDraft | null>(null);
  const [catalogResult, setCatalogResult] = useState<LlmModelListResult>({ success: true, models: [] });
  const [catalogLoading, setCatalogLoading] = useState(false);
  const [repairField, setRepairField] = useState<ReturnType<typeof connectionRepairField>>();
  const [modelSettingsId, setModelSettingsId] = useState<string | null>(null);
  const clearTestResult = useCallback((id: string) => {
    setTestResults((prev) => {
      if (!prev[id]) return prev;
      const next = { ...prev };
      delete next[id];
      return next;
    });
  }, []);

  // 与底部模型选择器一致：一级 provider（groupId），二级 vision 模型；未配 Key 的模型置灰。
  const fallbackVisionMenuGroups: readonly SelectionProviderGroup[] = useMemo(() => [
    { id: '__none__', label: i18n.locale.startsWith('zh') ? '不使用' : 'None', disabled: false,
      models: [{ id: '__none__', label: i18n.t('settings.fallbackVision.none'), disabled: false,
        supportsVision: false, authMethod: '', supportsReasoning: false }] },
    ...groupProviderModels(providers.filter(provider => provider.supportsVision), i18n.locale.startsWith('zh')),
  ], [providers, i18n]);


  useEffect(() => clientApi.onLlmOAuthPending((pending) => {
    setOauthPending(pending);
  }), []);

  useEffect(() => clientApi.onLlmOAuthAuthorized(() => {
    setOauthPending(null);
  }), []);

  // 后台静默刷新真正更新凭证后，增量刷新渠道列表（不阻塞首屏）。
  useEffect(() => clientApi.onLlmOAuthRefreshed(() => {
    void refresh();
  }), [refresh]);

  useEffect(() => {
    let cancelled = false;
    void clientApi.llmListChannels()
      .then((list) => {
        if (!cancelled && list.length) setChannels(list);
      })
      .catch(() => {});
    void (clientApi as { llmListServiceTemplates?: () => Promise<readonly LlmServiceTemplateDescriptor[]> })
      .llmListServiceTemplates?.()
      .then((list) => {
        if (!cancelled && Array.isArray(list) && list.length) setServiceTemplates(list);
      })
      .catch(() => {});
    return () => { cancelled = true; };
  }, []);

  // 显式读取远程模型目录。目录结果只用于导入，不会自动替换或删除已配置模型。
  const catalogGeneration = useRef(0);
  const loadCatalog = useCallback(async (id: string, force = false) => {
    const generation = ++catalogGeneration.current;
    setCatalogLoading(true);
    setCatalogResult({ success: true, models: [] });
    try {
      const next = await clientApi.llmListModels({ id, force });
      if (generation === catalogGeneration.current) setCatalogResult(next);
    } catch (error: unknown) {
      if (generation === catalogGeneration.current) setCatalogResult({ success: false, models: [], error: error instanceof Error ? error.message : 'models_list_failed' });
    } finally {
      if (generation === catalogGeneration.current) setCatalogLoading(false);
    }
  }, []);

  const loadPendingCatalog = useCallback(async (draft: PendingProviderDraft) => {
    ++catalogGeneration.current;
    setCatalogLoading(true);
    setCatalogResult({ success: true, models: [] });
    try {
      setCatalogResult(await clientApi.llmFetchModels({
        channelId: draft.channelId,
        wireOverride: draft.wireOverride,
        authMethod: draft.authMethod,
        baseUrl: draft.baseUrl,
        apiKey: draft.apiKey,
        customHeaders: draft.customHeaders,
      }));
    } catch (error: unknown) {
      setCatalogResult({ success: false, models: [], error: error instanceof Error ? error.message : 'models_list_failed' });
    } finally {
      setCatalogLoading(false);
    }
  }, []);

  const resolveCatalogTarget = (targetKey: string | null) => {
    if (!targetKey) return undefined;
    return providers.find((provider) => (provider.groupId ?? provider.id) === targetKey || provider.id === targetKey);
  };

  const openCatalog = (headId: string, groupId?: string) => {
    setPendingProviderDraft(null);
    setCatalogTargetId(groupId ?? headId);
    void loadCatalog(headId);
  };

  const openAdd = () => navigate(() => { closeProviderForm(); setTab('models'); setCatalogQuery(''); setCatalogOpen(true); });
  const closeCatalog = () => setCatalogOpen(false);

  const focusConnectedGroup = (groupId: string) => {
    setSelectedGroupId(groupId);
    setTab('models');
  };

  const openAddFromTemplate = (template: LlmServiceTemplateDescriptor) => {
    setEditingId(null);

    // 保持服务目录在背景；仅打开配置 Modal，并锁定模板的渠道与鉴权。
    setAddTemplate(template);
    setShowAdvancedFields(false);
    const channel = descriptorFor(template.channelId, channels);
    const next = emptyForm(channels, template.channelId);
    setForm({
      ...next,
      provider: template.legacyProvider,
      channelId: template.channelId,
      authMethod: template.authMethod,
      wireOverride: '',
      baseUrl: template.defaults.baseUrl || channel.defaults.baseUrl,
      model: template.defaults.model || channel.defaults.model,
      name: template.title,
      supportsVision: channel.capabilities?.vision ?? false,
      supportsReasoning: channel.capabilities?.reasoning?.supported ?? false,
      supportsPromptCaching: channel.capabilities?.promptCache ?? true,
      reasoningParamStyle: channel.capabilities?.reasoning?.paramStyle ?? '',
    });
    setShowForm(true);
  };

  const openEdit = (p: LlmProviderConfigView, field?: ReturnType<typeof connectionRepairField>) => {
    setRepairField(field);
    setEditingId(p.id);
    setFormError(null);
    setConnectionSaved(false);
    setSelectedGroupId(p.groupId ?? p.id);
    setTab('connection');
    setSavedFormRevision(value => value + 1);
    setAddTemplate(undefined);
    setShowAdvancedFields(false);
    const channel = descriptorFor(p.channelId || (p.provider === 'anthropic' ? 'anthropic' : 'openai-compatible'), channels);
    setForm({
      provider: p.provider,
      channelId: p.channelId || channel.id,
      wireOverride: p.wireOverride ?? '',
      reasoningParamStyle: p.reasoningParamStyle ?? channel.capabilities?.reasoning?.paramStyle ?? '',
      reasoningEffortMapText: formatReasoningEffortMap(p.reasoningEffortMap),
      customHeadersText: formatCustomHeaders(p.customHeaders),
      // 保留历史订阅登录态，编辑时只改显示名称等连接元数据，
      // 不要强制降级成 api_key，否则会出现 Base URL / API Key 误校验。
      authMethod: p.authMethod ?? 'api_key',
      name: p.name,
      baseUrl: p.baseUrl,
      model: p.model,
      apiKey: '',
      contextWindow: p.contextWindow ? String(p.contextWindow) : '',
      maxOutputTokens: p.maxOutputTokens ? String(p.maxOutputTokens) : '',
      inputPrice: p.inputPrice != null ? String(p.inputPrice) : '',
      outputPrice: p.outputPrice != null ? String(p.outputPrice) : '',
      cacheWritePrice: p.cacheWritePrice != null ? String(p.cacheWritePrice) : '',
      cacheReadPrice: p.cacheReadPrice != null ? String(p.cacheReadPrice) : '',
      supportsVision: p.supportsVision ?? false,
      supportsReasoning: p.supportsReasoning ?? false,
      supportsPromptCaching: p.supportsPromptCaching ?? true,
    });
  };

  const closeProviderForm = () => {
    setShowForm(false); setEditingId(null); setRepairField(undefined); setFormError(null);
    setAddTemplate(undefined); setShowAdvancedFields(false);
    setForm(emptyForm(channels));
  };
  const inlineFormOpen = tab === 'connection' && !!group?.models.some(model => model.id === editingId);
  const guardProviderClose = useProviderFormGuard(form, showForm || inlineFormOpen,
    saving || Boolean(oauthBusyId), closeProviderForm, undefined, savedFormRevision);
  const selectTab = (next: ProviderTab) => {
    if (next === tab || !head) return;
    navigate(() => {
      closeProviderForm();
      if (next === 'connection') openEdit(head);
      else setTab(next);
    });
  };
  const selectGroup = (id: string) => {
    if (id === group?.groupId) return;
    navigate(() => { closeProviderForm(); focusConnectedGroup(id); });
  };
  useEffect(() => {
    if (!inlineFormOpen || (repairField !== 'baseUrl' && repairField !== 'apiKey')) return;
    repairInputRef.current?.querySelector<HTMLElement>('[data-overlay-autofocus="true"]')?.focus({ preventScroll: true });
  }, [inlineFormOpen, repairField]);

  // 报错指向折叠在「高级设置」里的字段时先展开，否则用户看不到该改哪里。
  const showFormError = (message: string) => {
    setFormError(message);
    if (collapseOfficialAdvanced && isAdvancedFieldError(message)) setShowAdvancedFields(true);
  };

  const handleSave = async () => {
    if (saveLock.current) return;
    saveLock.current = true; setSaving(true);
    setFormError(null);
    setConnectionSaved(false);
    try {
      const customHeaders = parseCustomHeaders(form.customHeadersText);
      if (editingId) {
        const edited = providers.find((provider) => provider.id === editingId);
        const groupId = edited?.groupId ?? editingId;
        const groupModels = providers.filter((provider) => (provider.groupId ?? provider.id) === groupId);
        const connectionPatch: Record<string, unknown> = {
          provider: form.provider,
          channelId: form.channelId,
          wireOverride: form.wireOverride || '',
          customHeaders: customHeaders ?? {},
          authMethod: form.authMethod,
          name: form.name,
          baseUrl: form.baseUrl,
        };
        for (const [index, model] of groupModels.entries()) {
          await clientApi.llmUpdateProvider({
            id: model.id,
            ...connectionPatch,
            ...(index === 0 && form.apiKey ? { apiKey: form.apiKey } : {}),
          });
          clearTestResult(model.id);
        }
      } else {
        const draft = {
          provider: form.provider,
          channelId: form.channelId,
          wireOverride: form.wireOverride || undefined,
          customHeaders,
          authMethod: form.authMethod,
          name: form.name || (form.authMethod === 'oauth_grok'
                ? 'Grok 官方'
                : form.authMethod === 'oauth_chatgpt'
                  ? 'ChatGPT 订阅'
                  : selectedChannel?.label || form.provider),
          baseUrl: form.baseUrl,
          apiKey: form.apiKey,
        } as PendingProviderDraft;
        if (isOAuthMethod(form.authMethod)) {
          // 订阅链路必须先登录、成功后才落盘；失败或取消不留空记录。
          await handleOAuthLogin({ draft });
          return;
        } else {
          setPendingProviderDraft(draft);
          setCatalogTargetId(null);
          setShowForm(false);
          await loadPendingCatalog(draft);
          return;
        }
      }
      const latest = await refresh();
      const saved = latest.find(provider => provider.id === editingId);
      setForm(previous => ({ ...previous, name: saved?.name ?? previous.name, apiKey: '' }));
      setRepairField(undefined);
      setSavedFormRevision(value => value + 1);
      setConnectionSaved(true);
    } catch (err: unknown) {
      if (editingId) await refresh();
      showFormError(err instanceof Error ? err.message : 'Save failed');
    } finally {
      saveLock.current = false; setSaving(false);
    }
  };

  const handleDelete = async (id: string) => {
    setActionError(null);
    try {
      await clientApi.llmRemoveProvider({ id });
      if (modelSettingsId === id) setModelSettingsId(null);
      await refresh();
    } catch {
      setActionError({ groupId: group?.groupId ?? id, message: zh ? '未能删除模型，请重试。' : 'Could not delete the model. Try again.' });
    }
  };

  // B-2 删除整个 provider 组(该 provider 及其下全部模型)。
  const handleRemoveGroup = async (groupId: string, groupLabel?: string) => {
    const zh = i18n.locale === 'zh-CN';
    const label = (groupLabel || groupId).trim() || groupId;
    const ok = await confirm({
      title: zh ? '删除渠道' : 'Remove provider',
      message: zh
        ? `确认删除渠道「${label}」及其全部模型？此操作不可撤销。`
        : `Delete provider “${label}” and all its models? This cannot be undone.`,
      confirmText: zh ? '删除' : 'Delete',
      cancelText: zh ? '取消' : 'Cancel',
      tone: 'danger',
    });
    if (!ok) return;

    setRemovingGroupId(groupId);
    setActionError(null);
    try {
      await clientApi.llmRemoveGroup({ groupId });
      closeProviderForm();
      setTab('models');
      await refresh();
    } catch (error) {
      setActionError({ groupId, message: friendlyTestError(String(error), i18n.locale) });
    } finally {
      setRemovingGroupId(null);
    }
  };

  // 同渠道复制一条模型：立刻落库，刷新后打开新副本的设置弹窗。
  const handleDuplicateModel = async (id: string) => {
    setDuplicatingId(id);
    setActionError(null);
    const sourceGroup = providers.find(provider => provider.id === id)?.groupId ?? id;
    try {
      const beforeIds = new Set(providers.map((p) => p.id));
      await clientApi.llmDuplicateModel({ id });
      const latest = await refresh();
      const created = latest.find(provider => provider.groupId === sourceGroup && !beforeIds.has(provider.id));
      if (created) setModelSettingsId(created.id);
    } catch (err: unknown) {
      setActionError({ groupId: sourceGroup, message: err instanceof Error ? err.message : 'Duplicate failed' });
    } finally {
      setDuplicatingId(null);
    }
  };

  const handleSetDefault = async (id: string) => {
    setActionError(null);
    try {
      await clientApi.llmSetDefault({ id });
      await refresh();
    } catch {
      setActionError({ groupId: group?.groupId ?? id, message: zh ? '未能设置默认模型，请重试。' : 'Could not set the default model. Try again.' });
    }
  };

  const handleImportModels = async (
    models: readonly LlmModelInfo[],
    sourceOverride?: Parameters<typeof buildModelImportPatches>[1],
  ): Promise<readonly LlmProviderConfigView[]> => {
    if (models.length === 0) return [];
    const source = sourceOverride ?? metadataSourceFromList(catalogResult);
    const patches = buildModelImportPatches(models, source);
    if (patches.length === 0) return [];

    if (pendingProviderDraft) {
      const [first, ...rest] = patches;
      if (!first) return [];
      let createdGroupId: string | null = null;
      try {
        const created = await clientApi.llmAddProvider({ ...pendingProviderDraft, ...first });
        createdGroupId = created.groupId ?? created.id;
        for (const patch of rest) {
          await clientApi.llmAddModel({ groupId: createdGroupId, name: created.name, ...patch });
        }
      } catch (error) {
        if (createdGroupId) {
          try { await clientApi.llmRemoveGroup({ groupId: createdGroupId }); } catch { /* keep original error */ }
        }
        await refresh();
        throw error;
      }
      const providersAfter = await refresh();
      // 新建渠道选完模型后，退出服务目录回到已连接列表
      closeCatalog();
      if (createdGroupId) focusConnectedGroup(createdGroupId);
      return providersAfter;
    }

    const target = resolveCatalogTarget(catalogTargetId);
    if (!target) return [];
    const groupId = target.groupId ?? target.id;
    const configuredModels = providers.filter(
      (provider) => (provider.groupId ?? provider.id) === groupId,
    );
    if (sourceOverride === 'manual') {
      for (const patch of patches) {
        if (!configuredModels.some(model => model.model === patch.model)) await clientApi.llmAddModel({ groupId, name: target.name, ...patch });
      }
      return (await refresh()).filter(provider => (provider.groupId ?? provider.id) === groupId);
    }
    const changes = calculateModelSelectionChanges(models, configuredModels);
    if (changes.additions.length === 0 && changes.removals.length === configuredModels.length) {
      throw new Error('provider_requires_at_least_one_model');
    }
    const additionPatches = buildModelImportPatches(changes.additions, source);
    try {
      for (const { configured, model } of changes.updates) {
        await clientApi.llmUpdateProvider({
          id: configured.id,
          ...modelMetadataPatch(model, source),
        });
      }
      for (const patch of additionPatches) {
        await clientApi.llmAddModel({ groupId, name: target.name, ...patch });
      }
      for (const removed of changes.removals) {
        await clientApi.llmRemoveProvider({ id: removed.id });
      }
    } catch (error) {
      await refresh();
      throw error;
    }
    const latest = await refresh();
    return latest.filter((provider) => (provider.groupId ?? provider.id) === groupId);
  };

  const handleSaveModelSettings = async (id: string, patch: Record<string, unknown>) => {
    await clientApi.llmUpdateProvider({ id, ...patch });
    await refresh();
  };

  const handleTest = async (model: LlmProviderConfigView) => {
    if (testLock.current) return;
    testLock.current = true;
    setTestingId(model.id);
    setActionError(null);
    try {
      const result = await clientApi.llmTestConnection({ id: model.id });
      const updated = (await refresh()).find(item => item.id === model.id);
      // The main process only persists a diagnostic against the configuration it tested.
      if (updated && (testIdentity(updated) === testIdentity(model)
        || (result.diagnostic && updated.lastDiagnostic?.startedAt === result.diagnostic.startedAt))) {
        setTestResults(previous => ({ ...previous, [model.id]: { identity: testIdentity(updated), result } }));
      }
    } catch {
      setActionError({ groupId: model.groupId ?? model.id, message: zh ? '测试未能完成，请重试。' : 'The test did not complete. Try again.' });
    } finally {
      testLock.current = false;
      setTestingId(null);
    }
  };

  // ADR 28: 拉起 ChatGPT 订阅 OAuth 登录(browser 模式)。token 由 main 进程写入。
  // 链路契约:"先登录、成功后才落盘"。
  // - 传 { id }   : 对已存在订阅 provider 重新登录。
  // - 传 { draft }: 新建订阅,登录成功后才由 main 创建 provider;失败/取消不落盘。
  const handleOAuthLogin = async (
    target: { id: string; draft?: undefined } | { id?: undefined; draft: Record<string, unknown> },
  ) => {
    // 新建订阅尚无 provider id,用 'new' 作为按钮 busy 哨兵。
    const busyKey = target.id ?? 'new';
    setOauthBusyId(busyKey);
    setOauthPending(null);
    setFormError(null);
    setActionError(null);
    try {
      const result = await clientApi.llmOAuthStart(target);
      if (!result.success) {
        setFormError(result.error);
        if (target.id) setActionError({ groupId: group?.groupId ?? target.id, message: friendlyTestError(result.error, i18n.locale) });
        // 登录失败:保持表单打开,让用户可重试或取消。
        return;
      }
      clearTestResult(busyKey);
      if (shouldOpenOAuthModelCatalog(result.provider.model, result.models)) {
        setCatalogTargetId(result.provider.groupId ?? result.provider.id);
        setCatalogResult({ success: true, models: result.models ?? [], source: 'builtin' });
      }
      setShowForm(false);
      setEditingId(null);
        setAddTemplate(undefined);
      setShowAdvancedFields(false);
      await refresh();
      // 从服务目录进入的订阅登录成功后，回到已连接列表
      closeCatalog();
      focusConnectedGroup(result.provider.groupId ?? result.provider.id);
    } catch (err: unknown) {
      const error = err instanceof Error ? err.message : 'Login failed';
      setFormError(error);
      if (target.id) setActionError({ groupId: group?.groupId ?? target.id, message: friendlyTestError(error, i18n.locale) });
    } finally {
      setOauthPending(null);
      setOauthBusyId(null);
    }
  };

  const selectedChannel = descriptorFor(form.channelId, channels);
  const oauthForm = isOAuthMethod(form.authMethod);
  const canChooseWire = !oauthForm && selectedChannel.allowedWires.length > 1;
  const collapseOfficialAdvanced = Boolean(addTemplate) && !oauthForm;
  const hideBaseUrlByDefault = Boolean(addTemplate?.defaults.hideBaseUrlByDefault);
  const editingProvider = editingId ? providers.find((provider) => provider.id === editingId) : undefined;
  const formValidationError = validateForm(
    form,
    selectedChannel,
    editingProvider?.authMethod === 'api_key' && editingProvider.apiKeyConfigured,
  );
  const canSubmit = !saving && !oauthBusyId;
  const submitForm = () => {
    if (formValidationError) showFormError(formValidationError);
    else void handleSave();
  };
  const nameField = <label>
    <span>{zh ? '显示名称' : 'Display name'}</span>
    <input value={form.name} placeholder={selectedChannel.label || form.provider}
      onChange={event => setForm(previous => ({ ...previous, name: event.target.value }))} />
  </label>;
  const protocolField = canChooseWire && <label>
    <span>{zh ? '接口协议' : 'API protocol'}</span>
    <Dropdown value={form.wireOverride || selectedChannel.defaultWire}
      ariaLabel={zh ? '选择 Wire 协议' : 'Select wire protocol'}
      options={selectedChannel.allowedWires.map(wire => ({ value: wire, label: wireLabel(wire, i18n.locale) }))}
      onChange={wire => {
        setConnectionSaved(false);
        setForm(previous => ({ ...previous, wireOverride: wire === selectedChannel.defaultWire ? '' : wire as LlmWireProtocol }));
      }} />
  </label>;
  const urlField = <label>
    <span>Base URL</span>
    <input data-overlay-autofocus={repairField === 'baseUrl' || undefined} aria-invalid={repairField === 'baseUrl'}
      value={form.baseUrl} onChange={event => {
        setRepairField(undefined);
        setForm(previous => ({ ...previous, baseUrl: event.target.value }));
      }} />
    {hideBaseUrlByDefault && <small className="llm-field-hint">
      {zh ? '官方默认端点，通常无需修改。' : 'Official default endpoint; usually no need to change.'}
    </small>}
  </label>;
  const keyField = <label>
    <span>API Key</span>
    <input type="password" data-overlay-autofocus={repairField === 'apiKey' || undefined}
      aria-invalid={repairField === 'apiKey' && !form.apiKey} value={form.apiKey}
      placeholder={editingProvider?.apiKeyMasked || (editingId ? (zh ? '留空则不修改' : 'Leave empty to keep') : '')}
      onChange={event => setForm(previous => ({ ...previous, apiKey: event.target.value }))} />
  </label>;
  const headersField = <ConnectionCustomHeadersField form={form} setForm={setForm} i18n={i18n} />;
  const connectTitle = zh ? `连接 ${addTemplate?.title || selectedChannel.label || form.name}`
    : `Connect ${addTemplate?.title || selectedChannel.label || form.name}`;
  const oauthHint = editingId
    ? (zh ? '当前为订阅登录连接。' : 'This connection uses a subscription.')
    : form.authMethod === 'oauth_grok'
      ? (zh ? '登录会打开 Grok 的设备授权页。确认一次性验证码后，Peer 会保存登录信息并读取 Grok Build 模型列表。'
        : 'Sign in on the Grok device authorization page. Confirm the one-time code to save your session and load Grok Build models.')
      : (zh ? '在浏览器完成 ChatGPT 登录后，Peer 会保存此连接并读取可用模型。'
        : 'After you sign in to ChatGPT in your browser, Peer saves the connection and loads available models.');
  const providerFields = <>
    {oauthForm ? <>
      {editingId && nameField}
      <div className="provider-static-field">
        <span>{zh ? '订阅登录' : 'Subscription login'}</span>
        {editingProvider && <span>{providerOAuthStatus(editingProvider, zh)}</span>}
        <p className="llm-oauth-hint">{oauthHint}</p>
      </div>
    </> : collapseOfficialAdvanced ? <>
      {keyField}
      <div className="llm-advanced-block">
        <button type="button" className="llm-advanced-toggle" aria-expanded={showAdvancedFields}
          onClick={() => setShowAdvancedFields(previous => !previous)}>
          {showAdvancedFields ? (zh ? '收起高级设置' : 'Hide advanced settings') : (zh ? '高级设置' : 'Advanced settings')}
        </button>
        <div className={`llm-advanced-panel${showAdvancedFields ? ' is-open' : ''}`}
          inert={!showAdvancedFields} aria-hidden={!showAdvancedFields}>
          <div className="llm-advanced-panel-inner">
            <div className="llm-advanced-fields">{nameField}{protocolField}{urlField}{headersField}</div>
          </div>
        </div>
      </div>
    </> : <>
      {protocolField}{urlField}{keyField}{headersField}{nameField}
    </>}
    {formError && <p className="llm-form-error" role="alert">{friendlyTestError(formError, i18n.locale)}</p>}
  </>;
  const addLabel = zh ? '添加提供商' : 'Add provider';
  const addButton = <button type="button" className="provider-primary-button" onClick={openAdd}>
    <PeerIcon name="plus" size={14} />{addLabel}
  </button>;
  const login = (id: string) => navigate(() => void handleOAuthLogin({ id }));
  const testDisabled = Boolean(testingId) || saving || Boolean(oauthBusyId);
  const loginNeeded = head && isOAuthMethod(head.authMethod) && head.oauthStatus?.status !== 'connected';
  const providerName = head && (head.name || head.provider);
  const wire = head && wireLabel(head.resolvedWire || descriptorFor(head.channelId || head.provider, channels).defaultWire, i18n.locale);
  const connectionAction = saving ? (zh ? '保存中…' : 'Saving…') : (zh ? '保存' : 'Save');
  const oauthAccountAction = editingProvider && isOAuthMethod(editingProvider.authMethod) && !loginNeeded
    ? <button type="button" className="provider-quiet-button" disabled={!!oauthBusyId} onClick={() => login(editingProvider.id)}>
        {oauthBusyId ? (zh ? '登录中…' : 'Signing in…') : (zh ? '重新登录' : 'Sign in again')}
      </button>
    : null;
  const repairModel = (model: LlmProviderConfigView) => {
    const field = connectionRepairField(getTestResult(model)?.errorCategory ?? model.lastErrorCategory ?? model.lastDiagnostic?.errorCategory);
    if (field === 'model') {
      setRepairField(field);
      setModelSettingsId(model.id);
    } else if (field === 'apiKey' && isOAuthMethod(model.authMethod)) {
      login(model.id);
    } else {
      navigate(() => openEdit(group?.head ?? model, field));
    }
  };

  return (
    <div className="llm-settings-panel">
      {onBack ? (
        <header className="llm-settings-header">
          <button type="button" onClick={() => navigate(onBack)} aria-label="Back">
            <PeerIcon name="back" size={18} />
          </button>
          <strong>{i18n.t('settings.providers')}</strong>
        </header>
      ) : null}

      <FormFeedback i18n={i18n} loading={providersLoading} readError={providersError} onReload={refresh} />
      <header className="frost-page-heading llm-page-heading">
        <div>
          <h1>{i18n.t('settings.providers')}</h1>
          <p>{zh
            ? '管理 Peer Core 使用的模型服务与 API Key。配好即可直接对话，无需逐个手动点测试。'
            : 'Manage the model services and API keys used by Peer Core. Start chatting after setup; run tests when troubleshooting.'}</p>
        </div>
        {addButton}
      </header>

      {catalogOpen && <Overlay ariaLabel={addLabel} onClose={closeCatalog} panelClassName="pa-overlay-panel provider-catalog-modal">
        {({ requestClose }) => <div className="llm-service-catalog">
          <div className="llm-service-catalog-header">
            <div>
              <strong>{addLabel}</strong>
              <p>
                {i18n.locale === 'zh-CN'
                  ? '通过订阅、API Key、第三方中转或本地模型接入新服务'
                  : 'Connect via subscription, API key, third-party gateway, or local models'}
              </p>
            </div>
            <button type="button" className="provider-quiet-button provider-icon-button" onClick={requestClose} aria-label={zh ? '关闭' : 'Close'}>
              <PeerIcon name="close" size={14} />
            </button>
          </div>
          <label className="llm-service-catalog-search">
            <span className="sr-only">{i18n.locale === 'zh-CN' ? '搜索服务' : 'Search services'}</span>
            <input
              data-overlay-autofocus
              value={catalogQuery}
              onChange={(e) => setCatalogQuery(e.target.value)}
              placeholder={i18n.locale === 'zh-CN' ? '搜索服务、平台或接入方式' : 'Search services, platforms, or access methods'}
            />
          </label>
          <div className="provider-catalog-results">
            {(() => {
              const zh = i18n.locale === 'zh-CN';
              const q = catalogQuery.trim().toLowerCase();
              const filtered = (serviceTemplates.length ? serviceTemplates : []).filter((template) => {
                if (!q) return true;
                const hay = [
                  template.title,
                  template.brand,
                  template.description,
                  template.accessCategory,
                  template.supportTier,
                  ...(template.searchAliases || []),
                  ...(template.tags || []),
                ].join(' ').toLowerCase();
                return hay.includes(q);
              });
              if (!filtered.length) {
                return (
                  <div className="llm-empty">
                    <p>{zh ? '没有匹配的服务模板' : 'No matching service templates'}</p>
                    <button
                      type="button"
                      className="llm-add-channel-btn"
                      onClick={() => openAddFromTemplate({
                        id: 'openai-compatible',
                        brand: 'OpenAI Compatible',
                        title: zh ? 'OpenAI 兼容' : 'OpenAI Compatible',
                        description: '',
                        accessCategory: 'custom_compatible',
                        supportTier: 'custom',
                        channelId: 'openai-compatible',
                        authMethod: 'api_key',
                        legacyProvider: 'openai',
                        defaultWire: 'openai-chat',
                        defaults: { baseUrl: '', model: 'gpt-4o' },
                      })}
                    >
                      {zh ? '添加自定义兼容服务' : 'Add custom compatible service'}
                    </button>
                  </div>
                );
              }
              const groups = ACCESS_CATEGORY_ORDER
                .map((category) => ({
                  category,
                  items: filtered.filter((item) => item.accessCategory === category),
                }))
                .filter((group) => group.items.length > 0);
              return groups.map((group) => (
                <section key={group.category} className="llm-service-catalog-group">
                  <h4>{accessCategoryLabel(group.category, zh)}</h4>
                  <div className="llm-service-catalog-grid">
                    {group.items.map((template) => (
                      <button
                        key={template.id}
                        type="button"
                        className="llm-service-template-card"
                        onClick={() => openAddFromTemplate(template)}
                      >
                        <div className="llm-service-template-card-title">
                          <LlmBrandIcon brand={template.brand} channelId={template.channelId} serviceTemplateId={template.id} />
                          <strong>{template.title}</strong>
                          <span className="llm-service-tier">{supportTierLabel(template.supportTier, zh)}</span>
                        </div>
                        <p>{template.description}</p>
                        <span className="llm-service-template-meta">
                          {(template.tags && template.tags[0]) || accessCategoryLabel(template.accessCategory, zh)}
                        </span>
                      </button>
                    ))}
                  </div>
                </section>
              ));
            })()}
            <button type="button" className="provider-quiet-button" onClick={() => setManual('new')}>
              <PeerIcon name="plus" size={14} />{zh ? '手动添加模型' : 'Add model manually'}
            </button>
          </div>
        </div>}
      </Overlay>}

      {group && head ? (
        <div className="provider-master-detail">
          <ProviderDirectory groups={groups} selected={group.groupId} zh={zh}
            authLabel={model => oauthLabel(model.authMethod, i18n.locale)} testResult={getTestResult} onSelect={selectGroup} />
          <section className="provider-detail" aria-label={providerName}>
            <header className="provider-detail-header">
              <div className="provider-detail-identity">
                <LlmBrandIcon tile channelId={head.channelId} providerName={head.name} serviceTemplateId={head.serviceTemplateId} />
                <div>
                  <h2>{providerName}</h2>
                  <p className="provider-detail-meta">
                    {wire}
                    {isOAuthMethod(head.authMethod)
                      ? ` · ${providerOAuthStatus(head, zh)}${head.oauthStatus?.accountId ? ` · ${head.oauthStatus.accountId}` : ''}`
                      : head.apiKeyConfigured && head.apiKeyMasked ? <> · <code>{head.apiKeyMasked}</code></> : null}
                  </p>
                </div>
              </div>
              <div className="provider-actions">
                {loginNeeded && <button type="button" className="provider-quiet-button" disabled={!!oauthBusyId} onClick={() => login(head.id)}>
                  {oauthBusyId ? (zh ? '登录中…' : 'Signing in…') : (zh ? '去登录' : 'Sign in')}
                </button>}
                <OverflowMenu zh={zh} label={zh ? `管理 ${providerName}` : `Manage ${providerName}`} items={[
                  { key: 'test', label: zh ? '测试连通性' : 'Test connectivity', disabled: testDisabled || !!loginNeeded,
                    onSelect: () => {
                      if (tab === 'usage') setTab('models');
                      void handleTest(head);
                    } },
                  { key: 'edit', label: zh ? '编辑连接设置' : 'Edit connection settings', onSelect: () => selectTab('connection') },
                  { key: 'remove', label: zh ? '删除提供商' : 'Delete provider', danger: true, disabled: removingGroupId === group.groupId,
                    onSelect: () => navigate(() => void handleRemoveGroup(group.groupId, providerName)) },
                ]} />
              </div>
            </header>

            {actionError?.groupId === group.groupId && <p className="provider-action-error" role="alert">{actionError.message}</p>}
            <div className="provider-tabs" role="tablist" aria-label={zh ? '提供商详情' : 'Provider details'}>
              {providerTabs.map((key, index) => <button key={key} id={`${tabId}-${key}`} type="button" role="tab"
                aria-controls={`${tabId}-panel`} aria-selected={tab === key} tabIndex={tab === key ? 0 : -1}
                onClick={() => selectTab(key)} onKeyDown={event => {
                  if (isImeKey(event.nativeEvent)) return;
                  const next = selectionNavigation(providerTabs.map(() => ({})), index, event.key);
                  if (next === null) return;
                  event.preventDefault();
                  event.currentTarget.parentElement?.querySelectorAll('button')[next]?.focus();
                }}>
                {key === 'models' ? (zh ? `模型（${group.models.length}）` : `Models (${group.models.length})`)
                  : key === 'usage' ? (zh ? '额度与用量' : 'Quota & usage') : (zh ? '连接设置' : 'Connection settings')}
              </button>)}
            </div>
            <div id={`${tabId}-panel`} role="tabpanel" tabIndex={0} aria-labelledby={`${tabId}-${tab}`}>
              {tab === 'models' && <>
                <div className="provider-model-toolbar">
                  <h3>{zh ? `已配置模型（${group.models.length}）` : `Configured models (${group.models.length})`}</h3>
                  <div className="provider-actions">
                    <button type="button" className="provider-quiet-button" disabled={!!loginNeeded} onClick={() => openCatalog(head.id, group.groupId)}>
                      <PeerIcon name="refresh" size={14} />{zh ? '同步模型列表' : 'Sync models'}
                    </button>
                    {!isOAuthMethod(head.authMethod) && <button type="button" className="provider-quiet-button" onClick={() => setManual(head)}>
                      <PeerIcon name="plus" size={14} />{zh ? '手动添加' : 'Add manually'}
                    </button>}
                  </div>
                </div>
                <div className="provider-model-list">
                  {group.models.map(model => <ConfiguredModelRow key={model.id} i18n={i18n} model={model}
                    result={getTestResult(model)} testing={testingId === model.id} testDisabled={testDisabled || !!loginNeeded}
                    duplicating={duplicatingId === model.id}
                    onSetDefault={() => void handleSetDefault(model.id)} onTest={() => void handleTest(model)}
                    onDuplicate={() => void handleDuplicateModel(model.id)} onRepair={() => repairModel(model)}
                    onEdit={() => { setRepairField(undefined); setModelSettingsId(model.id); }} onDelete={() => void handleDelete(model.id)} />)}
                </div>
              </>}
              {tab === 'usage' && <ProviderUsagePanel key={group.groupId} provider={head} groupId={group.groupId} zh={zh} budgets={channelBudgets} usage={usage} />}
              {tab === 'connection' && inlineFormOpen && (
                <div className="provider-connection-editor" ref={repairInputRef}>
                  <fieldset className="llm-form provider-connection-fields" disabled={saving || Boolean(oauthBusyId)}
                    onChange={() => setConnectionSaved(false)}>
                    {!canChooseWire && <div className="provider-static-field">
                      <span>{zh ? '接口协议' : 'API protocol'}</span>
                      <span className="provider-static-value">{wire}</span>
                    </div>}
                    {providerFields}
                  </fieldset>
                  <div className="provider-connection-footer">
                    {oauthAccountAction}
                    <button type="button" className="provider-quiet-button" disabled={testDisabled || !!loginNeeded}
                      title={zh ? '测试已保存的连接' : 'Test the saved connection'} onClick={() => void handleTest(head)}>
                      {zh ? '测试连接' : 'Test connection'}
                    </button>
                    <span className="provider-saved" role="status">{connectionSaved ? (zh ? '已保存' : 'Saved') : null}</span>
                    <button type="button" className="provider-primary-button" disabled={!canSubmit} onClick={submitForm}>{connectionAction}</button>
                  </div>
                  <ModelConnectionFeedback zh={zh} model={head} result={getTestResult(head)} testing={testingId === head.id}
                    testDisabled={testDisabled || !!loginNeeded} onTest={() => void handleTest(head)} />
                </div>
              )}
            </div>
          </section>
        </div>
      ) : !providersLoading && !providersError ? (
        <div className="provider-empty">
          <p>{zh ? '添加一个提供商以配置模型并开始对话。' : 'Add a provider to configure models and start chatting.'}</p>
          {addButton}
        </div>
      ) : null}

      {providers.length > 0 && <>
        <FormFeedback i18n={i18n} {...fallbackVision} onReload={fallbackVision.reload} onRetry={fallbackVision.save} />
        <FallbackVisionSetting i18n={i18n} value={fallbackVisionProviderId}
          groups={fallbackVisionMenuGroups} saving={fallbackVisionSaving}
          onChange={nextId => { void fallbackVision.change(nextId); }} />
      </>}

      {showForm ? (
        <Overlay
          onClose={closeProviderForm}
          onRequestClose={guardProviderClose}
          onEscape={() => saving || Boolean(oauthBusyId)}
          closeOnBackdrop={!saving && !oauthBusyId}
          ariaLabel={connectTitle}
          panelClassName="pa-overlay-panel llm-provider-modal"
        >
          {({ requestClose }) => (
          <>
            <header className="llm-modal-header">
              <div className="llm-provider-modal-title">
                <LlmBrandIcon
                  brand={addTemplate?.brand || selectedChannel.label || form.name || form.provider}
                  channelId={form.channelId}
                  serviceTemplateId={addTemplate?.id}
                  providerName={form.name || selectedChannel.label}
                />
                <div>
                  <h3>{connectTitle}</h3>
                  {addTemplate?.description && <p className="llm-provider-modal-subtitle">{addTemplate.description}</p>}
                </div>
              </div>
              <button
                type="button"
                className="llm-modal-close"
                aria-label={i18n.locale === 'zh-CN' ? '关闭' : 'Close'}
                onClick={requestClose}
              >
                <PeerIcon name="close" size={14} />
              </button>
            </header>
            {/* 滚动由这层 div 承担：Chromium 里 fieldset 设了 overflow 也不会滚动，表单长过面板时末尾字段够不到。 */}
            <div className="llm-modal-body">
            <fieldset className="llm-form ui-form-fields llm-form-in-modal" disabled={saving || Boolean(oauthBusyId)}>

              {providerFields}
            </fieldset>
            </div>
            <div className="llm-modal-footer">
            <button type="button" className="llm-modal-cancel ui-button" onClick={requestClose}>
              {i18n.locale === 'zh-CN' ? '取消' : 'Cancel'}
            </button>
            <button
              type="button"
              className="primary ui-button is-primary"
              onClick={submitForm}
              disabled={!canSubmit}
            >
              {saving || oauthBusyId
                ? <><PeerIcon name="ellipsis" size={14} />{zh ? '处理中…' : 'Working…'}</>
                : oauthForm ? subscriptionLoginLabel(form.authMethod, zh)
                  : (zh ? '下一步：选择模型' : 'Next: choose models')}
            </button>
            </div>
          </>
          )}
        </Overlay>
      ) : null}

      {manual && <ManualModelConnection i18n={i18n} channels={channels} group={manual === 'new' ? undefined : manual}
        onLogin={channelId => {
          const template = serviceTemplates.find(t => t.channelId === channelId && isOAuthMethod(t.authMethod));
          setManual(null);
          if (template) openAddFromTemplate(template);
          else openAdd();
        }}
        onClose={() => setManual(null)} onSaved={async () => {
        const before = new Set(providers.map(provider => provider.id));
        setManual(null);
        closeCatalog();
        const created = (await refresh()).find(provider => !before.has(provider.id));
        if (created) focusConnectedGroup(created.groupId ?? created.id);
      }} />}
      {pendingProviderDraft ? (
        <ModelCatalogDialog
          pendingCreation
          i18n={i18n}
          providerName={pendingProviderDraft.name}
          channelId={pendingProviderDraft.channelId}
          models={catalogResult.models}
          configuredModels={[]}
          source={catalogResult.source}
          loading={catalogLoading}
          error={catalogResult.error}
          selectionMode="multiple"
          allowManualModel
          onRefresh={() => void loadPendingCatalog(pendingProviderDraft)}
          onImport={handleImportModels}
          onClose={() => {
            setPendingProviderDraft(null);
            setShowForm(true);
          }}
          onAppliedClose={() => {
            setPendingProviderDraft(null);
            setCatalogTargetId(null);
          }}
        />
      ) : catalogTargetId ? (() => {
        const target = resolveCatalogTarget(catalogTargetId);
        if (!target) return null;
        const groupId = target.groupId ?? target.id;
        const configuredModels = providers.filter((provider) => (provider.groupId ?? provider.id) === groupId);
        return (
          <ModelCatalogDialog
            i18n={i18n}
            providerName={target.name || target.provider}
            channelId={target.channelId}
            models={catalogResult.models}
            configuredModels={configuredModels}
            source={catalogResult.source}
            loading={catalogLoading}
            error={catalogResult.error}
            selectionMode="multiple"
            allowManualModel={target.authMethod === 'oauth_chatgpt'}
            fetchedAt={catalogResult.fetchedAt}
            stale={catalogResult.stale}
            onRefresh={() => void loadCatalog(target.id, true)}
            onImport={handleImportModels}
            onClose={() => setCatalogTargetId(null)}
            onAppliedClose={() => setCatalogTargetId(null)}
          />
        );
      })() : null}

      {modelSettingsId ? (() => {
        const target = providers.find((provider) => provider.id === modelSettingsId);
        if (!target) return null;
        return (
          <ModelSettingsDialog
            i18n={i18n}
            model={target}
            repairModel={repairField === 'model'}
            onSave={(patch) => handleSaveModelSettings(target.id, patch)}
            onClose={() => { setModelSettingsId(null); setRepairField(undefined); }}
          />
        );
      })() : null}

      {oauthPending ? (
        <Overlay
          closeOnBackdrop={false}
          ariaLabel={i18n.locale === 'zh-CN' ? 'Grok 登录授权码' : 'Grok sign-in authorization code'}
          panelClassName="llm-oauth-code-dialog"
          backdropClassName="llm-oauth-code-backdrop"
        >
          <div className="llm-oauth-code-content" role="status" aria-live="polite">
            <span>{i18n.locale === 'zh-CN' ? 'Grok 授权码（已复制）' : 'Grok authorization code (copied)'}</span>
            <strong>{oauthPending.userCode}</strong>
            <small>
              {i18n.locale === 'zh-CN'
                ? '请在已打开的 Grok 登录页面粘贴此授权码。授权完成后弹层会自动关闭。'
                : 'Paste this code into the Grok sign-in page. This dialog closes automatically after authorization.'}
            </small>
            <button
              type="button"
              onClick={() => {
                setFormError(null);
                void clientApi.llmOAuthOpenPending().then((result) => {
                  if (!result.success) setFormError(result.error || 'oauth_open_browser_failed');
                }).catch((error: unknown) => {
                  setFormError(error instanceof Error ? error.message : 'oauth_open_browser_failed');
                });
              }}
            >
              {i18n.locale === 'zh-CN' ? '重新打开授权页' : 'Open authorization page again'}
            </button>
          </div>
        </Overlay>
      ) : null}
    </div>
  );
}
