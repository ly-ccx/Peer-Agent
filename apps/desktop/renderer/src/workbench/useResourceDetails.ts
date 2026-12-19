import { useCallback, useLayoutEffect, useRef, useState } from 'react';
import type { WorkbenchTabId } from './workbenchTabState';
import { findDocumentTab, type DocumentSessionState, type DocumentTabSession } from './documentSessionState';
import { directoryTabKey, type DirectoryTabSession, type DirectoryTabState } from './directoryTabSessionState';
import type { BrowserSessionState } from './browserSessionState';
import { descendResourceDetail, sameResourceDetail, type ResourceDetailDescriptor, type ResourceDetailRef } from './resourceDetailState';

type OpenedResource =
  | { readonly mode: 'documents'; readonly tab: DocumentTabSession }
  | { readonly mode: 'directories'; readonly tab: DirectoryTabSession }
  | { readonly mode: 'browser'; readonly id: string };

interface ResourceSessions {
  readonly documents: DocumentSessionState;
  readonly directories: DirectoryTabState;
  readonly browser: BrowserSessionState;
}

interface ResourceReturn {
  readonly opened: OpenedResource;
  readonly depth: number;
  readonly id?: string;
}

interface Navigation {
  readonly trail: readonly ResourceDetailDescriptor[];
  readonly resource: ResourceReturn | null;
}

const EMPTY: Navigation = { trail: [], resource: null };

function openedTabId(opened: OpenedResource, sessions: ResourceSessions): string | undefined {
  switch (opened.mode) {
    case 'documents': return findDocumentTab(sessions.documents.tabs, opened.tab)?.id;
    case 'directories': return sessions.directories.tabs.find(tab => directoryTabKey(tab) === directoryTabKey(opened.tab))?.id;
    case 'browser': return opened.id;
  }
}

