import { projectModelRoutingMenuOption } from '@peer-agent/protocol';
import { resolveRoleRoute } from '../host-runtime/index.mjs';

const ROLES = ['project_agent', 'session_worker', 'verifier', 'explorer', 'visual_verifier', 'memory_curator', 'objective_probe', 'compactor'];

/** Cheap read projection using the routing kernel, without reading the usage ledger. */
export function projectBotModelViews({ providers = [], routing, projectPolicy } = {}) {
  const views = {};
  const worker = resolveRoleRoute({ role: 'session_worker', providers, routing, projectPolicy });
  for (const role of ROLES) {
    const input = { role, providers, routing, projectPolicy,
      workerModelProviderId: worker.ok ? worker.selection.modelProviderId : null };
    const route = resolveRoleRoute(input);
    views[role] = {
      resolution: route.ok
        ? { ok: true, selection: route.selection, source: route.source, ...(role === 'verifier' ? { sameFamilyAsWorker: route.sameFamilyAsWorker } : {}) }
        : { ok: false, reason: route.reason, missing: route.missing },
      eligibleModelIds: providers.filter(provider => resolveRoleRoute({ ...input,
        projectPolicy: { ...projectPolicy, overrides: { ...projectPolicy?.overrides, [role]: { mode: 'fixed', modelProviderId: provider.id } } },
      }).ok).map(provider => provider.id),
    };
  }
  return views;
}

/** A Main-owned catalogue made only from the stores' public routing data. */
export function createBotModelDirectory({ listModels, readRouting, revision = () => undefined, clock = Date.now }) {
  let catalogue;
  function load() {
    const before = revision();
    const now = clock();
    if (before !== undefined && catalogue?.revision === before && now < catalogue.expires) return catalogue;
    const providers = listModels().filter(model => model.enabled !== false);
    const routing = readRouting();
    const options = providers.map(projectModelRoutingMenuOption).filter(Boolean);
    const expires = providers.reduce((deadline, model) => {
      const expiry = model.oauthStatus?.status === 'connected' ? Date.parse(model.oauthStatus.expiresAt) : NaN;
      return Number.isFinite(expiry) ? Math.min(expiry, deadline) : deadline;
    }, Infinity);
    const next = { revision: before, providers, routing, options, expires, views: new Map() };
    catalogue = before !== undefined && revision() === before ? next : undefined;
    return next;
  }
  return {
    invalidate() { catalogue = undefined; },
    project(projectPolicy) {
      const { options, providers, routing, views } = load();
      const key = JSON.stringify(projectPolicy ?? null);
      let modelViews = views.get(key);
      if (!modelViews) {
        modelViews = projectBotModelViews({ providers, routing, projectPolicy });
        views.set(key, modelViews);
        if (views.size > 64) views.delete(views.keys().next().value);
      }
      return { modelOptions: options, modelViews };
    },
  };
}
