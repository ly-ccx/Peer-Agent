function assertFunction(value, label) {
  if (typeof value !== 'function') throw new TypeError(`${label} must be a function`);
  return value;
}

function owner(ownerName, register) {
  return Object.freeze({ owner: ownerName, register });
}

export function createFileAccessIpcRegistrations({ fileAccess, requestDocumentPreview } = {}) {
  const ports = {
    getGitDiff: assertFunction(fileAccess?.getGitDiff, 'fileAccess.getGitDiff'),
    getGitRangeDiff: assertFunction(fileAccess?.getGitRangeDiff, 'fileAccess.getGitRangeDiff'),
    listGitBranches: assertFunction(fileAccess?.listGitBranches, 'fileAccess.listGitBranches'),
    createGitBranch: assertFunction(fileAccess?.createGitBranch, 'fileAccess.createGitBranch'),
    exists: assertFunction(fileAccess?.exists, 'fileAccess.exists'),
    readDirectory: assertFunction(fileAccess?.readDirectory, 'fileAccess.readDirectory'),
    watchDirectories: assertFunction(
      fileAccess?.watchDirectories,
      'fileAccess.watchDirectories',
    ),
    readFile: assertFunction(fileAccess?.readFile, 'fileAccess.readFile'),
    readImageDataUrl: assertFunction(fileAccess?.readImageDataUrl, 'fileAccess.readImageDataUrl'),
    writeFile: assertFunction(fileAccess?.writeFile, 'fileAccess.writeFile'),
    mkdir: assertFunction(fileAccess?.mkdir, 'fileAccess.mkdir'),
    dispose: assertFunction(fileAccess?.dispose, 'fileAccess.dispose'),
  };

  const requestPreview = assertFunction(requestDocumentPreview, 'requestDocumentPreview');
  const previewContext = (event, payload) => ({ sender: event.sender, token: payload.previewToken });
  return Object.freeze([
    owner('file-access-ipc', (ipc) => {
      ipc.handle('git:diff', (event, payload) => payload?.previewToken === undefined
        ? ports.getGitDiff(payload) : ports.getGitDiff(payload, previewContext(event, payload)));
      ipc.handle('git:diff-range', (_event, payload) => ports.getGitRangeDiff(payload));
      ipc.handle('git:list-branches', (_event, payload) => ports.listGitBranches(payload));
      ipc.handle('git:create-branch', (_event, payload) => ports.createGitBranch(payload));
      ipc.handle('fs:exists', (_event, payload) => ports.exists(payload));
      ipc.handle('fs:read-dir', (_event, payload) => ports.readDirectory(payload));
      ipc.handle('fs:watch-dirs', (event, payload) => (
        ports.watchDirectories(event.sender, payload)
      ));
      ipc.handle('file:request-preview', (event, payload) => requestPreview(event.sender, payload));
      ipc.handle('file:read', (event, payload) => payload?.previewToken === undefined
        ? ports.readFile(payload) : ports.readFile(payload, undefined, previewContext(event, payload)));
      ipc.handle('file:read-image-data-url', (event, payload) => payload?.previewToken === undefined
        ? ports.readImageDataUrl(payload) : ports.readImageDataUrl(payload, undefined, previewContext(event, payload)));
      ipc.handle('file:write', (_event, payload) => ports.writeFile(payload));
      ipc.handle('fs:mkdir', (_event, payload) => ports.mkdir(payload));
      return () => ports.dispose();
    }),
  ]);
}

export function createCoreFileAccessService({ bridge, senderIdOf }) {
  const trackedFsWatchSenders = new WeakSet();
  return Object.freeze({
    getGitDiff: (p, ctx) => bridge.gitDiff({ ...(p || {}), ...(ctx?.sender ? { senderId: senderIdOf(ctx.sender) } : {}) }),
    getGitRangeDiff: (p) => bridge.gitDiffRange(p ?? {}),
    listGitBranches: (p) => bridge.gitListBranches(p ?? {}),
    createGitBranch: (p) => bridge.gitCreateBranch(p ?? {}),
    exists: (p) => bridge.fsExists(p ?? {}),
    readDirectory: (p) => bridge.fsReadDir(p ?? {}),
    watchDirectories: (sender, p) => {
      const senderId = senderIdOf(sender);
      if (sender && !trackedFsWatchSenders.has(sender) && typeof sender.once === 'function') {
        trackedFsWatchSenders.add(sender);
        sender.once('destroyed', () => {
          if (bridge.isAvailable()) void bridge.fsWatchDirs({ senderId, dirs: [] }).catch(() => {});
        });
      }
      return bridge.fsWatchDirs({ ...(p || {}), senderId });
    },
    readFile: (p, _opts, ctx) => bridge.fileRead({ ...(p || {}), ...(ctx?.sender ? { senderId: senderIdOf(ctx.sender) } : {}) }),
    readImageDataUrl: (p, _opts, ctx) => bridge.fileReadImageDataUrl({ ...(p || {}), ...(ctx?.sender ? { senderId: senderIdOf(ctx.sender) } : {}) }),
    writeFile: (p) => bridge.fileWrite(p ?? {}),
    mkdir: (p) => bridge.fsMkdir(p ?? {}),
    searchWorkspaceFiles: (p) => bridge.workspaceSearchFiles(p ?? {}),
    dispose: () => {},
  });
}
