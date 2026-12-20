import assert from 'node:assert/strict';
import test from 'node:test';
import { createBotBusIpcRegistrations } from './register-bot-bus-ipc.mjs';

const id = '01ARZ3NDEKTSV4RRFFQ69G5FAV';
const botId = '80777ef2-8ae1-421f-a8be-6e20f2fba5e4';
function setup(transport = 'daemon') {
  const calls = [];
  const handlers = new Map();
  const client = {
    async ensureStarted() { return { transport }; },
    async request(method, input) { calls.push([method, input]); return { ok: true, method }; },
  };
  const [registration] = createBotBusIpcRegistrations({ getClient: () => client });
  registration.register({ handle: (name, handler) => handlers.set(name, (value) => handler({}, value)) });
  return { calls, handlers, client };
}

test('all six owner routes use the exact Core method and validated arguments', async () => {
  const { calls, handlers } = setup();
  const cases = [
    ['list', undefined, 'lease.list', {}],
    ['force-release', { leaseId: id, fencingToken: 42 }, 'lease.force_release'],
    ['set-mute', { botId, muted: true }, 'bus.set_mute'],
    ['trace', { after: 3, limit: 30 }, 'bus.trace'],
    ['message', { messageId: id }, 'bus.message'],
    ['delivery', { deliveryId: id }, 'bus.delivery'],
  ];
  for (const [channel, input, method, wire = input] of cases) {
    assert.deepEqual(await handlers.get('bot-bus:' + channel)(input), { ok: true, method });
    assert.deepEqual(calls.pop(), [method, wire]);
  }
});

test('validation fails closed for wrong fields, oversized and unsafe numeric values', async () => {
  const { calls, handlers } = setup();
  for (const [channel, input] of [
    ['list', { all: true }],
    ['force-release', { leaseId: id, fencingToken: Number.MAX_SAFE_INTEGER + 1 }],
    ['set-mute', { botId: '*', muted: false }],
    ['set-mute', { muted: 'true' }],
    ['trace', { after: -1, limit: 30 }],
    ['trace', { after: 0, limit: 257 }],
    ['message', { messageId: id + '0'.repeat(1024) }],
    ['delivery', { deliveryId: id, extra: 1 }],
  ]) assert.deepEqual(await handlers.get('bot-bus:' + channel)(input), { ok: false, code: 'BUS_INVALID_REQUEST' });
  assert.deepEqual(calls, []);
});

test('stdio and a lost daemon response produce explicit failures without replaying writes', async () => {
  const inline = setup('stdio');
  assert.deepEqual(await inline.handlers.get('bot-bus:list')(), { ok: false, code: 'DAEMON_REQUIRED' });
  const { handlers, client } = setup();
  let writes = 0;
  client.request = async () => { writes++; throw new Error('socket lost'); };
  assert.deepEqual(await handlers.get('bot-bus:set-mute')({ muted: true }), { ok: false, code: 'CORE_DISCONNECTED' });
  assert.equal(writes, 1);
});
