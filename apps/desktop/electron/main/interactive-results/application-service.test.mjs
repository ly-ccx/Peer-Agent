import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { mkdtempSync, realpathSync, rmSync } from 'node:fs';
import path from 'node:path';
import os from 'node:os';
import test from 'node:test';
import { validateDraft } from '@peer-agent/interactive-content';
import { createInteractiveResultStore, createInteractiveStateStore, createInteractiveRetention, INTERACTIVE_RETENTION_SOURCES } from '@peer-agent/runtime-node/interactive-results';
import { createDesktopInteractiveApplication } from './application-service.mjs';
import { createResourceWindowController } from '../resource-window-controller.mjs';
import { createTrustedWindowRegistry } from '../ipc/trusted-window-registry.mjs';
import { getDesktopIpcPolicy } from '../../ipc/channels.mjs';
import { createResourceFeedbackPreparation } from '../resource-feedback-preparation.mjs';
import { createInteractiveFeedbackAdmission } from '../../../../../packages/runtime-node/src/interactive-results/feedback-admission.mjs';
import { createProjectInputDraftStore } from '../../../../../packages/runtime-node/src/project-agent/input-draft-store.mjs';

const owner = { workspaceId: 'bot-a', conversationId: 'parent-a' }, location = 'https://app.local/index.html';
const tick = () => new Promise(resolve => setImmediate(resolve));
async function fixture(t) {
  const rootDir = realpathSync(mkdtempSync(path.join(os.tmpdir(), 'interactive-application-')));
  const resultStore = createInteractiveResultStore({ rootDir, assertCompatibility: () => true }), stateStore = createInteractiveStateStore({ resultStore });
  const runtime = { resultStore, stateStore }, windows = [], packets = [], timers = [];
  const trusted = createTrustedWindowRegistry();
  let activeRuntime = runtime, conversationId = owner.conversationId, legacyHistory, fileReads = 0, checkpoint = 'confirmed', host;
  const sender = () => Object.assign(new EventEmitter(), { mainFrame: { url: location, parent: null }, destroyed: false, isDestroyed() { return this.destroyed; }, setWindowOpenHandler() {},
    send(channel, payload) { packets.push({ sender: this, channel, payload });
      if (channel === 'resource-window:checkpoint-request') queueMicrotask(() => host.acknowledgeCheckpoint(this, { ...payload, status: checkpoint }));
      if (channel === 'resource-window:return-target') queueMicrotask(() => host.acknowledgeReturn(this, { requestId: payload.requestId, identity: payload.context, status: 'returned' }));
    } });
  const main = sender();
  const mainWindow = { webContents: main, isDestroyed: () => false, isMinimized: () => false, show() {}, focus() {} };
  trusted.registerWindow({ window: mainWindow, role: 'main', allowedLocations: [location] });
  class Window extends EventEmitter {
    constructor(options) { super(); this.options = options; this.webContents = sender(); this.destroyed = false; windows.push(this); }
    isDestroyed() { return this.destroyed; }
    async loadURL(url) { this.webContents.mainFrame.url = url; }
    show() {}
    destroy() { if (this.destroyed) return; this.destroyed = true; this.webContents.destroyed = true; this.webContents.emit('destroyed'); this.emit('closed'); }
    close() { let prevented = false; this.emit('close', { preventDefault() { prevented = true; } }); if (!prevented) this.destroy(); }
    static fromWebContents(contents) { return contents === main ? mainWindow : windows.find(win => win.webContents === contents); }
  }
  const feedback = createInteractiveFeedbackAdmission({ stateStore });
  const drafts = createProjectInputDraftStore({ rootDir, validateInteractiveFeedback: feedback.validate });
  const preparation = createResourceFeedbackPreparation({ isMainSender: sender => trusted.getRole(sender) === 'main',
    getRecipient: () => ({ conversationId }), schedule: callback => { const timer = { callback, active: true }; timers.push(timer); return timer; }, cancel: timer => { timer.active = false; } });
  const app = createDesktopInteractiveApplication({ getRole: sender => trusted.getRole(sender), getOwner: workspaceId => workspaceId === owner.workspaceId && conversationId ? { conversationId } : null,
    getRuntime: () => activeRuntime, getNativeBinding: sender => host.interactiveBinding(sender), prepareFeedback: preparation.prepare, readDraft: drafts.read,
    openWindow: (sender, reference) => host.open(sender, { resource: { kind: 'interactive', reference } }) });
  host = createResourceWindowController({ BrowserWindow: Window, trustedWindows: trusted, rendererLocation: location, preloadPath: '/app/resource-window.cjs', interactiveResources: app,
    getOwner: async () => ({ conversationId }), resolveDocument: async ref => ({ ok: true, root: '/repo', target: ref.path }),
    readHistory: () => legacyHistory, writeHistory: value => { legacyHistory = structuredClone(value); },
    fileAccess: { readFile: async ({ documentReference: ref }) => { fileReads++; return { ok: true, metadataOnly: !!ref.metadataOnly, resolvedPath: ref.path, resolvedFrom: '/repo', content: '' }; } } });
  const draft = { publication: { kind: 'create' }, title: 'Trial from actual publication', textFallback: 'Unverified model trial.', inputs: [],
    program: '$x=2\nroot=Col([NumberInput("x","Divisor",$x,0,10,1),Metric("Ratio",10/$x)])' };
  const receipt = resultStore.commitPublication({ owner, source: { conversationId: 'worker-a', planId: 'plan-a', sessionId: 'session-a', toolCallId: 'publish-a', executionEpoch: 'epoch-a' },
    draft, content: await validateDraft(draft), provenance: [], dataLevel: 'D3_private', grant: { toolCallId: 'publish-a', grantId: 'grant-a', granted: true } }, () => true);
  resultStore.markIndexed(receipt.callRef, receipt.indexEntry);
  const resource = { kind: 'interactive', reference: receipt.reference };
  t.after(() => { preparation.dispose(); app.dispose(); host.dispose(); trusted.dispose(); stateStore.close(); resultStore.close(); rmSync(rootDir, { recursive: true, force: true }); });
  const openNative = async () => { const result = await host.open(main, { resource, sourceTabId: 'interactive-tab', navigation: { top: 180, left: 0 } }); assert.equal(result.ok, true); return { result, window: windows.at(-1) }; };
  return { app, host, trusted, main, windows, packets, runtime, resource, receipt, openNative, sender, preparation, drafts, timers,
    setOwner: value => { conversationId = value; }, setRuntime: value => { activeRuntime = value; }, setCheckpoint: value => { checkpoint = value; },
    fileReads: () => fileReads, legacyHistory: () => legacyHistory, rewriteLegacy: value => { legacyHistory = value; } };
}

