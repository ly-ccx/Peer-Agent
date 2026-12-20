import { resourceEditRegistry } from './editing/resourceEditRegistry';
import { useEffect, useMemo, useRef, useState } from 'react';
import { useWorkbench } from './WorkbenchContext';
import { activateBrowserTab, closeBrowserTab, createBrowserTabSession } from './browserSessionState';
import { activateDocumentTab, closeDocumentTab, documentComparisonLabel } from './documentSessionState';
import { activateDirectoryTabState, closeDirectoryTabState, type BotDirectoryReference } from './directoryTabSessionState';
import { documentFileLabel } from './documentRevisionState';
import { LAUNCHER_TAB, reconcileResourceOrder, resourceKey, resourceNeighbor } from './resourceWorkspaceState';
import type { useResourceConversations } from './useResourceConversations';
import type { useInteractiveResources } from './interactive/useInteractiveResources';
import { readLegacyResourcePreferences, writeLegacyResourcePreferences } from './resourcePreferenceStorage';

function read(owner: string | null) {
  return readLegacyResourcePreferences(owner).value;
}

function directoryTabLabel(reference: BotDirectoryReference, isZh: boolean): string {
  const trimmed = reference.path.replace(/[/\\]+$/, '');
  if (!trimmed || trimmed === '.') return isZh ? '当前项目' : 'Project';
  if (/^(?:Peer-Knowledge|peer-knowledge)$/i.test(trimmed)) return isZh ? '知识库' : 'Knowledge';
  const segment = trimmed.split(/[/\\]/).filter(Boolean).at(-1);
  return segment || (isZh ? '当前项目' : 'Project');
}

function directoryRecentDescriptor(reference: BotDirectoryReference): string {
  return JSON.stringify({ kind: 'directory', path: reference.path,
    ...(reference.relativeTo ? { relativeTo: reference.relativeTo } : {}), ...(reference.task ? { task: reference.task } : {}) });
}

