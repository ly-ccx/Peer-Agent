import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { getClipboardFiles } from './quickChatAttachments.ts';

function clipboardItem(kind: string, file: File | null) {
  return { kind, getAsFile: () => file };
}

describe('clipboard attachments', () => {
  it('collects clipboard images and ignores text items', () => {
    const image = new File(['image'], 'screenshot.png', { type: 'image/png' });
    assert.deepEqual(getClipboardFiles([
      clipboardItem('string', null),
      clipboardItem('file', image),
      clipboardItem('file', null),
    ]), [image]);
  });
});
