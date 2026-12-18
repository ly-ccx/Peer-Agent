import { randomUUID } from 'node:crypto';

function assertFunction(value, label) {
  if (typeof value !== 'function') throw new TypeError(`${label} must be a function`);
  return value;
}

function owner(ownerName, register) {
  return Object.freeze({ owner: ownerName, register });
}

export function createSettingsIpcRegistrations({
  settings, modelRouting, permissions, bridge, hostMeta, chooseExportDir, chooseImportDir, onLocaleUpdated,
} = {}) {
  if (bridge) {
    settings ||= {
      get: bridge.getSettings, getSyncMirror: bridge.getSettingsSyncMirror,
      update: bridge.updateSettings, getDeveloperSettings: bridge.getDeveloperSettings,
      updateDeveloperSettings: bridge.updateDeveloperSettings, resetDeveloperSettings: bridge.resetDeveloperSettings,
      diagnostics: () => bridge.getDeveloperDiagnostics(hostMeta || {}),
      exportSettings: async () => { const d = await chooseExportDir?.(); return d ? bridge.exportSettings(d) : { canceled: true, exported: [] }; },
      importSettings: async () => { const d = await chooseImportDir?.(); return d ? bridge.importSettings(d) : { canceled: true, imported: [] }; },
      updateLocale: async (p) => {
        const s = await bridge.setLocale({ locale: p?.locale, resourcesRoot: hostMeta?.resourcesRoot, workspaceRoot: hostMeta?.workspaceRoot });
        onLocaleUpdated?.(s);
        return s;
      },
    };
    modelRouting ||= { get: bridge.modelRoutingGet, update: bridge.modelRoutingUpdate, preview: bridge.modelRoutingPreview };
    if (!permissions) {
      const grant = (payload, granted) => {
        const g = {
          grantId: randomUUID(), toolCallId: payload.toolCallId, granted,
          duration: granted ? (payload.duration || 'once') : 'denied',
          scope: payload.scope || 'client_session', decidedAt: new Date().toISOString(),
        };
        bridge.resolvePermissionGrant(payload.toolCallId, g);
        return g;
      };
      permissions = { approve: (p) => grant(p, true), deny: (p) => grant(p, false) };
    }
  }
  const getSettings = assertFunction(settings?.get, 'settings.get');
  const getSyncMirror = assertFunction(settings?.getSyncMirror, 'settings.getSyncMirror');
  const updateSettings = assertFunction(settings?.update, 'settings.update');
  const exportSettings = assertFunction(settings?.exportSettings, 'settings.exportSettings');
  const importSettings = assertFunction(settings?.importSettings, 'settings.importSettings');
  const getDeveloperSettings = assertFunction(
    settings?.getDeveloperSettings,
    'settings.getDeveloperSettings',
  );
  const updateDeveloperSettings = assertFunction(
    settings?.updateDeveloperSettings,
    'settings.updateDeveloperSettings',
  );
  const resetDeveloperSettings = assertFunction(
    settings?.resetDeveloperSettings,
    'settings.resetDeveloperSettings',
  );
  const getDiagnostics = assertFunction(settings?.diagnostics, 'settings.diagnostics');
  const updateLocale = assertFunction(settings?.updateLocale, 'settings.updateLocale');
  const approvePermission = assertFunction(permissions?.approve, 'permissions.approve');
  const denyPermission = assertFunction(permissions?.deny, 'permissions.deny');
  const getModelRouting = assertFunction(
    modelRouting?.get ?? settings?.describeModelRouting,
    'modelRouting.get',
  );
  const updateModelRouting = assertFunction(
    modelRouting?.update ?? settings?.updateModelRouting,
    'modelRouting.update',
  );
  const previewModelRouting = assertFunction(
    modelRouting?.preview ?? settings?.previewModelRouting,
    'modelRouting.preview',
  );

  return Object.freeze([
    owner('settings-ipc', (ipc) => {
      ipc.handle('settings:get', () => getSettings());
      ipc.handle('settings:update', (_event, partial) => updateSettings(partial));
      // ADR 165 §2 / §3.3: strict 3-field read-only memory mirror (appearance, locale, shortcuts).
      // Zero disk I/O and zero blocking RPC.
      ipc.on('settings:get-sync', (event) => {
        event.returnValue = getSyncMirror();
      });
      ipc.handle('settings:export', () => exportSettings());
      ipc.handle('settings:import', () => importSettings());
    }),
    owner('model-routing-ipc', (ipc) => {
      ipc.handle('model-routing:get', () => getModelRouting());
      ipc.handle('model-routing:update', (_event, partial) => updateModelRouting(partial));
      ipc.handle('model-routing:preview', () => previewModelRouting());
    }),
    owner('developer-settings-ipc', (ipc) => {
      ipc.handle('developer-settings:get', () => getDeveloperSettings());
      ipc.handle('developer-settings:update', (_event, partial) => updateDeveloperSettings(partial));
      ipc.handle('developer-settings:reset', () => resetDeveloperSettings());
      ipc.handle('developer-settings:diagnostics', () => getDiagnostics());
    }),
    owner('locale-ipc', (ipc) => {
      ipc.handle('locale:set', (_event, payload) => updateLocale(payload));
    }),
    owner('permission-ipc', (ipc) => {
      ipc.handle('permission:approve', (_event, payload) => approvePermission(payload));
      ipc.handle('permission:deny', (_event, payload) => denyPermission(payload));
    }),
  ]);
}
