import assert from 'node:assert/strict';
import test from 'node:test';
import {
  buildAppshotMessage,
  buildAppshotSubmission,
  completeAppshotHotkey,
  deliverAppshot,
  pickAppshotBot,
} from './appshot-delivery.mjs';

const payload = {
  appshotId: 'abc-123',
  capturedAt: '2026-07-30T12:00:00.000Z',
  source: { appName: 'TextEdit', bundleId: 'com.apple.TextEdit', pid: 42, windowId: 7 },
  visual: {
    artifactRef: 'local-appshot-artifact://abc-123',
    filePath: '/tmp/appshot-abc-123.png',
    width: 800,
    height: 600,
    mimeType: 'image/png',
    byteSize: 12345,
  },
  text: { mode: 'none' },
};

test('message is user-side with artifactRef and no full-image inline', () => {
  const message = buildAppshotMessage(payload, { thumbnailDataUrl: 'data:image/png;base64,tiny' });
  assert.equal(message.role, 'user');
  const att = message.attachments[0];
  assert.equal(att.kind, 'image');
  assert.equal(att.artifactRef, 'local-appshot-artifact://abc-123');
  assert.equal(att.dataUrl, 'data:image/png;base64,tiny');
  assert.equal(att.appshot.appName, 'TextEdit');
  assert.equal(att.appshot.textMode, 'none');
  // Without a thumbnail, no dataUrl at all (never the full image).
  const bare = buildAppshotMessage(payload);
  assert.equal(bare.attachments[0].dataUrl, undefined);
});

test('bot shell submits the artifact ref to the most recently active bot', () => {
  const submitted = [];
  const result = deliverAppshot({
    payload,
    listBots: () => [
      { workspaceId: 'old', lastActiveAt: '2026-09-27T00:00:00.000Z' },
      { workspaceId: 'new', lastActiveAt: '2026-09-28T00:00:00.000Z' },
    ],
    submitInput: (input) => {
      submitted.push(input);
      return input;
    },
  });
  assert.equal(result.ok, true);
  assert.equal(result.workspaceId, 'new');
  assert.equal(submitted.length, 1);
  assert.equal(submitted[0].surface, 'desktop');
  assert.deepEqual(submitted[0].attachmentRefs, ['local-appshot-artifact://abc-123']);
  assert.equal(pickAppshotBot([]), null);
  assert.equal(buildAppshotSubmission(payload, 'new').inputId, 'appshot-abc-123');
});

test('bot shell without a bot does not create a classic conversation', () => {
  const result = deliverAppshot({
    payload,
    listBots: () => [],
    submitInput: () => { throw new Error('must not submit'); },
  });
  assert.equal(result.ok, false);
  assert.equal(result.code, 'NO_BOT');
});

test('bot submission keeps the thumbnail the model can see', () => {
  const thumb = 'data:image/png;base64,AA==';
  const submission = buildAppshotSubmission(payload, 'new', { thumbnailDataUrl: thumb });
  assert.equal(submission.attachments[0].kind, 'image');
  assert.equal(submission.attachments[0].dataUrl, thumb);
  assert.equal(submission.attachments[0].artifactRef, 'local-appshot-artifact://abc-123');
  assert.equal(submission.attachmentRefs[0], 'local-appshot-artifact://abc-123');
});

test('failed bot delivery is reported as a failure', () => {
  const notices = [];
  const failed = completeAppshotHotkey(
    'hotkey',
    { ok: true, payload },
    { ok: false, code: 'NO_BOT' },
    (source, outcome) => notices.push({ source, outcome }),
    () => { throw new Error('must not log success'); },
  );
  assert.equal(failed.ok, false);
  assert.equal(failed.code, 'NO_BOT');
  assert.equal(notices[0].source, 'hotkey');
  assert.equal(notices[0].outcome.ok, false);
  assert.equal(notices[0].outcome.code, 'NO_BOT');
});
