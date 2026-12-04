import { setupElectronFixtureWindows } from '../electron/main/electron-test-window.cjs';
// Isolated smoke-test composition: production UI, preload, IPC and runtime.
// Never connects to the user's data home or running Peer instance.
import { app, BrowserWindow, ipcMain } from 'electron';
import { createRequire } from 'node:module';
import { readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import path from 'node:path';
import { createLocalToolHost } from '../electron/main/runtime-gateway/local-tool-host.mjs';
import { getApplicationShellTasks, disposeApplicationShellTasks } from '../electron/main/runtime-gateway/application-shell-tasks.mjs';
import { disposeApplicationShellConversation, disposeApplicationShellSessions } from '../electron/main/runtime-gateway/application-shell-sessions.mjs';
import { createRuntimeHostIpcRegistrations } from '../electron/main/ipc/register-runtime-host-ipc.mjs';

const home = process.env.PEER_BACKGROUND_SMOKE_HOME;
if (!home || process.env.PEER_AGENT_HOME !== home) throw new Error('Isolated test home required');
const createWindow = setupElectronFixtureWindows(app, BrowserWindow);
app.setPath('userData', home);
const desktop = fileURLToPath(new URL('../', import.meta.url));
const require = createRequire(new URL('../package.json', import.meta.url));
const { build } = createRequire(require.resolve('vite'))('esbuild');
const host = createLocalToolHost({ workspaceRoot: home, userDataPath: home, sessionStore: { getSession: () => ({ locale: 'en-US' }) } });
const manager = getApplicationShellTasks(home);
let denyNextStop = false;
let deferredStopMode = null;
let releaseStop = null;
let stopCalls = 0;
for (const owner of createRuntimeHostIpcRegistrations({
  shell: {
    openPath() {}, listEditors: () => [], setDefaultEditor() {},
    listTasks: host.listShellTasks, stopActiveTask: host.stopActiveShellTask,
    stopTask: async (id) => {
      stopCalls += 1;
      const mode = deferredStopMode;
      deferredStopMode = null;
      if (mode) await new Promise((resolve) => { releaseStop = resolve; });
      if (denyNextStop || mode === 'deny') { denyNextStop = false; return { stopped: false, reason: 'test_stop_denied' }; }
      // An acknowledgement alone deliberately leaves the real process running.
      if (mode === 'ack') return { stopped: true };
      return host.stopShellTask(id);
    },
    listPermissionRules: () => [], addPermissionRule() {},
  },
  clientTool: { execute() { throw new Error('Unused test port'); } },
})) owner.register(ipcMain);
ipcMain.on('settings:get-sync', (event) => { event.returnValue = {}; });

let callIndex = 0;
async function exec(command, source, runInBackground = false) {
  const toolCallId = `smoke-call-${++callIndex}`;
  const grant = {
    grantId: toolCallId,
    toolCallId,
    granted: true,
    duration: 'once',
    scope: 'local.shell.exec',
    reason: 'isolated_test',
    decidedAt: new Date().toISOString(),
  };
  const execution = await host.execute(
    {
      conversationId: source,
      call: {
        id: toolCallId,
        toolCallId,
        name: 'bash',
        capabilityId: 'local.shell.exec',
        arguments: { command, runInBackground },
      },
    },
    {
      conversationId: source,
      workspaceRoot: home,
      toolContext: { conversationId: source, workspacePath: home, mode: 'chat' },
      goalPlanStore: { listPlansByConversation: () => [{ status: 'executing' }] },
      localApproval: grant,
      requestPermission: async () => ({ granted: true, grant, reason: 'isolated_test' }),
      shellApprovalDecider: async () => ({ granted: true, reason: 'isolated_test' }),
      locale: 'en-US',
    },
  );
  const ok = execution?.result?.status === 'success' || execution?.result?.status === 'completed';
  return {
    success: ok,
    output: typeof execution?.result?.output === 'string'
      ? execution.result.output
      : JSON.stringify(execution?.result?.output ?? execution?.result?.error ?? ''),
    execution,
  };
}
globalThis.peerBackgroundSmoke = {
  async launch(source) {
    const code = "const h=require('node:http');const s=h.createServer((req,res)=>{console.log('request:'+req.url);res.end('managed-smoke-ok')});s.listen(0,'127.0.0.1',()=>console.log('PORT='+s.address().port))";
    const result = await exec(`${JSON.stringify(process.env.PEER_BACKGROUND_SMOKE_NODE)} -e ${JSON.stringify(code)}`, source, true);
    if (!result.success) throw new Error(result.output);
    return result.execution.result.outputPreview.backgroundTaskId;
  },
  list: () => manager.listTasks(),
  switchConversation: (source) => exec('printf switched', source),
  deleteSource: (source) => disposeApplicationShellConversation(home, source),
  denyStop: () => { denyNextStop = true; },
  deferStop: (mode) => { deferredStopMode = mode; },
  releaseStop: () => { releaseStop?.(); releaseStop = null; },
  stopCalls: () => stopCalls,
  stopDirect: (id) => host.stopShellTask(id),
  dispose: () => Promise.all([disposeApplicationShellTasks(home), disposeApplicationShellSessions(home)]),
};

// Do not await readiness at ESM top level: Electron waits for module evaluation
// before emitting ready, so that would deadlock the isolated test launcher.
app.whenReady().then(async () => {
  const result = await build({
    stdin: {
      contents: process.env.PEER_BACKGROUND_VISUAL_FIXTURE === '1'
        ? "import '../../scripts/background-runtime-ui-fixture';"
        : "import '../../scripts/background-tasks-ui-fixture';",
      loader: 'tsx', resolveDir: path.join(desktop, 'renderer/src'),
    }, bundle: true, write: false, format: 'iife', jsx: 'automatic', define: { 'process.env.NODE_ENV': '"production"' },
    plugins: [{ name: 'raw-imports', setup(builder) {
      builder.onResolve({ filter: /\?raw$/ }, args => ({ path: path.resolve(args.resolveDir, args.path.slice(0, -4)), namespace: 'raw' }));
      builder.onLoad({ filter: /.*/, namespace: 'raw' }, args => ({ contents: readFileSync(args.path, 'utf8'), loader: 'text' }));
    } }],
  });
  const assets = path.join(desktop, 'dist/assets');
  const css = readdirSync(assets).filter((name) => name.endsWith('.css')).map((name) => readFileSync(path.join(assets, name), 'utf8')).join('\n');
  const win = createWindow({ width: 1120, height: 850, show: true, webPreferences: {
    preload: path.join(desktop, 'electron/preload/preload.cjs'), contextIsolation: true, nodeIntegration: false,
  } });
  const html = `<html data-theme="dark"><meta charset="utf-8"><style>${css}</style><body><div id="root"></div><script>${result.outputFiles[0].text.replaceAll('</script', '<\\/script')}</script></body></html>`;
  const pageFile = path.join(home, 'background-smoke.html');
  writeFileSync(pageFile, html);
  await win.loadFile(pageFile);
}).catch((error) => { console.error(error); app.exit(1); });
