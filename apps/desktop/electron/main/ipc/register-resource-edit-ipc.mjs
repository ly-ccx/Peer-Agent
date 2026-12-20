const owner = (owner, register) => ({ owner, register });
export function createResourceEditIpcRegistrations({ edits, submissions }) {
  return [owner('resource-edit-ipc', (ipc) => {
    ipc.handle('resource-edit:open', (event, request) => edits.open(event.sender, request));
    ipc.handle('resource-edit:resume', (event, request) => edits.resume(event.sender, request));
    ipc.handle('resource-edit:cancel-open', (event, requestId) => edits.cancelOpen(event.sender, requestId));
    ipc.handle('resource-edit:read', (event, handle) => edits.read(event.sender, handle));
    ipc.handle('resource-edit:acquire', (event, request) => edits.acquire(event.sender, request));
    ipc.handle('resource-edit:save', (event, request) => edits.save(event.sender, request));
    ipc.handle('resource-edit:discard', (event, request) => edits.discard(event.sender, request));
    ipc.handle('resource-edit:close', (event, handle) => edits.close(event.sender, handle));
    ipc.handle('resource-edit:list', (event, request) => edits.list(event.sender, request));
    ipc.handle('resource-edit:history', (event, request) => edits.history(event.sender, request));
    ipc.handle('resource-edit:snapshot', (event, request) => edits.readSnapshot(event.sender, request));
    ipc.handle('resource-edit:cleanup', (event, request) => edits.cleanup(event.sender, request));
    ipc.handle('resource-edit:archive', (event, request) => edits.archive(event.sender, request));
    ipc.handle('resource-edit:clear-delivery', (event, request) => edits.clearDelivery(event.sender, request));
    ipc.handle('resource-edit:submit', (event, request) => submissions.submit(event.sender, request));
    ipc.handle('resource-edit:continue-submission', (event, request) => submissions.continueSubmission(event.sender, request));
    ipc.handle('resource-edit:operation-status', (event, request) => submissions.operationStatus(event.sender, request));
    ipc.handle('resource-edit:reconcile-submission', (event, request) => submissions.reconcileSubmission(event.sender, request));
    ipc.handle('resource-edit:cancel-submission', (event, request) => submissions.cancelSubmission(event.sender, request));
    ipc.handle('resource-edit:decide-submission-permission', (event, request) => submissions.decideSubmissionPermission(event.sender, request));
    ipc.handle('resource-edit:execution', (event, request) => submissions.readExecution(event.sender, request));
    ipc.handle('resource-edit:submission', (event, request) => submissions.readSubmission(event.sender, request));
    return () => edits.dispose();
  })];
}

export function createCoreResourceEditBridge({ bridge, trustedWindowRegistry, resourceWindowController, senderIdOf, windowIdOf }) {
  const trackedSenders = new WeakSet();
  function envelope(sender, request) {
    if (sender && !trackedSenders.has(sender) && typeof sender.once === 'function') {
      trackedSenders.add(sender);
      const sid = senderIdOf(sender);
      sender.once('destroyed', () => { if (bridge.isAvailable()) void bridge.resourceEditReleaseSender({ senderId: sid }).catch(() => {}); });
    }
    const role = trustedWindowRegistry.getRole(sender) || 'unknown';
    let nativeReference;
    let nativeSourceCurrent;
    if (role === 'resource' && request?.source?.kind === 'native') {
      nativeSourceCurrent = resourceWindowController.isEditingSourceCurrent(sender, request.source);
      nativeReference = resourceWindowController.bootstrap(sender)?.context?.resource?.reference;
    }
    return {
      senderId: senderIdOf(sender), senderRole: role, windowId: windowIdOf(sender),
      ...(nativeReference ? { nativeReference } : {}),
      ...(nativeSourceCurrent !== undefined ? { nativeSourceCurrent } : {}),
      request,
    };
  }
  return {
    edits: Object.freeze({
      open: (s, r) => bridge.resourceEditOpen(envelope(s, r)),
      resume: (s, r) => bridge.resourceEditResume(envelope(s, r)),
      cancelOpen: (s, r) => bridge.resourceEditCancelOpen(envelope(s, r)),
      read: (s, r) => bridge.resourceEditRead(envelope(s, r)),
      acquire: (s, r) => bridge.resourceEditAcquire(envelope(s, r)),
      save: (s, r) => bridge.resourceEditSave(envelope(s, r)),
      discard: (s, r) => bridge.resourceEditDiscard(envelope(s, r)),
      close: (s, r) => bridge.resourceEditClose(envelope(s, r)),
      list: (s, r) => bridge.resourceEditList(envelope(s, r)),
      history: (s, r) => bridge.resourceEditHistory(envelope(s, r)),
      readSnapshot: (s, r) => bridge.resourceEditSnapshot(envelope(s, r)),
      cleanup: (s, r) => bridge.resourceEditCleanup(envelope(s, r)),
      archive: (s, r) => bridge.resourceEditArchive(envelope(s, r)),
      clearDelivery: (s, r) => bridge.resourceEditClearDelivery(envelope(s, r)),
      dispose: () => {},
    }),
    submissions: Object.freeze({
      submit: (s, r) => bridge.resourceEditSubmit(envelope(s, r)),
      continueSubmission: (s, r) => bridge.resourceEditContinueSubmission(envelope(s, r)),
      operationStatus: (s, r) => bridge.resourceEditOperationStatus(envelope(s, r)),
      reconcileSubmission: (s, r) => bridge.resourceEditReconcileSubmission(envelope(s, r)),
      cancelSubmission: (s, r) => bridge.resourceEditCancelSubmission(envelope(s, r)),
      decideSubmissionPermission: (s, r) => bridge.resourceEditDecideSubmissionPermission(envelope(s, r)),
      readExecution: (s, r) => bridge.resourceEditExecution(envelope(s, r)),
      readSubmission: (s, r) => bridge.resourceEditSubmission(envelope(s, r)),
    }),
  };
}
