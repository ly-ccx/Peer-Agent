import { Worker } from 'node:worker_threads';

/** This host owns credential lookup through worker exit, independently of the draft. */
export function createPredictionCredentialResolver({ configFile, dataHome }) {
  let draining;
  return async (provider, signal) => {
    if (signal?.aborted) throw new Error('CANCELLED');
    // Draft changes may arrive faster than a helper can exit. Serialize those
    // lookups without reusing credentials from an earlier config snapshot.
    if (draining) await waitForCaller(draining, signal);
    if (signal?.aborted) throw new Error('CANCELLED');
    if (draining) throw new Error('CREDENTIAL_UNAVAILABLE');

    let result;
    const worker = new Worker(new URL('./credential-worker.mjs', import.meta.url), {
      workerData: { provider, configFile, dataHome },
    });
    worker.once('message', message => { result = message; });
    worker.once('error', () => { result = undefined; });
    // Never terminate this worker. Its synchronous, time-bounded credential
    // transaction holds a directory lock under this same process PID.
    draining = new Promise(resolve => worker.once('exit', code => {
      draining = undefined;
      resolve(code === 0 ? result : undefined);
    }));
    const message = await waitForCaller(draining, signal);
    if (!message?.ok) throw new Error(message ? `CREDENTIAL_UNAVAILABLE:${message.code}` : 'CREDENTIAL_UNAVAILABLE');
    return message.value;
  };
}

function waitForCaller(completion, signal) {
  if (!signal) return completion;
  return new Promise((resolve, reject) => {
    const abort = () => {
      signal.removeEventListener('abort', abort);
      reject(new Error('CANCELLED'));
    };
    if (signal.aborted) { abort(); return; }
    signal.addEventListener('abort', abort, { once: true });
    void completion.then(value => {
      signal.removeEventListener('abort', abort);
      resolve(value);
    });
  });
}