async function freeze(f, sender) {
  const opened = await f.app.open(sender, { reference: f.resource.reference, requestId: 'open-for-draft' }); assert.equal(opened.ok, true);
  const writer = f.app.acquire(sender, { handle: opened.handle, expectedRevision: 0 }); assert.equal(writer.ok, true);
  const saved = f.app.save(sender, { handle: opened.handle, writer: writer.writer, expectedRevision: 0, requestId: 'save-for-draft', values: { $x: 4 }, inputDrafts: {} });
  assert.equal(saved.ok, true);
  const frozen = await f.app.prepareFollowup(sender, { handle: opened.handle, stateRevision: saved.state.stateRevision, stateDigest: saved.state.stateDigest, fields: ['$x'], requestId: 'frozen-for-draft' });
  assert.equal(frozen.ok, true); return { opened, writer, saved, frozen };
}
function persistFeedback(f, row) {
  const address = { workspaceId: owner.workspaceId, surface: 'desktop' }, current = f.drafts.read(address); assert.equal(current.ok, true);
  const draft = current.snapshot.draft, rows = draft.resourceFeedback ?? [];
  return f.drafts.write({ ...address, revision: current.snapshot.revision,
    draft: { text: draft.text, quote: draft.quote, attachmentIds: draft.attachments.map(item => item.id), resourceFeedback: rows.some(item => item.id === row.id) ? rows : [...rows, row] }, pending: [], uploads: [] });
}
const keyFor = packet => ({ requestId: packet.payload.requestId, identity: packet.payload.identity, feedbackId: packet.payload.feedback.id });

