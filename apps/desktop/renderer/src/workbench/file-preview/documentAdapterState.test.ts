import assert from 'node:assert/strict';
import test from 'node:test';
import { adapterModeUnavailable, documentAdapter, documentAdapterNotice } from './documentAdapterState.ts';

test('HTML documents open in the sandboxed preview adapter, including source and diff', () => {
  for (const path of ['index.html', 'page.htm', 'Notes.HTML']) {
    assert.equal(documentAdapter(path), 'html');
    assert.equal(adapterModeUnavailable(path, 'preview'), false);
    assert.equal(adapterModeUnavailable(path, 'source'), false);
    assert.equal(adapterModeUnavailable(path, 'diff'), false);
    assert.equal(documentAdapterNotice(path, true), null);
    assert.equal(documentAdapterNotice(path, false), null);
  }
});

test('SVG and packaged documents stay on the static source fallback', () => {
  assert.equal(documentAdapter('diagram.svg'), 'source');
  assert.equal(adapterModeUnavailable('diagram.svg', 'preview'), true);
  assert.equal(adapterModeUnavailable('diagram.svg', 'source'), false);
  assert.match(documentAdapterNotice('diagram.svg', false)!, /not executed or loaded/);
  assert.match(documentAdapterNotice('diagram.svg', true)!, /只读源码/);
  for (const path of ['file.pdf', 'file.docx']) {
    assert.equal(documentAdapter(path), 'source');
    assert.equal(adapterModeUnavailable(path, 'preview'), true);
    assert.match(documentAdapterNotice(path, false)!, /cannot be previewed here/);
  }
  assert.equal(documentAdapter('readme.md'), 'markdown');
  assert.equal(documentAdapter('config.json'), 'json');
  assert.equal(documentAdapter('photo.png'), 'raster');
  assert.equal(adapterModeUnavailable('photo.png', 'source'), true);
  assert.equal(adapterModeUnavailable('readme.md', 'preview'), false);
  assert.equal(documentAdapterNotice('code.ts', false), null);
});