export function useResourceDetails(ports: {
  readonly workspaceId: string | null; readonly conversationId: string | null;
  readonly ready: boolean; readonly visible: boolean; readonly sessions: ResourceSessions;
  readonly activeTab: WorkbenchTabId; readonly setTab: (tab: WorkbenchTabId) => void; readonly reveal: () => void;
}) {
  const latest = useRef(ports); latest.current = ports;
  const [target, bindDetailTarget] = useState<HTMLDivElement | null>(null);
  const [navigation, setNavigation] = useState(EMPTY);
  const lastResource = useRef<WorkbenchTabId>('launcher');
  const owner = JSON.stringify([ports.workspaceId, ports.conversationId]);
  const previousOwner = useRef(owner);
  const sameOwner = previousOwner.current === owner;
  if (!sameOwner) {
    previousOwner.current = owner;
    lastResource.current = 'launcher';
    setNavigation(EMPTY);
  }
  if (ports.ready && ports.activeTab !== 'details') lastResource.current = ports.activeTab;
  const { trail, resource } = sameOwner ? navigation : EMPTY;
  const detail = trail.at(-1) ?? null;
  const detailActive = ports.ready && ports.activeTab === 'details' && !!detail;
  const effectiveTab = ports.activeTab === 'details' && !detailActive ? 'launcher' : ports.activeTab;

  // Resolve once against the committed sessions, including opens that deduplicate to an existing tab.
  // After binding the ID, closing and reopening the same path cannot inherit the return.
  const resourceId = resource && (resource.id ?? openedTabId(resource.opened, ports.sessions));
  const session = resource && ports.sessions[resource.opened.mode];
  const resourceExists = !!resourceId && !!session?.tabs.some(tab => tab.id === resourceId);
  const detailParent = ports.visible && detailActive ? trail.at(-2) ?? null : null;
  const resourceParent = ports.ready && ports.visible && resource && resourceExists
    && ports.activeTab === resource.opened.mode && session?.activeTabId === resourceId ? trail[resource.depth] ?? null : null;
  const backDepth = detailParent ? trail.length - 2 : resourceParent ? resource!.depth : null;
  const latestNavigation = useRef({ detail, trail, backDepth }); latestNavigation.current = { detail, trail, backDepth };

  useLayoutEffect(() => {
    if (effectiveTab !== ports.activeTab) ports.setTab(effectiveTab);
  }, [effectiveTab, ports.activeTab, ports.setTab]);
  useLayoutEffect(() => {
    if (!ports.visible || !ports.ready) {
      setNavigation(previous => previous.resource || previous.trail.length > 1
        ? { trail: previous.trail.slice(-1), resource: null } : previous);
    } else if (resource && (!resourceExists || !resource.id)) {
      setNavigation(previous => previous.resource !== resource ? previous : {
        trail: previous.trail,
        resource: resourceExists && resourceId ? { ...resource, id: resourceId } : null,
      });
    }
  }, [ports.visible, ports.ready, resource, resourceExists, resourceId]);

  const showDetails = useCallback((next: ResourceDetailDescriptor, source?: ResourceDetailRef) => {
    const { ready, workspaceId, visible, activeTab, setTab, reveal } = latest.current;
    if (!ready || next.target.workspaceId !== workspaceId) return;
    const current = latestNavigation.current.detail;
    const descend = visible && activeTab === 'details' && !!current?.restore && sameResourceDetail(current.target, source);
    setNavigation(previous => ({
      trail: descend ? descendResourceDetail(previous.trail, next) : [next],
      resource: null,
    }));
    if (!visible || activeTab !== 'details') { setTab('details'); reveal(); }
  }, []);
  const updateDetailTitle = useCallback((target: ResourceDetailRef, title: string, badge?: string) => {
    setNavigation(previous => {
      const entry = previous.trail.at(-1);
      if (!entry || (entry.title === title && entry.badge === badge) || !sameResourceDetail(entry.target, target)) return previous;
      const next: ResourceDetailDescriptor = badge === undefined
        ? { target: entry.target, title, ...(entry.restore ? { restore: entry.restore } : {}) }
        : { ...entry, title, badge };
      return { ...previous, trail: [...previous.trail.slice(0, -1), next] };
    });
  }, []);
  const clearDetail = useCallback(() => {
    setNavigation(EMPTY);
    if (latest.current.activeTab === 'details') latest.current.setTab(lastResource.current);
  }, []);
  const bindResourceReturn = useCallback((opened: OpenedResource, source?: ResourceDetailRef) => {
    const { visible, activeTab } = latest.current;
    const { detail, trail } = latestNavigation.current;
    const parent = trail.at(-2)?.target;
    const fromReplyEvidence = detail?.target.kind === 'evidence' && parent?.kind === 'reply'
      && detail.target.replyId === parent.replyId;
    const fromDetail = visible && activeTab === 'details' && sameResourceDetail(detail?.target, source);
    const replyWebLink = opened.mode === 'browser' && (detail?.target.kind === 'reply' || fromReplyEvidence);
    if (!fromDetail || replyWebLink) {
      setNavigation(previous => previous.resource ? { ...previous, resource: null } : previous);
      return;
    }
    // Evidence opened within a reply is an intermediate read. Its file returns to that reply.
    setNavigation(previous => ({ ...previous, resource: { opened, depth: trail.length - (fromReplyEvidence ? 2 : 1) } }));
  }, []);
  const back = useCallback(() => {
    const { backDepth, trail, detail } = latestNavigation.current;
    if (backDepth === null) return;
    const destination = trail[backDepth]!;
    latestNavigation.current.backDepth = null;
    setNavigation({ trail: trail.slice(0, backDepth + 1), resource: null });
    if (destination !== detail) destination.restore?.();
    if (latest.current.activeTab !== 'details') {
      latest.current.setTab('details');
      latest.current.reveal();
    }
  }, []);
  return {
    detailTarget: target, bindDetailTarget, detail, detailActive, effectiveTab,
    detailsVisible: ports.visible && detailActive, clearDetail, showDetails, updateDetailTitle, bindResourceReturn,
    detailParent: detailParent?.target ?? null, returnDetail: resourceParent?.target ?? null, back,
  };
}