test('only an actual durable draft can acknowledge preparation, including an original native-window recipient and lost ack retry', async t => {
  const f = await fixture(t), { result, window } = await f.openNative(), native = window.webContents;
  assert.equal(f.host.ready(native, result.context).ok, true);
  const selected = await freeze(f, native), request = { handle: selected.opened.handle, followupId: selected.frozen.followup.followupId };
  const address = { workspaceId: owner.workspaceId, surface: 'desktop' };
  assert.equal(f.drafts.write({ ...address, revision: 0, draft: { text: 'Original draft', quote: { messageId: 'quoted', text: 'Original quote' }, attachmentIds: [] }, pending: [], uploads: [] }).ok, true);
  const first = f.app.prepareDraft(native, request); await tick();
  const packet = f.packets.filter(item => item.channel === 'resource-feedback:prepare').at(-1); assert.ok(packet);
  assert.equal(packet.sender, f.main); assert.deepEqual(packet.payload.feedback.version.values, { $x: 4 });
  const key = keyFor(packet);
  assert.equal((await f.preparation.claim(native, key)).ok, false, 'the resource sender cannot claim the main window draft');
  assert.equal((await f.preparation.acknowledge(f.main, { ...key, ok: true })).ok, false, 'unclaimed ack cannot succeed');
  assert.equal((await f.preparation.claim(f.main, key)).ok, true);
  assert.equal((await f.preparation.acknowledge(f.main, { ...key, ok: true })).ok, true);
  assert.equal((await first).code, 'interactive_draft_unconfirmed', 'a claimed renderer ack without a durable row proves nothing');
  const unknown = f.app.prepareDraft(native, request); await tick();
  const second = f.packets.filter(item => item.channel === 'resource-feedback:prepare').at(-1), secondKey = keyFor(second);
  assert.equal((await f.preparation.claim(f.main, secondKey)).ok, true); assert.equal(persistFeedback(f, second.payload.feedback).ok, true);
  f.timers.findLast(timer => timer.active).callback();
  assert.equal((await unknown).code, 'draft_preparation_unconfirmed');
  // Change mutable state after freezing. A retry must still carry 4, not 6.
  assert.equal(f.app.save(native, { handle: selected.opened.handle, writer: selected.writer.writer, expectedRevision: 1,
    requestId: 'later-edit', values: { $x: 6 }, inputDrafts: {} }).ok, true);
  const retry = f.app.prepareDraft(native, request); await tick();
  const third = f.packets.filter(item => item.channel === 'resource-feedback:prepare').at(-1), thirdKey = keyFor(third);
  assert.deepEqual(third.payload.feedback, second.payload.feedback); assert.equal((await f.preparation.claim(f.main, thirdKey)).ok, true);
  assert.equal(persistFeedback(f, third.payload.feedback).ok, true);
  await f.preparation.acknowledge(f.main, { ...thirdKey, ok: true });
  assert.deepEqual(await retry, { ok: true, followupId: request.followupId });
  const saved = f.drafts.read(address).snapshot.draft;
  assert.equal(saved.text, 'Original draft'); assert.equal(saved.quote.text, 'Original quote'); assert.equal(saved.resourceFeedback.length, 1);
  assert.equal(saved.resourceFeedback[0].version.values.$x, 4);
  assert.equal(f.packets.some(item => /submit-input|start-task|return-target/.test(item.channel)), false);
});

