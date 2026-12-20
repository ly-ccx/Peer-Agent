function owner(owner, register) { return Object.freeze({ owner, register }); }
export function createInteractiveResultsIpcRegistrations({ interactiveResults }) {
  return [owner('interactive-results-ipc', (ipc) => {
    ipc.handle('interactive-results:open', (event, request) => interactiveResults.open(event.sender, request));
    ipc.handle('interactive-results:cancel-open', (event, request) => interactiveResults.cancelOpen(event.sender, request));
    ipc.handle('interactive-results:read-state', (event, request) => interactiveResults.readState(event.sender, request));
    ipc.handle('interactive-results:read-versions', (event, request) => interactiveResults.readVersions(event.sender, request));
    ipc.handle('interactive-results:open-version', (event, request) => interactiveResults.openVersion(event.sender, request));
    ipc.handle('interactive-results:acquire', (event, request) => interactiveResults.acquire(event.sender, request));
    ipc.handle('interactive-results:save', (event, request) => interactiveResults.save(event.sender, request));
    ipc.handle('interactive-results:release', (event, request) => interactiveResults.release(event.sender, request));
    ipc.handle('interactive-results:prepare-followup', (event, request) => interactiveResults.prepareFollowup(event.sender, request));
    ipc.handle('interactive-results:prepare-draft', (event, request) => interactiveResults.prepareDraft(event.sender, request));
    return () => interactiveResults.dispose();
  }), owner('resource-presentation-ipc', (ipc) => {
    ipc.handle('resource-presentation:read-layout', (event, request) => interactiveResults.readLayout(event.sender, request));
    ipc.handle('resource-presentation:write-layout', (event, request) => interactiveResults.writeLayout(event.sender, request));
  })];
}

export function createCoreInteractiveResultsService({
  bridge, trustedWindowRegistry, getResourceWindowController, resourceFeedbackPreparation, senderIdOf,
}) {
  const trackedSenders = new WeakSet();
  function envelope(sender, request) {
    if (sender && !trackedSenders.has(sender)) {
      trackedSenders.add(sender);
      const sid = senderIdOf(sender);
      const release = () => { if (bridge.isAvailable()) void bridge.interactiveResultsReleaseSender({ senderId: sid }).catch(() => {}); };
      sender.on?.('did-start-navigation', (_e, _u, inPlace, mainFrame) => { if (!inPlace && mainFrame === true) release(); });
      sender.on?.('render-process-gone', release);
      sender.once?.('destroyed', release);
    }
    const role = trustedWindowRegistry.getRole(sender) || 'unknown';
    const native = role === 'resource' ? getResourceWindowController()?.interactiveBinding?.(sender) : null;
    const nativeReference = native?.ok && native.context?.resource?.kind === 'interactive' ? native.context.resource.reference : undefined;
    return { senderId: senderIdOf(sender), senderRole: role, ...(nativeReference ? { nativeReference } : {}), request };
  }
  return Object.freeze({
    open: (s, r) => bridge.interactiveResultsOpen(envelope(s, r)),
    cancelOpen: (s, r) => bridge.interactiveResultsCancelOpen(envelope(s, r)),
    readState: (s, r) => bridge.interactiveResultsReadState(envelope(s, r)),
    readVersions: (s, r) => bridge.interactiveResultsReadVersions(envelope(s, r)),
    async openVersion(sender, request) {
      if (trustedWindowRegistry.getRole(sender) !== 'resource') return { ok: false, code: 'interactive_navigation_unavailable' };
      const resolved = await bridge.interactiveResultsOpenVersion(envelope(sender, request));
      if (!resolved?.ok || !resolved.reference) return resolved ?? { ok: false, code: 'interactive_version_open_failed' };
      const rwc = getResourceWindowController();
      const sourceSender = rwc?.interactiveBinding(sender)?.sourceSender;
      if (!sourceSender || trustedWindowRegistry.getRole(sourceSender) !== 'main' || sourceSender.isDestroyed?.() === true) {
        return { ok: false, code: 'interactive_view_stale' };
      }
      const opened = await rwc.open(sourceSender, { resource: { kind: 'interactive', reference: resolved.reference } });
      return opened?.ok ? { ok: true, reference: resolved.reference } : { ok: false, code: 'interactive_version_open_failed' };
    },
    acquire: (s, r) => bridge.interactiveResultsAcquire(envelope(s, r)),
    save: (s, r) => bridge.interactiveResultsSave(envelope(s, r)),
    release: (s, r) => bridge.interactiveResultsRelease(envelope(s, r)),
    prepareFollowup: (s, r) => bridge.interactiveResultsPrepareFollowup(envelope(s, r)),
    async prepareDraft(sender, request) {
      const role = trustedWindowRegistry.getRole(sender);
      if (!['main', 'resource'].includes(role)) return { ok: false, code: 'interactive_scope_denied' };
      const resolved = await bridge.interactiveResultsPrepareDraft(envelope(sender, request));
      if (!resolved?.ok || !resolved.feedback) return resolved ?? { ok: false, code: 'interactive_draft_unconfirmed' };
      const sourceSender = role === 'main' ? sender : getResourceWindowController()?.interactiveBinding(sender)?.sourceSender;
      if (!sourceSender || trustedWindowRegistry.getRole(sourceSender) !== 'main' || sourceSender.isDestroyed?.() === true) {
        return { ok: false, code: 'interactive_draft_source_unavailable' };
      }
      const prepared = await resourceFeedbackPreparation.prepare({
        sourceSender, identity: resolved.identity, feedback: resolved.feedback,
        isCurrent: () => trustedWindowRegistry.getRole(sourceSender) === 'main' && sourceSender.isDestroyed?.() !== true,
      });
      return prepared?.ok && prepared.id === resolved.feedback.id ? { ok: true, followupId: resolved.followupId } : { ok: false, code: 'interactive_draft_unconfirmed' };
    },
    readLayout: (s, r) => bridge.resourcePresentationReadLayout(envelope(s, r)),
    writeLayout: (s, r) => bridge.resourcePresentationWriteLayout(envelope(s, r)),
    prepareResource: (resource) => bridge.interactiveResultsPrepareResource({ resource }),
    listWindows: (owner) => bridge.interactiveResultsWindowHistoryList({ owner }),
    findWindow: async (id, owner) => (await bridge.interactiveResultsWindowHistoryFind({ id, owner }))?.entry ?? null,
    saveWindow: async (context, _scope, recoveryId) => {
      const res = await bridge.interactiveResultsWindowHistorySave({ context, recoveryId });
      return res?.ownerReplaced ? { id: null, ownerReplaced: true } : (res?.id ?? null);
    },
    removeWindow: async (id, owner) => (await bridge.interactiveResultsWindowHistoryRemove({ id, owner }))?.ok === true,
    hasOwnerReplacement: () => false,
    dispose: () => {},
  });
}
