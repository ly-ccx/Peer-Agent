import path from 'node:path';
import { Worker } from 'node:worker_threads';
import signed from './signed-bundle.cjs';
import { fileURLToPath } from 'node:url';

import {
  CredentialHelperClient,
  createSubprocessCredentialTransport,
} from '@peer-agent/credential-helper';

const MODULE_DIRECTORY = path.dirname(fileURLToPath(import.meta.url));
const REPOSITORY_ROOT = path.resolve(MODULE_DIRECTORY, '../../../..');

function signedTransport(dataHome, timeoutMs) {
  const bundle = signed.production();
  // Defer verification until first use so a rejected binding can still be
  // surfaced by the startup UI without initializing a credential process.
  let transport;
  function create() {
    return createSubprocessCredentialTransport({
      dataHome, timeoutMs, explicitPath: bundle.resolve().helper,
      runner(_command, _args, { input, env, timeout, maxBuffer }) {
        const { helper, helperHash: hash } = bundle.resolve();
        const shared = new SharedArrayBuffer(maxBuffer + 8);
        const state = new Int32Array(shared, 0, 2);
        try {
          const worker = new Worker(new URL('./signed-helper-worker.cjs', import.meta.url), {
            env, workerData: { helper, hash, input, shared, deadline: Date.now() + timeout },
          });
          worker.on('error', () => {}); // Unavailable workers expire at the same bounded deadline.
          worker.unref();
          Atomics.wait(state, 0, 0, timeout);
          const result = Atomics.load(state, 0);
          if (result <= 0) throw signed.blocked();
          return { status: result - 1, stdout: Buffer.from(new Uint8Array(shared, 8, state[1])) };
        } finally {
          input.fill(0);
          new Uint8Array(shared, 8).fill(0);
        }
      },
    });
  }
  return { invoke(request) { return (transport ??= create()).invoke(request); } };
}

export function createDesktopCredentialClient({ dataHome, timeoutMs }) {
  if (process.platform === 'darwin' && process.execPath.endsWith('/Contents/MacOS/Peer Agent')) {
    return new CredentialHelperClient(signedTransport(dataHome, timeoutMs));
  }
  return new CredentialHelperClient(createSubprocessCredentialTransport({
    dataHome,
    timeoutMs,
    resourcesPath: typeof process.resourcesPath === 'string'
      ? process.resourcesPath
      : undefined,
    executablePath: process.execPath,
    repositoryRoot: REPOSITORY_ROOT,
    buildProfile: process.env.NODE_ENV === 'production' ? 'release' : 'debug',
  }));
}

export const createDesktopModelCredentialClient = createDesktopCredentialClient;
