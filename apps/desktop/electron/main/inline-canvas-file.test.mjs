import assert from 'node:assert/strict';
import { mkdtemp, mkdir, rm, symlink, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { readInlineCanvasFile, readInlineCanvasForWorkspace } from './inline-canvas-file.mjs';

test('canvas file reads stay inside authorized roots', async () => {
  const root = await mkdtemp(path.join(tmpdir(), 'peer-canvas-'));
  const scratch = await mkdtemp(path.join(tmpdir(), 'peer-canvas-scratch-'));
  const outside = await mkdtemp(path.join(tmpdir(), 'peer-canvas-out-'));
  try {
    await mkdir(path.join(root, 'notes'));
    await writeFile(path.join(outside, 'secret.html'), '<html>secret</html>');
    await symlink(path.join(outside, 'secret.html'), path.join(root, 'linked.html'));
    await writeFile(path.join(root, 'notes', 'ok.html'), '<!doctype html><html><body><img src="dot.png"></body></html>');
    await writeFile(path.join(root, 'notes', 'dot.png'), Buffer.from([0x89, 0x50, 0x4e, 0x47]));
    await writeFile(path.join(root, 'note.txt'), 'no');
    await writeFile(path.join(scratch, 'board.svg'), '<svg xmlns="http://www.w3.org/2000/svg"></svg>');
    await writeFile(path.join(root, 'big.html'), Buffer.alloc(512 * 1024 + 1, 0x61));

    assert.deepEqual(await readInlineCanvasFile({ file: '', roots: [root] }), { ok: false, code: 'INVALID_INPUT' });
    assert.equal((await readInlineCanvasFile({ file: 'a\0.html', roots: [root] })).code, 'PATH_DENIED');
    assert.equal((await readInlineCanvasFile({ file: '../secret.html', roots: [root] })).code, 'PATH_DENIED');
    assert.equal((await readInlineCanvasFile({ file: path.join(outside, 'secret.html'), roots: [root] })).code, 'PATH_DENIED');
    const linked = await readInlineCanvasFile({ file: 'linked.html', roots: [root] });
    assert.equal(linked.ok, false);
    assert.equal(linked.code, 'PATH_DENIED');
    assert.equal(linked.html, undefined);
    assert.equal((await readInlineCanvasFile({ file: 'note.txt', roots: [root] })).code, 'UNSUPPORTED_TYPE');
    const oversize = await readInlineCanvasFile({ file: 'big.html', roots: [root] });
    assert.equal(oversize.ok, false);
    assert.equal(oversize.code, 'OVERSIZE');
    assert.equal(oversize.bytes, 512 * 1024 + 1);
    assert.equal(oversize.html, undefined);

    const ok = await readInlineCanvasFile({ file: 'notes/ok.html', roots: [root] });
    assert.equal(ok.ok, true);
    assert.match(ok.html, /data:image\/png;base64,/);
    assert.equal(ok.html.includes('file:'), false);

    const fromScratch = await readInlineCanvasForWorkspace(
      { workspaceId: 'bot', file: 'board.svg' },
      async () => ({ ok: true, path: root, scratchPath: scratch }),
    );
    assert.equal(fromScratch.ok, true);
    assert.match(fromScratch.html, /<svg/);
  } finally {
    await rm(root, { recursive: true, force: true });
    await rm(scratch, { recursive: true, force: true });
    await rm(outside, { recursive: true, force: true });
  }
});
