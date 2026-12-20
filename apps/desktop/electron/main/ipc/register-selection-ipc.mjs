import { DESKTOP_IPC_CATALOG } from '../../ipc/channels.mjs';

function assertFunction(value, label) {
  if (typeof value !== 'function') throw new TypeError(`${label} must be a function`);
  return value;
}

function owner(name, register) {
  return Object.freeze({ owner: name, register });
}

/** Thin Class B RPC bridge for selection side-chat operations.
 * Window authorization runs before invoking Rust Core (`selection.*`).
 */
export function createSelectionIpcRegistrations({ selection, bridge, authorizeWindow } = {}) {
  if (typeof authorizeWindow !== 'function') throw new TypeError('authorizeWindow required');
  const src = selection || (bridge ? {
    quote: bridge.selectionQuote,
    createChild: bridge.selectionCreateChild,
    listChildren: bridge.selectionListChildren,
    readChild: bridge.selectionReadChild,
    saveDraft: bridge.selectionSaveDraft,
  } : null);
  const ports = {
    quote: assertFunction(src?.quote, 'selection.quote'),
    createChild: assertFunction(src?.createChild, 'selection.createChild'),
    listChildren: assertFunction(src?.listChildren, 'selection.listChildren'),
    readChild: assertFunction(src?.readChild, 'selection.readChild'),
    saveDraft: assertFunction(src?.saveDraft, 'selection.saveDraft'),
  };

  async function invoke(event, key, operation, payload) {
    const entry = DESKTOP_IPC_CATALOG[key];
    authorizeWindow({ event, entry });
    const conversationId = payload?.conversationId;
    if (typeof conversationId !== 'string' || !conversationId.trim()) {
      throw Object.assign(new Error('SESSION_TARGET_REQUIRED'), { code: 'SESSION_TARGET_REQUIRED' });
    }
    try {
      return await ports[operation](payload);
    } catch (error) {
      const code = error?.data?.code || error?.code;
      if (typeof code === 'string' && code) {
        throw Object.assign(new Error(code), { code });
      }
      throw error;
    }
  }

  return Object.freeze([
    owner('selection-ipc', (ipc) => {
      ipc.handle('selection:quote', (event, payload) => invoke(event, 'selection:quote', 'quote', payload));
      ipc.handle('selection:create-child', (event, payload) => invoke(event, 'selection:create-child', 'createChild', payload));
      ipc.handle('selection:list-children', (event, payload) => invoke(event, 'selection:list-children', 'listChildren', payload));
      ipc.handle('selection:read-child', (event, payload) => invoke(event, 'selection:read-child', 'readChild', payload));
      ipc.handle('selection:save-draft', (event, payload) => invoke(event, 'selection:save-draft', 'saveDraft', payload));
    }),
  ]);
}