test('draft handoff rejects stale views, forged fields and a changed recipient without promoting a freeze receipt', async t => {
  const f = await fixture(t), selected = await freeze(f, f.main), request = { handle: selected.opened.handle, followupId: selected.frozen.followup.followupId };
  for (const patch of [{ recipient: owner }, { feedback: {} }, { sourceSender: f.main }]) assert.equal((await f.app.prepareDraft(f.main, { ...request, ...patch })).code, 'interactive_request_invalid');
  assert.equal((await f.app.prepareDraft(f.sender(), request)).code, 'interactive_scope_denied');
  const pending = f.app.prepareDraft(f.main, request); await tick();
  const packet = f.packets.filter(item => item.channel === 'resource-feedback:prepare').at(-1); assert.ok(packet);
  f.setOwner('new-parent');
  assert.equal((await f.preparation.claim(f.main, keyFor(packet))).code, 'RESOURCE_FEEDBACK_RECIPIENT_CHANGED');
  assert.equal((await pending).code, 'resource_feedback_recipient_changed');
  assert.equal((await f.app.prepareDraft(f.main, request)).code, 'interactive_owner_replaced');
  assert.equal(f.drafts.read({ workspaceId: owner.workspaceId, surface: 'desktop' }).snapshot.draft.resourceFeedback, undefined);
});

test('a retired resource window recovers the real static summary without a handle or view pin', async t => {
  const f = await fixture(t), { resultStore, stateStore } = f.runtime, reference = f.resource.reference;
  const retirement = createInteractiveRetention({ resultStore, stateStore, assertOwner: () => true,
    acquireRoots: () => ({ sources: Object.fromEntries(INTERACTIVE_RETENTION_SOURCES.map(source => [source, 'sha256:' + '0'.repeat(64)])),
      pins: [], followupIds: [], assertCurrent: () => true, release() {} }) });
  const preview = retirement.preview(reference);
  retirement.cleanup({ reference, requestId: 'clean-native', expectedDigest: preview.cleanupDigest });
  const { result, window } = await f.openNative();
  assert.equal(result.context.title, 'Trial from actual publication');
  assert.equal(f.host.ready(window.webContents, result.context).ok, true);
  const opened = await f.app.open(window.webContents, { reference, requestId: 'open-cleaned' });
  assert.equal(opened.ok, false);
  assert.equal(opened.code, 'interactive_content_cleaned');
  assert.deepEqual(opened.summary.reference, reference);
  assert.equal(opened.summary.textFallback, 'Unverified model trial.');
  assert.equal(opened.summary.availability, 'cleaned');
  assert.equal(opened.handle, undefined);
  assert.equal(opened.result, undefined);
  const db = resultStore.storage.connect(owner.workspaceId).db;
  assert.equal(Number(db.prepare("SELECT COUNT(*) AS n FROM presentation WHERE category='interactive-active-view'").get().n), 0);
  assert.equal(f.fileReads(), 0);
  assert.equal(f.app.listWindows(owner).entries[0].request.resource.reference.contentVersion, reference.contentVersion);
  assert.equal(f.app.writeLayout(f.main, { owner, expectedRevision: 0, order: [], recent: [], interactive: { tabs: [], activeTabId: null } }).ok, true);
  db.prepare("UPDATE presentation SET body='{}' WHERE category='interactive-cleanup'").run();
  assert.equal((await f.app.open(window.webContents, { reference, requestId: 'open-corrupt' })).code, 'interactive_cleanup_corrupt');
  assert.equal(f.app.prepareResource(f.resource).ok, false);
});

