import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import ts from 'typescript';
import * as state from './resourceDetailState.ts';
import * as documents from './documentSessionState.ts';
import * as directories from './directoryTabSessionState.ts';
import { createBrowserSessionState } from './browserSessionState.ts';

function harness() {
  const slots: any[] = [];
  let index = 0, reveals = 0, tab = 'launcher', owner = 'A', conversationId = 'chat', ready = true, visible = true;
  let documentSession = documents.createDocumentSessionState();
  const exports: any = {};
  const react = {
    useRef(value: any) { const i = index++; if (!(i in slots)) slots[i] = { current: value }; return slots[i]; },
    useState(value: any) { const i = index++; if (!(i in slots)) slots[i] = value;
      return [slots[i], (next: any) => { slots[i] = typeof next === 'function' ? next(slots[i]) : next; }]; },
    useCallback: (value: any) => value,
    useLayoutEffect: (effect: () => void) => effect(),
  };
  const modules: Record<string, unknown> = { react, './resourceDetailState': state, './documentSessionState': documents, './directoryTabSessionState': directories };
  runInNewContext(ts.transpileModule(readFileSync(new URL('./useResourceDetails.ts', import.meta.url), 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS },
  }).outputText, { exports, require: (id: string) => modules[id] });
  function render() {
    index = 0;
    return exports.useResourceDetails({
      workspaceId: owner, conversationId, ready, visible, activeTab: tab,
      sessions: { documents: documentSession, directories: directories.createDirectoryTabState(), browser: createBrowserSessionState() },
      setTab: (next: string) => { tab = next; }, reveal: () => { visible = true; reveals++; },
    });
  }
  function openFile(file: documents.DocumentTabSession, source?: state.ResourceDetailRef) {
    render().bindResourceReturn({ mode: 'documents', tab: file }, source);
    documentSession = documents.openDocumentTab(documentSession, file);
    tab = 'documents';
    return render();
  }
  return {
    render, openFile,
    activateFile(id: string) { documentSession = documents.activateDocumentTab(documentSession, id); tab = 'documents'; return render(); },
    closeFile(id: string) { documentSession = documents.closeDocumentTab(documentSession, id); return render(); },
    setOwner: (id: string) => { owner = id; }, setConversation: (id: string) => { conversationId = id; },
    setTab: (id: string) => { tab = id; }, setReady: (value: boolean) => { ready = value; },
    setVisible: (value: boolean) => { visible = value; }, getTab: () => tab, reveals: () => reveals,
  };
}

const reply = { workspaceId: 'A', kind: 'reply', replyId: 'r' } as const;
const evidence = { workspaceId: 'A', kind: 'evidence', evidenceRef: 'ev', replyId: 'r' } as const;
const file = documents.createDocumentTabSession('evidence.md', { id: 'file' });
const otherFile = documents.createDocumentTabSession('other.md', { id: 'other' });

test('a reply opened from chat is a drawer root even when a resource is already active', () => {
  const h = harness();
  h.openFile(otherFile);
  h.render().showDetails({ target: reply, title: 'Reply' });
  const ui = h.render();
  assert.equal(ui.detailsVisible, true);
  assert.equal(ui.detailParent, null);
  ui.back();
  assert.equal(h.getTab(), 'details');
});

test('a reply evidence file opens a linked tab and Back consumes the return to the root reply', () => {
  const h = harness(), restored: string[] = [];
  h.render().showDetails({ target: reply, title: 'Reply', restore: () => restored.push('reply') });
  h.render().showDetails({ target: evidence, title: 'Evidence' }, reply);
  assert.equal(h.render().detailParent, reply);

  const ui = h.openFile(file, evidence);
  assert.equal(ui.returnDetail, reply);
  ui.back();
  ui.back();
  assert.deepEqual(restored, ['reply']);
  const returned = h.render();
  assert.equal(returned.detail.target, reply);
  assert.equal(returned.detailParent, null);
  assert.equal(returned.returnDetail, null);
  h.activateFile(file.id);
  assert.equal(h.render().returnDetail, null);
});

