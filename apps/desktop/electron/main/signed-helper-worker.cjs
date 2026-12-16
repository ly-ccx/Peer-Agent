// Keep the synchronous credential transport, but authenticate the running Mach-O
// before writing the request. No credential material is ever placed in argv.
const { workerData } = require('node:worker_threads');
const { spawn } = require('node:child_process');
const { loaded } = require('./signed-bundle.cjs');
const { helper, hash, input, deadline, shared } = workerData;
const state = new Int32Array(shared, 0, 2);
const output = Buffer.from(shared, 8);
let size = 0;
let failed = false;
function finish(status) {
  Atomics.store(state, 1, size);
  Atomics.store(state, 0, status);
  Atomics.notify(state, 0);
}
try {
  const child = spawn(helper, [], {
    stdio: ['pipe', 'pipe', 'ignore'], timeout: Math.max(1, deadline - Date.now()), killSignal: 'SIGKILL',
  });
  child.once('error', () => { failed = true; });
  child.stdin.on('error', () => { failed = true; });
  child.stdout.on('data', chunk => {
    if (size + chunk.length > output.length) {
      failed = true;
      child.kill('SIGKILL');
      return;
    }
    size += chunk.copy(output, size);
  });
  child.once('close', code => finish(failed || code == null ? -1 : code + 1));
  try {
    loaded(child.pid, hash);
    if (Date.now() >= deadline) throw Error();
    child.stdin.end(input);
  } catch {
    failed = true;
    child.kill('SIGKILL');
  }
} catch { finish(-1); }