test('native view uses the real window binding, enforces one writer and cannot reach file APIs', async t => {
  const f = await fixture(t), mainView = await f.app.open(f.main, { reference: f.resource.reference, requestId: 'main-open' });
  assert.equal(mainView.ok, true);
  const first = f.app.acquire(f.main, { handle: mainView.handle, expectedRevision: 0 }); assert.equal(first.ok, true);
  const { result, window } = await f.openNative(), native = window.webContents;
  assert.equal(result.context.title, 'Trial from actual publication'); assert.equal(result.context.resource.reference.path, undefined);
  assert.equal((await f.app.open(native, { reference: f.resource.reference, requestId: 'not-ready' })).code, 'interactive_scope_denied');
  assert.equal(f.host.ready(native, result.context).ok, true);
  assert.equal((await f.app.open(native, { reference: { ...f.resource.reference, resultId: 'other-result' }, requestId: 'substitute' })).code, 'interactive_scope_denied');
  const opened = await f.app.open(native, { reference: f.resource.reference, requestId: 'native-open' }); assert.equal(opened.ok, true);
  assert.equal(f.app.acquire(native, { handle: opened.handle, expectedRevision: 0 }).code, 'interactive_writer_busy');
  const successor = f.app.acquire(native, { handle: opened.handle, expectedRevision: 0, takeover: true }); assert.equal(successor.ok, true);
  assert.equal(f.app.save(f.main, { handle: mainView.handle, writer: first.writer, expectedRevision: 0, requestId: 'late', values: { $x: 9 }, inputDrafts: {} }).code, 'interactive_writer_stale');
  const saved = f.app.save(native, { handle: opened.handle, writer: successor.writer, expectedRevision: 0, requestId: 'native-save', values: { $x: 5 }, inputDrafts: {} });
  assert.equal(saved.state.stateRevision, 1);
  assert.equal((await f.host.read(native, { identity: result.context, operation: 'content' })).status, 'scope_denied');
  assert.equal(f.fileReads(), 0); assert.equal(f.legacyHistory(), undefined);
  assert.equal(f.app.readLayout(native, { owner }).code, 'interactive_scope_denied');
  assert.equal(f.app.writeLayout(f.main, { owner, expectedRevision: 0, order: ['interactive:fixed'], recent: [], interactive: { tabs: [{ id: 'fixed', reference: f.resource.reference }], activeTabId: 'fixed' } }).ok, true);
  f.setOwner('new-conversation');
  assert.deepEqual(f.app.readLayout(f.main, { owner }), { ok: false, code: 'interactive_owner_replaced' });
  assert.deepEqual(f.app.writeLayout(f.main, { owner, expectedRevision: 1, order: [], recent: [], interactive: { tabs: [], activeTabId: null } }),
    { ok: false, code: 'interactive_owner_replaced' });
  assert.equal(f.app.readLayout(f.main, { owner: { ...owner, conversationId: 'unseen-owner' } }).code, 'interactive_scope_denied');
  const navigation = { identity: result.context, sequence: 1, navigation: { top: 240, left: 0 } };
  assert.equal(f.host.navigation(f.main, navigation).ok, false);
  const checkpoint = f.host.navigation(native, navigation);
  assert.equal(checkpoint.ok, true);
  assert.equal(checkpoint.checkpointStatus, 'owner_replaced');
  assert.equal(checkpoint.persisted, false);
  assert.deepEqual(f.app.readState(native, { handle: opened.handle }), { ok: false, code: 'interactive_owner_replaced' });
  const oldSave = { handle: opened.handle, writer: successor.writer, expectedRevision: 0, requestId: 'native-save', values: { $x: 5 }, inputDrafts: {} };
  assert.deepEqual(f.app.save(native, oldSave), { ok: false, code: 'interactive_owner_replaced', saveStatus: 'committed' });
  assert.deepEqual(f.app.save(native, { ...oldSave, values: { $x: 8 } }), { ok: false, code: 'interactive_owner_replaced' });
  assert.deepEqual(f.app.save(native, { ...oldSave, expectedRevision: 1, requestId: 'wrong-owner' }), { ok: false, code: 'interactive_owner_replaced', saveStatus: 'not_committed' });
  assert.deepEqual(f.app.save(f.main, oldSave), { ok: false, code: 'interactive_view_stale' });
  f.setOwner(owner.conversationId); assert.equal(f.runtime.stateStore.read(f.resource.reference, () => true).values.$x, 5);
  assert.equal(f.app.acquire(native, { handle: opened.handle, expectedRevision: 1 }).code, 'interactive_owner_replaced');
  assert.deepEqual(f.app.release(native, { handle: opened.handle, writer: successor.writer }), { ok: true });
  const reopened = await f.app.open(native, { reference: f.resource.reference, requestId: 'new-native-view' });
  assert.equal(reopened.state.values.$x, 5); assert.notDeepEqual(reopened.handle, opened.handle);
  assert.equal(f.host.close(native, result.context).ok, true);
  await tick();
  assert.equal(window.isDestroyed(), true);
  const history = await f.host.history(f.main, { workspaceId: owner.workspaceId });
  assert.equal(history.entries[0].request.navigation.top, 180, 'closing after restoration must not persist the rejected reading position');
});