export function useResourcePresentation(enabled = true, isZh = false, scenes?: (ReturnType<typeof useResourceConversations> & Partial<ReturnType<typeof useInteractiveResources>> & { effectiveTab?: ReturnType<typeof useWorkbench>['activeTab'] }) | null) {
  const workbench = useWorkbench();
  const { conversationId: owner, browserSession, documentSession, directoryTabs } = workbench;
  const activeTab = scenes?.effectiveTab ?? workbench.activeTab;
  const [stored, setStored] = useState(() => ({ owner, value: read(enabled ? owner : null) }));
  let preferences = stored.value;
  if (stored.owner !== owner) {
    preferences = read(enabled ? owner : null);
    setStored({ owner, value: preferences });
  }
  const layoutSession = scenes?.interactiveLayout, protectedLayout = !!scenes?.interactiveLayoutState?.protected;
  const capturedLayout = scenes?.interactiveLayoutState?.layout;
  if (protectedLayout && scenes?.interactiveLayoutState) preferences = scenes.interactiveLayoutState.layout;
  const resources = useMemo(() => [
    ...documentSession.tabs.map(tab => ({ key: resourceKey('document', tab.id), kind: 'document' as const, id: tab.id,
      label: tab.comparison ? documentComparisonLabel(tab.comparison, isZh) : `${documentFileLabel(tab.absPath, tab.reference?.revision, isZh)}${tab.draftId ? (isZh ? ' · 草稿' : ' · Draft') : ''}`,
      title: [tab.comparison ? tab.comparison.comparison ? documentComparisonLabel(tab.comparison, isZh)
        : `${tab.comparison.fromRef} → ${tab.comparison.toRef ?? (isZh ? '工作树' : 'Working tree')}` : null,
        tab.reference?.revision?.commit, tab.reference?.relativeTo, tab.absPath].filter(Boolean).join('; ') })),
    ...browserSession.tabs.filter(tab => {
      const rawTitle = tab.title?.trim() ?? '';
      const hasRealTitle = Boolean(rawTitle) && rawTitle !== 'about:blank';
      return tab.url !== 'about:blank' || hasRealTitle || (activeTab === 'browser' && tab.id === browserSession.activeTabId);
    }).map(tab => {
      const blankLabel = isZh ? '新网页' : 'Web';
      const rawTitle = tab.title?.trim() ?? '';
      const isBlank = tab.url === 'about:blank' && (!rawTitle || rawTitle === 'about:blank');
      const displayLabel = isBlank ? blankLabel : rawTitle || tab.url;
      return { key: resourceKey('browser', tab.id), kind: 'browser' as const, id: tab.id,
        label: displayLabel, title: isBlank ? blankLabel : tab.url };
    }),
    ...directoryTabs.tabs.map(tab => ({ key: resourceKey('directory', tab.id), kind: 'directory' as const, id: tab.id,
      label: directoryTabLabel(tab.reference, isZh), title: [tab.reference.path, tab.reference.relativeTo,
        tab.reference.task ? `${tab.reference.task.sessionId}/${tab.reference.task.planId}` : null].filter(Boolean).join('; ') })),
    ...(activeTab === 'changes' || preferences.order.includes('comparison:workspace')
      ? [{ key: 'comparison:workspace', kind: 'comparison' as const, id: 'workspace', label: 'Diff', title: 'Diff' }] : []),
    ...(scenes?.conversations ?? []).map(tab => ({ key: resourceKey('conversation', tab.conversationId),
      kind: 'conversation' as const, id: tab.conversationId, label: tab.title, title: tab.title })),
    ...(scenes?.interactiveTabs ?? []).map(tab => ({ key: resourceKey('interactive', tab.id), kind: 'interactive' as const, id: tab.id,
      label: tab.title || (isZh ? '交互结果' : 'Interactive result'), title: `${tab.title || (isZh ? '交互结果' : 'Interactive result')} · ${tab.reference.contentVersion}` })),
  ], [documentSession.tabs, browserSession.tabs, browserSession.activeTabId, directoryTabs.tabs, activeTab, preferences.order, isZh, scenes?.conversations, scenes?.interactiveTabs]);
  const order = reconcileResourceOrder(preferences.order, resources.map(item => item.key));
  const ordered = order.flatMap(key => { const item = resources.find(item => item.key === key);
    if (!item) return [];
    return [{ ...item, label: item.kind === 'document' && resources.some(other => other.key !== item.key && other.kind === 'document' && other.label === item.label)
      ? `${item.label} · ${item.title}` : item.kind === 'interactive' && resources.some(other => other.key !== item.key && other.kind === 'interactive' && other.label === item.label)
        ? `${item.label} · ${scenes?.interactiveTabs?.find(tab => tab.id === item.id)?.reference.contentVersion.slice(7, 15)}` : item.label }];
  });
  const active = activeTab === 'documents' ? resourceKey('document', documentSession.activeTabId ?? '')
    : activeTab === 'browser' ? resourceKey('browser', browserSession.activeTabId)
    : activeTab === 'directories' ? resourceKey('directory', directoryTabs.activeTabId ?? '')
    : activeTab === 'conversations' ? resourceKey('conversation', scenes?.activeConversationId ?? '')
    : activeTab === 'interactive' ? resourceKey('interactive', scenes?.activeInteractiveId ?? '')
    : activeTab === 'changes' ? 'comparison:workspace' : activeTab === 'launcher' ? LAUNCHER_TAB : null;

  useEffect(() => {
    if (!enabled || !owner || stored.owner !== owner) return;
    if (layoutSession && layoutSession.snapshot().layout !== capturedLayout) return;
    layoutSession?.presentation(order, preferences.recent);
    if (protectedLayout) return;
    const next = { ...stored.value, order };
    if (stored.value.order.join('\0') !== order.join('\0')) setStored(current => current.owner === owner ? { owner, value: { ...current.value, order } } : current);
    writeLegacyResourcePreferences(owner, next);
  }, [enabled, owner, stored, order.join('\0'), preferences.recent, layoutSession, protectedLayout, capturedLayout]);

  const currentDocument = documentSession.tabs.find(tab => resourceKey('document', tab.id) === active);
  const currentWeb = browserSession.tabs.find(tab => resourceKey('browser', tab.id) === active);
  const currentDirectory = directoryTabs.tabs.find(tab => resourceKey('directory', tab.id) === active);
  const currentInteractive = scenes?.interactiveTabs?.find(tab => resourceKey('interactive', tab.id) === active);
  const visited = currentDocument && !currentDocument.draftId && (!currentDocument.reference?.revision || !!currentDocument.observation) ? JSON.stringify({ kind: currentDocument.comparison ? 'comparison' : 'document', path: currentDocument.absPath,
    relativeTo: currentDocument.reference?.relativeTo, task: currentDocument.reference?.task, comparison: currentDocument.comparison,
    ...(currentDocument.reference?.revision ? { revision: { ...currentDocument.reference.revision, repositoryId: currentDocument.observation?.sourceId } } : {}) })
    : currentWeb && currentWeb.url !== 'about:blank' ? JSON.stringify({ kind: 'browser', url: currentWeb.url })
      : currentDirectory ? directoryRecentDescriptor(currentDirectory.reference)
        : currentInteractive ? JSON.stringify({ kind: 'interactive', reference: currentInteractive.reference, ...(currentInteractive.title ? { title: currentInteractive.title } : {}) }) : null;
  useEffect(() => {
    if (!enabled || !owner || !visited) return;
    if (protectedLayout && layoutSession) {
      if (layoutSession.snapshot().layout !== capturedLayout) return;
      const current = layoutSession.snapshot().layout;
      layoutSession.presentation(current.order, [visited, ...current.recent.filter(value => value !== visited)].slice(0, 16)); return;
    }
    setStored(current => current.owner !== owner || current.value.recent[0] === visited ? current
      : { owner, value: { ...current.value, recent: [visited, ...current.value.recent.filter(value => value !== visited)].slice(0, 16) } });
  }, [enabled, owner, visited, protectedLayout, layoutSession, capturedLayout]);

  const remember = (key: string) => {
    const doc = documentSession.tabs.find(tab => resourceKey('document', tab.id) === key);
    const web = browserSession.tabs.find(tab => resourceKey('browser', tab.id) === key);
    const directory = directoryTabs.tabs.find(tab => resourceKey('directory', tab.id) === key);
    const interactive = scenes?.interactiveTabs?.find(tab => resourceKey('interactive', tab.id) === key);
    const descriptor = doc && !doc.draftId && (!doc.reference?.revision || !!doc.observation) ? JSON.stringify({ kind: doc.comparison ? 'comparison' : 'document', path: doc.absPath, relativeTo: doc.reference?.relativeTo, task: doc.reference?.task, comparison: doc.comparison,
      ...(doc.reference?.revision ? { revision: { ...doc.reference.revision, repositoryId: doc.observation?.sourceId } } : {}) })
      : web ? JSON.stringify({ kind: 'browser', url: web.url })
        : directory ? directoryRecentDescriptor(directory.reference)
          : interactive ? JSON.stringify({ kind: 'interactive', reference: interactive.reference, ...(interactive.title ? { title: interactive.title } : {}) }) : null;
    if (protectedLayout && layoutSession) {
      const current = layoutSession.snapshot().layout;
      if (descriptor) layoutSession.presentation(current.order, [descriptor, ...current.recent.filter(value => value !== descriptor)].slice(0, 16)); return;
    }
    setStored(current => {
      if (current.owner !== owner) return current;
      return { owner, value: { order: current.value.order, recent: descriptor ? [descriptor, ...current.value.recent.filter(value => value !== descriptor)].slice(0, 16) : current.value.recent } };
    });
  };
  const activate = (key: string) => {
    const item = resources.find(item => item.key === key);
    if (!item) { workbench.setActiveTab('launcher'); return; }
    if (item.kind === 'document') {
      workbench.setDocumentSession(current => activateDocumentTab(current, item.id)); workbench.setActiveTab('documents');
    } else if (item.kind === 'browser') {
      workbench.setBrowserSession(current => activateBrowserTab(current, item.id)); workbench.setActiveTab('browser');
    } else if (item.kind === 'directory') {
      workbench.setDirectoryTabSession(current => activateDirectoryTabState(current, item.id)); workbench.setActiveTab('directories');
    } else if (item.kind === 'conversation') scenes?.activateConversation(item.id);
    else if (item.kind === 'interactive') scenes?.activateInteractive?.(item.id);
    else workbench.setActiveTab('changes');
    remember(key);
  };
  const latest = useRef({ owner, active, order, activate }); latest.current = { owner, active, order, activate };
  const closing = useRef(new Set<string>());
  const close = async (key: string) => {
    const item = resources.find(item => item.key === key);
    if (!item) { activate(order.at(-1) ?? LAUNCHER_TAB); return; }
    const closeKey = JSON.stringify([owner, key]); if (closing.current.has(closeKey)) return;
    closing.current.add(closeKey);
    try {
      const draft = item.kind === 'document' ? documentSession.tabs.find(tab => tab.id === item.id) : undefined;
      const registry = resourceEditRegistry();
      if (draft?.draftId && draft.reference && registry && !await registry.flushDraft(draft.reference.workspaceId, draft.draftId)) return;
      if (item.kind === 'interactive' && !await scenes?.closeInteractive?.(item.id)) return;
      const next = resourceNeighbor(latest.current.owner === owner ? latest.current.order : order, key);
      if (item.kind === 'document') workbench.setDocumentSession(current => closeDocumentTab(current, item.id));
      else if (item.kind === 'browser') workbench.setBrowserSession(current => closeBrowserTab(current, item.id, createBrowserTabSession()));
      else if (item.kind === 'directory') workbench.setDirectoryTabSession(current => closeDirectoryTabState(current, item.id));
      else if (item.kind === 'conversation') scenes?.closeConversation(item.id);
      if (protectedLayout && layoutSession) {
        const current = layoutSession.snapshot().layout;
        layoutSession.presentation(current.order.filter(value => value !== key), current.recent);
      } else if (item.kind === 'comparison') setStored(current => ({ ...current, value: { ...current.value, order: current.value.order.filter(value => value !== key) } }));
      if (latest.current.owner === owner && latest.current.active === key) latest.current.activate(next);
    } finally { closing.current.delete(closeKey); }
  };
  return { resources: ordered, active, activate, close, recent: preferences.recent,
    launch: () => workbench.setActiveTab('launcher') };
}
