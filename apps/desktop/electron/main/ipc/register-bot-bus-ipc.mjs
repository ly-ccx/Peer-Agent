const owner = (owner, register) => ({ owner, register });
const ID = /^[0-7][0-9A-HJKMNP-TV-Z]{25}$/i;
const BOT_ID = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;
const id = value => typeof value === 'string' && value.length === 26 && ID.test(value);
const integer = (value, min, max = Number.MAX_SAFE_INTEGER) => Number.isSafeInteger(value) && value >= min && value <= max;

function hasFields(input, ...fields) {
  return input !== null && typeof input === 'object' && !Array.isArray(input)
    && Object.getPrototypeOf(input) === Object.prototype && Object.keys(input).every(key => fields.includes(key));
}

export function createBotBusIpcRegistrations({ getClient }) {
  async function call(method, input, valid) {
    if (!valid) return { ok: false, code: 'BUS_INVALID_REQUEST' };
    const client = getClient();
    if (!client) return { ok: false, code: 'CORE_DISCONNECTED' };
    try {
      const state = await client.ensureStarted();
      if (state.transport !== 'daemon') return { ok: false, code: 'DAEMON_REQUIRED' };
      return await client.request(method, input, { timeoutMs: 3_000 });
    } catch (error) {
      if (error?.code === -32601) return { ok: false, code: 'BUS_UNSUPPORTED' };
      // A disconnected mutation can have committed. The client reconciles via list.
      return { ok: false, code: 'CORE_DISCONNECTED' };
    }
  }

  return [owner('bot-bus-ipc', (ipc) => {
    ipc.handle('bot-bus:list', (_event, input) => call('lease.list', {}, input === undefined));
    ipc.handle('bot-bus:force-release', (_event, input) => call('lease.force_release', input,
      hasFields(input, 'leaseId', 'fencingToken') && id(input.leaseId) && integer(input.fencingToken, 1)));
    ipc.handle('bot-bus:set-mute', (_event, input) => call('bus.set_mute', input,
      hasFields(input, 'botId', 'muted') && typeof input.muted === 'boolean'
      && (!Object.hasOwn(input, 'botId') || (typeof input.botId === 'string' && input.botId.length === 36 && BOT_ID.test(input.botId)))));
    ipc.handle('bot-bus:trace', (_event, input) => call('bus.trace', input,
      hasFields(input, 'after', 'limit') && integer(input.after, 0) && integer(input.limit, 1, 256)));
    ipc.handle('bot-bus:message', (_event, input) => call('bus.message', input,
      hasFields(input, 'messageId') && id(input.messageId)));
    ipc.handle('bot-bus:delivery', (_event, input) => call('bus.delivery', input,
      hasFields(input, 'deliveryId') && id(input.deliveryId)));
  })];
}