test('empty owner, lost pin and page navigation cannot prove a sealed save outcome', async t => {
  const f = await fixture(t), opened = await f.app.open(f.main, { reference: f.resource.reference, requestId: 'old-view' });
  const writer = f.app.acquire(f.main, { handle: opened.handle, expectedRevision: 0 }).writer;
  const request = { handle: opened.handle, writer, expectedRevision: 0, requestId: 'uncommitted', values: { $x: 4 }, inputDrafts: {} };
  f.setOwner(null);
  assert.deepEqual(f.app.save(f.main, request), { ok: false, code: 'interactive_view_stale' });
  f.setOwner(owner.conversationId);
  assert.equal(f.app.readState(f.main, { handle: opened.handle }).ok, true);
  f.setOwner('replacement-owner');
  const db = f.runtime.resultStore.storage.connect(owner.workspaceId).db;
  db.prepare('DELETE FROM presentation WHERE category=? AND id=?').run('interactive-active-view', opened.handle.viewId);
  assert.deepEqual(f.app.save(f.main, request), { ok: false, code: 'interactive_owner_replaced' });
  f.main.emit('did-start-navigation', {}, location, false, true);
  assert.deepEqual(f.app.save(f.main, request), { ok: false, code: 'interactive_view_stale' });
});

test('only the admitted layout owner in the same main-page lifetime receives the replacement reason', async t => {
  const f = await fixture(t);
  assert.equal(f.app.readLayout(f.main, { owner }).ok, true);
  f.setOwner(null);
  assert.equal(f.app.readLayout(f.main, { owner }).code, 'interactive_scope_denied');
  f.setOwner('replacement-owner');
  assert.equal(f.app.readLayout(f.main, { owner }).code, 'interactive_owner_replaced');
  f.main.emit('did-start-navigation', {}, location, false, true);
  assert.equal(f.app.readLayout(f.main, { owner }).code, 'interactive_scope_denied');
});

test('reload, crash and runtime replacement retire only the affected sender lifetime and preserve confirmed state', async t => {
  const f = await fixture(t), { result, window } = await f.openNative(), native = window.webContents;
  f.host.ready(native, result.context);
  const opened = await f.app.open(native, { reference: f.resource.reference, requestId: 'native-open' });
  const acquired = f.app.acquire(native, { handle: opened.handle, expectedRevision: 0 });
  assert.equal(f.app.save(native, { handle: opened.handle, writer: acquired.writer, expectedRevision: 0, requestId: 'save', values: { $x: 4 }, inputDrafts: {} }).ok, true);
  native.emit('did-start-navigation', {}, location, false, false);
  assert.equal(f.app.readState(native, { handle: opened.handle }).ok, true, 'subframe navigation does not retire the view');
  native.emit('did-start-navigation', {}, location, false, true);
  assert.equal(f.app.readState(native, { handle: opened.handle }).code, 'interactive_view_stale');
  const resumed = await f.app.open(native, { reference: f.resource.reference, requestId: 'reloaded' });
  assert.equal(resumed.state.values.$x, 4); assert.equal(f.app.acquire(native, { handle: resumed.handle, expectedRevision: 1 }).ok, true);
  native.emit('render-process-gone', {}, { reason: 'crashed' });
  assert.equal(window.isDestroyed(), true); assert.equal(f.app.readState(native, { handle: resumed.handle }).code, 'interactive_scope_denied');
  const main = await f.app.open(f.main, { reference: f.resource.reference, requestId: 'main' });
  assert.equal(main.state.values.$x, 4); assert.equal(f.app.acquire(f.main, { handle: main.handle, expectedRevision: 1 }).ok, true);
  f.setRuntime({ ...f.runtime });
  assert.equal(f.app.readState(f.main, { handle: main.handle }).code, 'interactive_view_stale');
  const restarted = await f.app.open(f.main, { reference: f.resource.reference, requestId: 'host-restarted' });
  assert.equal(f.app.acquire(f.main, { handle: restarted.handle, expectedRevision: 1 }).ok, true);
});

