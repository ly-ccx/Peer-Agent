import assert from 'node:assert/strict';
import test from 'node:test';
import { restoreResourceWorkspaceFocus } from './resourceWorkspaceFocus.ts';

function fixture({ threadAvailable = true, composerAvailable = true, replacementReplyId = '', replacementSelector = '' } = {}) {
  const document = {
    activeElement: null as Element | null,
    getElementById(_id: string): Element | null { return null; },
  };
  class Element {
    readonly ownerDocument = document;
    readonly focusCalls: FocusOptions[] = [];
    readonly selector: string;
    readonly children: Element[];
    isConnected = true;
    unavailable = false;
    focusable = true;

    constructor(selector: string, children: Element[] = []) {
      this.selector = selector;
      this.children = children;
    }
    contains(target: Element | null): boolean {
      return target !== null && (target === this || this.children.some(child => child.contains(target)));
    }
    closest() { return this.unavailable ? this : null; }
    getClientRects() { return [1]; }
    querySelectorAll(selector: string): Element[] {
      return this.children.flatMap(child => [
        ...(child.selector === selector ? [child] : []), ...child.querySelectorAll(selector),
      ]);
    }
    querySelector(selector: string) { return this.querySelectorAll(selector)[0] ?? null; }
    focus(options: FocusOptions) {
      this.focusCalls.push(options);
      if (this.focusable) document.activeElement = this;
    }
  }

  const toolbarButton = new Element('button');
  const opener = new Element('button');
  const fileLink = new Element('a');
  const thread = new Element('.bot-thread', [opener]);
  const composer = new Element('textarea');
  const main = new Element('.bot-main', [
    new Element('header', [toolbarButton]),
    ...(threadAvailable ? [thread] : []),
    ...(composerAvailable ? [composer] : []),
    fileLink,
  ]);
  const replacement = replacementReplyId
    ? new Element(replacementSelector || '.bot-message-action-details, .bot-trace-inline, .bot-reply-context > button, .bot-recovery-history-body > button')
    : null;
  if (replacement && replacementReplyId) {
    const host = new Element(`#bot-msg-${replacementReplyId}`, [replacement]);
    thread.children.push(host);
    document.getElementById = (id: string) => id === `bot-msg-${replacementReplyId}` ? host : null;
  }
  const primary = new Element('.bot-resource-primary', [main]);
  const close = () => {
    document.activeElement = new Element('button'); // Close button in the resource pane.
    returnFocus(opener);
  };
  const returnFocus = (previous: Element) => restoreResourceWorkspaceFocus(
    primary as unknown as HTMLElement, previous as unknown as HTMLElement,
  );
  const unmountOpener = () => {
    thread.children.splice(thread.children.indexOf(opener), 1);
    opener.isConnected = false;
  };
  return { document, toolbarButton, opener, fileLink, thread, composer, main, primary, replacement, close, returnFocus, unmountOpener };
}

test('resource close restores the exact mounted reply opener without scrolling', () => {
  const { document, opener, thread, close } = fixture();
  close();
  assert.equal(document.activeElement, opener);
  assert.deepEqual(opener.focusCalls, [{ preventScroll: true }]);
  assert.deepEqual(thread.focusCalls, []);
});

test('resource close restores the conversation when virtualization removes the reply opener', () => {
  const { document, toolbarButton, opener, thread, composer, close, unmountOpener } = fixture();
  unmountOpener();
  close();
  assert.equal(document.activeElement, thread);
  assert.deepEqual(thread.focusCalls, [{ preventScroll: true }]);
  for (const unused of [toolbarButton, opener, composer]) assert.deepEqual(unused.focusCalls, []);
});

test('resource close uses the Composer when no conversation thread is available', () => {
  const { document, toolbarButton, composer, close } = fixture({ threadAvailable: false });
  close();
  assert.equal(document.activeElement, composer);
  assert.deepEqual(composer.focusCalls, [{ preventScroll: true }]);
  assert.deepEqual(toolbarButton.focusCalls, []);
});

test('resource close skips the hidden conversation and uses the Bot main region when needed', () => {
  const { document, toolbarButton, thread, composer, main, close, unmountOpener } = fixture();
  unmountOpener();
  thread.unavailable = true;
  composer.focusable = false;
  close();
  assert.equal(document.activeElement, main);
  assert.deepEqual(main.focusCalls, [{ preventScroll: true }]);
  assert.deepEqual(thread.focusCalls, []);
  assert.deepEqual(toolbarButton.focusCalls, []);
});

test('resource close focuses the replacement details button when the saved opener was rebuilt', () => {
  const { document, opener, thread, primary, replacement, unmountOpener } = fixture({ replacementReplyId: 'reply' });
  unmountOpener();
  document.activeElement = new (opener.constructor as new (selector: string) => typeof opener)('button');
  restoreResourceWorkspaceFocus(primary as unknown as HTMLElement, opener as unknown as HTMLElement, 'reply');
  assert.equal(document.activeElement, replacement);
  assert.deepEqual(replacement?.focusCalls, [{ preventScroll: true }]);
  assert.deepEqual(thread.focusCalls, []);
  assert.deepEqual(opener.focusCalls, []);
});

test('resource close keeps an explicit task destination and restores a mounted file link otherwise', () => {
  const { document, fileLink, composer, returnFocus } = fixture();
  document.activeElement = composer;
  returnFocus(fileLink);
  assert.equal(document.activeElement, composer);
  assert.deepEqual(fileLink.focusCalls, []);

  document.activeElement = null;
  returnFocus(fileLink);
  assert.equal(document.activeElement, fileLink);
  assert.deepEqual(fileLink.focusCalls, [{ preventScroll: true }]);
});

test('resource close focuses the rebuilt reply thread bar when closing a reply thread drawer', () => {
  const { document, opener, thread, primary, replacement, unmountOpener } = fixture({
    replacementReplyId: 'bot-1',
    replacementSelector: '.bot-reply-thread-bar',
  });
  unmountOpener();
  document.activeElement = new (opener.constructor as new (selector: string) => typeof opener)('button');
  restoreResourceWorkspaceFocus(primary as unknown as HTMLElement, opener as unknown as HTMLElement, 'bot-1', true);
  assert.equal(document.activeElement, replacement);
  assert.deepEqual(replacement?.focusCalls, [{ preventScroll: true }]);
  assert.deepEqual(thread.focusCalls, []);
});
