import assert from 'node:assert/strict';
import test from 'node:test';
import { focusBoundary, focusWithoutScroll } from './focusScope.ts';
test('modal Tab wraps at both edges and admits outside focus without disturbing interior order', () => {
  assert.equal(focusBoundary(['a','b','c'],'c',false),'a');
  assert.equal(focusBoundary(['a','b','c'],'a',true),'c');
  assert.equal(focusBoundary(['a','b','c'],'b',false),null);
  assert.equal(focusBoundary(['a','b','c'],'outside',false),'a');
  assert.equal(focusBoundary(['a'],'a',true),'a');
  assert.equal(focusBoundary([],null,false),null);
});

test('focus reaches a button inside a skipped content-visibility row', () => {
  const writes: string[] = [];
  const row = {
    parentElement: null,
    style: {
      setProperty(name: string, value: string) { writes.push(`${name}=${value}`); },
      removeProperty(name: string) { writes.push(`clear ${name}`); },
    },
  };
  const button = {
    parentElement: row,
    style: { setProperty() {}, removeProperty() {} },
    focus(options: { preventScroll?: boolean }) { writes.push(`focus ${options.preventScroll}`); },
  };
  const previous = globalThis.getComputedStyle;
  globalThis.getComputedStyle = ((node: { parentElement: unknown }) => ({ contentVisibility: node === row ? 'auto' : 'visible' })) as unknown as typeof getComputedStyle;
  try { focusWithoutScroll(button as unknown as HTMLElement); }
  finally { globalThis.getComputedStyle = previous; }
  assert.deepEqual(writes, ['content-visibility=visible', 'contain=none', 'focus true', 'clear content-visibility', 'clear contain']);
});