test('launcher and unrelated tabs hide the return, and closing its file removes the association', () => {
  const h = harness();
  h.openFile(file);
  h.openFile(otherFile);
  h.render().showDetails({ target: reply, title: 'Reply' });
  const candidate = documents.createDocumentTabSession(file.absPath, { id: 'deduplicated' });
  assert.equal(h.openFile(candidate, reply).returnDetail, reply, 'opening an existing file binds its retained ID');
  h.setTab('launcher');
  assert.equal(h.render().returnDetail, null);
  assert.equal(h.activateFile(otherFile.id).returnDetail, null);
  assert.equal(h.activateFile(file.id).returnDetail, reply);
  h.setTab('launcher');
  h.closeFile(file.id);
  assert.equal(h.openFile(candidate).returnDetail, null);
});

test('a direct chat link cannot acquire a detail source even while the reply is displayed', () => {
  const h = harness();
  h.render().showDetails({ target: reply, title: 'Reply' });
  assert.equal(h.openFile(file).returnDetail, null);
  h.render().showDetails({ target: reply, title: 'Reply' });
  assert.equal(h.openFile(file, { ...reply, replyId: 'other' }).returnDetail, null);
});

test('the same-Bot conversation switch, Bot switch, and close all discard the drawer history', () => {
  const changes = [
    (h: ReturnType<typeof harness>) => { h.setVisible(false); h.render(); h.setVisible(true); },
    (h: ReturnType<typeof harness>) => { h.setOwner('B'); h.render(); h.setOwner('A'); },
    (h: ReturnType<typeof harness>) => { h.setConversation('other-chat'); h.render(); h.setConversation('chat'); },
  ];
  for (const reset of changes) {
    const h = harness();
    h.render().showDetails({ target: reply, title: 'Reply' });
    assert.equal(h.openFile(file, reply).returnDetail, reply);
    reset(h);
    assert.equal(h.render().returnDetail, null);
  }
});

test('Back pops a genuine parent and descending to a visited reply truncates the trail', () => {
  const h = harness(), restored: string[] = [];
  const parent = { workspaceId: 'A', kind: 'task', sessionId: 'task' } as const;
  const related = { ...reply, replyId: 'related' };
  const root = { target: parent, title: 'Task', restore: () => restored.push('task') };
  const current = { target: reply, title: 'Reply', restore: () => restored.push('reply') };
  const child = { target: related, title: 'Related reply', restore: () => restored.push('related') };
  h.render().showDetails(root);
  h.render().showDetails(current, parent);
  h.render().showDetails(child, reply);
  assert.equal(h.render().detailParent, reply);
  h.render().showDetails(current, related);
  assert.equal(h.render().detailParent, parent);
  h.render().back();
  assert.deepEqual(restored, ['task']);
  assert.equal(h.render().detailParent, null);
  h.render().showDetails(current, parent);
  h.render().showDetails(current);
  assert.equal(h.render().detailParent, null, 'a fresh chat entry resets the parent of the same reply');
});

test('hidden and stale detail cannot capture a resource origin or reveal another Bot', () => {
  const h = harness();
  h.setReady(false);
  h.render().showDetails({ target: reply, title: 'Reply' });
  assert.equal(h.reveals(), 0);
  h.setReady(true);
  h.setTab('details');
  const stale = h.render();
  assert.equal(stale.effectiveTab, 'launcher');
  assert.equal(stale.detailsVisible, false);
  stale.showDetails({ target: { ...reply, workspaceId: 'B' }, title: 'Other Bot' });
  assert.equal(h.reveals(), 0);
  h.render().showDetails({ target: reply, title: 'Reply' });
  h.setVisible(false);
  assert.equal(h.openFile(file, reply).returnDetail, null);
});

test('returning to Bot settings clears only inspection and restores the retained resource', () => {
  const h = harness();
  h.openFile(otherFile);
  h.render().showDetails({ target: reply, title: 'Reply' });
  const ui = h.render(), count = h.reveals();
  ui.clearDetail();
  assert.equal(h.render().detail, null);
  assert.equal(h.getTab(), 'documents');
  assert.equal(h.reveals(), count);
});
