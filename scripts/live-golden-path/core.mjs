import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';
import { coreLaunch, ownedGroups } from './isolation.mjs';

export async function until(description, read, timeout = 15_000) {
  const deadline = performance.now() + timeout;
  do {
    const value = await read();
    if (value) return value;
    await delay(20);
  } while (performance.now() < deadline);
  throw Error(`Timed out waiting for ${description}`);
}

export class Core {
  #pending = new Map();
  #next = 0;
  #child;
  #closed;
  #shutdown;
  #failure;
  #events = [];

  constructor(binary, cwd, env) {
    const { command, args } = coreLaunch(binary);
    this.#child = spawn(command, args, {
      cwd, env, detached: process.platform !== 'win32', stdio: ['pipe', 'pipe', 'pipe'],
    });
    if (this.#child.pid) ownedGroups.add(this.#child.pid);
    const fail = error => {
      this.#failure ??= error;
      for (const pending of this.#pending.values()) pending.reject(error);
      this.#pending.clear();
    };
    this.#closed = new Promise(resolve => this.#child.once('close', (code, signal) => {
      fail(Error(`Core closed (${code ?? signal})`));
      resolve({ code, signal });
    }));
    this.#child.on('error', fail);
    this.#child.stdin.on('error', fail);
    this.#child.stderr.resume();
    createInterface({ input: this.#child.stdout }).on('line', line => {
      try {
        const frame = JSON.parse(line);
        assert.equal(frame.jsonrpc, '2.0');
        if (frame.method && frame.id == null) this.#events.push(frame);
        else if (frame.method) {
          this.#child.stdin.write(JSON.stringify({
            jsonrpc: '2.0', id: frame.id, error: { code: -32601, message: 'Unsupported gate client request' },
          }) + '\n');
        } else {
          this.#pending.get(frame.id)?.resolve(frame);
        }
      } catch (error) {
        fail(error);
      }
    });
  }

  event(method, matches) {
    return this.#events.find(frame => frame.method === method && matches(frame.params))?.params;
  }

  async call(method, params = {}, timeout = 35_000) {
    if (this.#failure) throw this.#failure;
    const id = ++this.#next;
    let timer;
    try {
      const frame = await new Promise((resolve, reject) => {
        this.#pending.set(id, { resolve, reject });
        timer = setTimeout(() => reject(Error(`RPC timed out: ${method}`)), timeout);
        this.#child.stdin.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n');
      });
      if (frame.error) {
        throw Object.assign(Error(`${method}: ${frame.error.message}`), { code: frame.error.message });
      }
      return frame.result;
    } finally {
      clearTimeout(timer);
      this.#pending.delete(id);
    }
  }

  async ok(method, params, timeout) {
    const result = await this.call(method, params, timeout);
    assert.equal(result.ok, true, `${method}: ${result.code ?? 'missing acknowledgement'}`);
    return result;
  }

  async initialize() {
    const result = await this.call('core.initialize', {
      protocolVersion: 1, client: { name: 'peer-live-golden-path', version: '1.0.0' },
    });
    assert.equal(result.protocolVersion, 1);
  }

  async crash() {
    assert.ok(this.#child.kill('SIGKILL'));
    assert.equal((await this.#closed).signal, 'SIGKILL');
  }

  shutdown() {
    return this.#shutdown ??= this.#shutdownCore();
  }

  async #shutdownCore() {
    const signal = name => {
      if (!this.#child.pid || this.#child.exitCode !== null || this.#child.signalCode !== null) return;
      try {
        if (process.platform === 'win32') this.#child.kill(name);
        else process.kill(-this.#child.pid, name);
      } catch (error) {
        if (error.code !== 'ESRCH') throw error;
      }
    };
    try {
      await this.ok('core.shutdown', {}, 4500);
      this.#child.stdin.end();
      const closed = await until('graceful Core exit', () => {
        if (this.#child.exitCode !== null || this.#child.signalCode !== null) return this.#closed;
      }, 4500);
      assert.equal(closed.code, 0);
    } catch (error) {
      signal('SIGTERM');
      await until('Core termination', () => {
        if (this.#child.exitCode !== null || this.#child.signalCode !== null) return this.#closed;
      }, 1500).catch(async () => {
        signal('SIGKILL');
        await this.#closed;
      });
      throw error;
    }
  }
}

export class Project {
  constructor(core, workspaceId, conversationId) {
    this.core = core;
    this.workspaceId = workspaceId;
    this.conversationId = conversationId;
  }

  bot(method, params = {}) {
    return this.core.call(`project.bot.${method}`, { workspaceId: this.workspaceId, ...params });
  }

  async select(runtimeBinding) {
    return this.core.ok('project.conversation.setRuntime', {
      workspaceId: this.workspaceId, conversationId: this.conversationId, runtimeBinding,
    });
  }

  async submit(text, params = {}) {
    const inputId = randomUUID();
    const { input } = await this.core.ok('project.bot.submitInput', {
      workspaceId: this.workspaceId, conversationId: this.conversationId,
      surface: 'desktop', inputId, text, ...params,
    });
    const history = await this.bot('readConversation', {conversationId:this.conversationId, latest:true});
    assert.ok(Array.isArray(history.messages), JSON.stringify([history.code, history.error, history.message]));
    const anchor = history.messages.find(row => row.inputId === inputId)?.id;
    assert.ok(anchor, JSON.stringify(Object.keys(input)));
    (this.inputs ??= new Map()).set(anchor, inputId);
    return anchor;
  }

  async projection() {
    const view = await this.bot('readProjectionV1', { botId: this.botId, logicalConversationId: this.conversationId, limit: 100, locale: 'en' });
    assert.equal(view.logicalConversationId, this.conversationId);
    for (const key of ['items', 'attempts', 'rail', 'actions']) assert.ok(Array.isArray(view[key]));
    assert.doesNotMatch(JSON.stringify(view), /peer · completed/i);
    return view;
  }

  activity(anchor, phases, timeout) {
    return until(`activity ${phases.join('/')}`, () =>
      this.core.event('project.bot.activity', ({ workspaceId, activity }) =>
        workspaceId === this.workspaceId && activity?.replyTo?.includes(anchor)
          && phases.includes(activity.phase))?.activity, timeout);
  }

  async turn(anchor, expectedPhase = 'done', timeout) {
    const activity = await this.activity(anchor, ['done', 'error', 'stopped'], timeout);
    const match = row => row.replyTo?.includes(anchor);
    const stored = await until('persisted conversation turn', async () => {
      const history = await this.bot('readConversation', { conversationId: this.conversationId, latest: true });
      const reply = history.messages.find(row => match(row) && row.kind === 'agent_reply');
      const attempt = (await this.projection()).attempts.find(row => row.inputId === this.inputs.get(anchor));
      const failure = attempt?.failure;
      const stopped = attempt?.state === 'cancelled' && attempt;
      if (attempt?.state === 'effect_unknown') {
        assert.equal(attempt.retryable, false);
        assert.ok(attempt.actionIds.some(id => id.startsWith('reconcile-')));
        return { history, unknown: attempt };
      }
      if (!reply && !failure && !stopped) return null;
      return { history, reply, failure, stopped };
    });
    assert.equal(activity.phase, expectedPhase,
      `Turn ended as ${activity.phase}: ${stored.failure?.causeCode ?? ''}`);
    return { activity, ...stored };
  }

  async run(text, params, timeout) {
    return this.turn(await this.submit(text, params), 'done', timeout);
  }
}

export async function createProject(core, path) {
  const created = await core.ok('project.bot.create', { path, name: 'Live golden path', startFamiliarize: false });
  await core.call('project.bot.hostConfigure', { enabled: true, heartbeatIntervalMs: 100 });
  const { items } = await core.call('project.bot.list');
  const bot = items.find(row => row.workspaceId === created.profile.workspaceId);
  assert.ok(bot.logicalConversationId && bot.botId);
  const project = new Project(core, bot.workspaceId, bot.logicalConversationId);
  project.botId = bot.botId;
  return project;
}

export async function registerRuntime(core, instance) {
  await core.call('runtime.instances.upsert', {
    instance: { enabled: true, authMode: 'byos', displayName: instance.instanceId, ...instance },
  });
  const { probes } = await core.call('runtime.instances.probe', { instanceId: instance.instanceId }, 90_000);
  assert.equal(probes.length, 1);
  assert.equal(probes[0].instanceId, instance.instanceId);
  return probes[0];
}