test('mixed recovery merges actual protected history with legacy Settings without letting either writer erase the other', async t => {
  const f = await fixture(t), document = { resource: { kind: 'document', mode: 'preview', reference: { workspaceId: owner.workspaceId, path: '/repo/a.md' } } };
  const doc = await f.host.open(f.main, document); assert.equal(doc.ok, true);
  const legacy = structuredClone(f.legacyHistory()), reads = f.fileReads();
  const { result, window } = await f.openNative(); f.host.ready(window.webContents, result.context);
  assert.deepEqual(f.legacyHistory(), legacy); assert.equal(f.fileReads(), reads);
  const navigated = f.host.navigation(window.webContents, { identity: result.context, sequence: 1, navigation: { top: 360, left: 0 } }); assert.equal(navigated.persisted, true);
  let history = await f.host.history(f.main, { workspaceId: owner.workspaceId });
  assert.equal(history.ok, true); assert.equal(history.entries.length, 2);
  const entry = history.entries.find(entry => entry.request.resource.kind === 'interactive');
  assert.equal(entry.title, 'Trial from actual publication'); assert.equal(entry.request.navigation.top, 360);
  f.rewriteLegacy({ version: 1, entries: [] });
  history = await f.host.history(f.main, { workspaceId: owner.workspaceId }); assert.equal(history.entries.length, 1); assert.equal(history.entries[0].id, entry.id);
  assert.equal((await f.host.returnToSource(window.webContents, result.context)).returnStatus, 'returned');
  f.setCheckpoint('blocked'); window.close(); await tick(); assert.equal(window.isDestroyed(), false);
  f.setCheckpoint('confirmed'); window.close(); await tick(); assert.equal(window.isDestroyed(), true);
  const restored = await f.host.restore(f.main, { workspaceId: owner.workspaceId, id: entry.id }); assert.equal(restored.ok, true); assert.equal(restored.context.navigation.top, 360);
  assert.equal((await f.host.forget(f.main, { workspaceId: owner.workspaceId, id: entry.id })).ok, true);
  assert.equal((await f.host.history(f.main, { workspaceId: owner.workspaceId })).entries.length, 0);
  assert.equal(f.runtime.resultStore.getVersion(f.resource.reference).content.title, entry.title);
});

