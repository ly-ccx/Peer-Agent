// Load the repository's Classic collector without starting Electron or touching an app profile.
import { registerHooks } from 'node:module';
registerHooks({
  resolve(specifier, context, next) {
    const mocks = {
      electron: 'export default {}',
      './tool-result-factory.mjs': 'export const createFailedClientToolResult=null, createPermissionGrant=null, nowIso=null',
    };
    if (Object.hasOwn(mocks, specifier)) {
      return {url: 'data:text/javascript,' + encodeURIComponent(mocks[specifier]), shortCircuit: true};
    }
    return next(specifier, context);
  }
});
const { buildRolesSnapshotJs } = await import('../../../../apps/desktop/electron/main/runtime-gateway/local-browser-control-provider.mjs');
process.stdout.write(buildRolesSnapshotJs());
