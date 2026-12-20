export const COMPUTER_USE_STOP_ACCELERATOR = 'CommandOrControl+Shift+.';

export function createComputerUseHotkey({ shortcuts, stop, logger = console }) {
  let registered = false;

  return {
    start() {
      try {
        registered = shortcuts.register(COMPUTER_USE_STOP_ACCELERATOR, () => {
          void Promise.resolve().then(stop).catch(() => {
            logger.warn('[computer-use] Emergency stop could not reach Core');
          });
        });
      } catch {
        registered = false;
      }
      return {
        dispose() {
          if (!registered) return;
          registered = false;
          shortcuts.unregister(COMPUTER_USE_STOP_ACCELERATOR);
        },
      };
    },
    status() {
      return registered && shortcuts.isRegistered(COMPUTER_USE_STOP_ACCELERATOR);
    },
  };
}

export async function updateComputerUsePolicy({ client, hotkeyReady, expectedRevision, policy }) {
  if (policy?.enabled === true) {
    const current = await client.request('computerUse.policy.get', { version: 1 });
    if (!current.ok) return current;
    if (current.revision !== expectedRevision) {
      return { ok: false, code: 'COMPUTER_USE_POLICY_CONFLICT', revision: current.revision };
    }
    if (!current.helper.ready || !hotkeyReady()) {
      return { ok: false, code: 'COMPUTER_USE_NOT_READY' };
    }
  }
  return client.request('computerUse.policy.update', { version: 1, expectedRevision, policy });
}