test('native version navigation opens only the checked related publication through its actual main source', async t => {
  const f = await fixture(t), { window: original } = await f.openNative();
  assert.equal(f.host.ready(original.webContents, f.host.bootstrap(original.webContents).context).ok, true);
  const old = await f.app.open(original.webContents, { reference: f.resource.reference, requestId: 'old-version' });
  const draft = { publication: { kind: 'revise', base: f.receipt.reference }, title: 'Revised trial', textFallback: 'Revised unverified trial.', inputs: [],
    program: '$x=7\nroot=NumberInput("x","Divisor",$x,0,10,1)' };
  const next = f.runtime.resultStore.commitPublication({ owner, source: { conversationId: 'worker-b', planId: 'plan-b', sessionId: 'session-b', toolCallId: 'publish-b', executionEpoch: 'epoch-b' },
    draft, content: await validateDraft(draft), provenance: [], dataLevel: 'D3_private', grant: { toolCallId: 'publish-b', grantId: 'grant-b', granted: true } }, () => true);
  f.runtime.resultStore.markIndexed(next.callRef, next.indexEntry);
  assert.deepEqual(f.app.readVersions(original.webContents, { handle: old.handle }).versions, { reference: f.receipt.reference, head: next.reference });
  const request = { handle: old.handle, relation: 'head', expectedReference: next.reference };
  assert.equal((await f.app.openVersion(f.main, request)).code, 'interactive_navigation_unavailable');
  assert.equal((await f.app.openVersion(original.webContents, { ...request, expectedReference: f.receipt.reference })).code, 'version_conflict');
  assert.equal(f.windows.length, 1);
  assert.deepEqual(await f.app.openVersion(original.webContents, request), { ok: true, reference: next.reference });
  assert.equal(f.windows.length, 2); assert.equal(original.isDestroyed(), false);
  const created = f.windows.at(-1), context = f.host.bootstrap(created.webContents).context;
  assert.deepEqual(context.resource.reference, next.reference); assert.deepEqual(context.owner, owner); assert.equal(context.navigation?.top ?? 0, 0);
  assert.equal(f.host.ready(created.webContents, context).ok, true);
  const opened = await f.app.open(created.webContents, { reference: next.reference, requestId: 'new-version' });
  assert.equal(opened.state.values.$x, 7); assert.equal(f.app.readState(original.webContents, { handle: old.handle }).state.values.$x, 2);
  const previous = { handle: opened.handle, relation: 'predecessor', expectedReference: f.receipt.reference };
  const pending = f.app.openVersion(created.webContents, previous); f.setOwner('replacement-bot');
  assert.equal((await pending).code, 'interactive_owner_replaced'); assert.equal(created.isDestroyed(), false);
});

test('interactive IPC policy excludes guests, wrong origins and subframes, and layout is main-only', async t => {
  const f = await fixture(t), { window } = await f.openNative(), native = window.webContents;
  const event = { sender: native, senderFrame: native.mainFrame };
  for (const channel of ['interactive-results:open', 'interactive-results:cancel-open', 'interactive-results:read-versions', 'interactive-results:open-version', 'interactive-results:save', 'interactive-results:prepare-followup', 'interactive-results:prepare-draft']) {
    const entry = getDesktopIpcPolicy(channel);
    assert.doesNotThrow(() => f.trusted.authorize({ entry, event }));
    assert.throws(() => f.trusted.authorize({ entry, event: { ...event, senderFrame: { url: location, parent: native.mainFrame } } }), { code: 'ERR_PEER_DESKTOP_IPC_UNAUTHORIZED' });
    const original = native.mainFrame.url; native.mainFrame.url = 'https://untrusted.local/index.html';
    assert.throws(() => f.trusted.authorize({ entry, event }), { code: 'ERR_PEER_DESKTOP_IPC_UNAUTHORIZED' }); native.mainFrame.url = original;
  }
  for (const channel of ['resource-presentation:read-layout', 'resource-presentation:write-layout', 'file:write', 'chat:send']) {
    assert.throws(() => f.trusted.authorize({ entry: getDesktopIpcPolicy(channel), event }), { code: 'ERR_PEER_DESKTOP_IPC_UNAUTHORIZED' });
  }
  const utility = f.sender(); f.trusted.registerWindow({ window: { webContents: utility }, role: 'permission-drag-float', allowedLocations: [location] });
  assert.equal((await f.app.open(utility, { reference: f.resource.reference, requestId: 'guest' })).code, 'interactive_scope_denied');
  f.app.dispose(); assert.equal((await f.app.open(f.main, { reference: f.resource.reference, requestId: 'after-dispose' })).code, 'interactive_scope_denied');
});
