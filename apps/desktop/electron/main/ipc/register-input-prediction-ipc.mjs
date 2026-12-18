const owner = (ownerName, register) => ({ owner: ownerName, register });

/**
 * Thin IPC forwarder for ADR 115 Input Prediction (ADR 165 Wave 2A).
 * Preserves main-window sender authentication in Electron shell and forwards
 * all prediction logic to Rust Peer Core (`input_prediction.*`).
 */
export function createInputPredictionIpcRegistrations({ prediction, bridge, trustedWindows } = {}) {
  prediction ||= bridge ? {
    request: bridge.inputPredictionRequest, cancel: bridge.inputPredictionCancel,
    cancelOwner: bridge.inputPredictionCancelOwner, validate: bridge.inputPredictionValidate,
    status: bridge.inputPredictionStatus, dispose: () => {},
  } : null;
  const senders = new Map();

  function resolveOwner(sender) {
    if (trustedWindows && (!sender || sender.isDestroyed?.() || trustedWindows.getRole(sender) !== 'main')) {
      throw new Error('UNTRUSTED_PREDICTION_SENDER');
    }
    const id = sender?.id;
    if (id !== undefined && !senders.has(id)) {
      const dispose = () => {
        senders.delete(id);
        void prediction.cancelOwner?.(id);
      };
      sender?.once?.('destroyed', dispose);
      senders.set(id, { sender, dispose });
    }
    return id;
  }

  return [owner('input-prediction-ipc', (ipc) => {
    ipc.handle('input-prediction:request', (event, payload) => {
      const ownerId = resolveOwner(event.sender);
      return prediction.request(payload, trustedWindows ? ownerId : event.sender);
    });
    ipc.handle('input-prediction:cancel', (event, payload) => {
      const ownerId = resolveOwner(event.sender);
      return prediction.cancel(payload ?? {}, trustedWindows ? ownerId : event.sender);
    });
    ipc.handle('input-prediction:validate', (event, payload) => {
      const ownerId = resolveOwner(event.sender);
      return prediction.validate(payload ?? {}, trustedWindows ? ownerId : event.sender);
    });
    ipc.handle('input-prediction:status', (event) => {
      const ownerId = resolveOwner(event.sender);
      return prediction.status(trustedWindows ? ownerId : event.sender);
    });
    return () => {
      for (const { sender, dispose } of senders.values()) {
        sender?.removeListener?.('destroyed', dispose);
      }
      senders.clear();
      prediction.dispose?.();
    };
  })];
}
