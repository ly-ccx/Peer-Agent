import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import { renderToStaticMarkup } from 'react-dom/server';
import * as jsxRuntime from 'react/jsx-runtime';
import ts from 'typescript';
import { generateAvatar } from '@peer-agent/protocol';
import * as catParts from './botCatParts.ts';
import * as avatarState from './state/botAvatarState.ts';

const read = (path: string) => readFileSync(new URL(path, import.meta.url), 'utf8');

function loadAvatar(imageData: unknown = null) {
  const exports: Partial<typeof import('./BotAvatar')> = {};
  const imports: Record<string, unknown> = {
    react: { useId: () => 'portrait', useEffect() {}, useState: () => [imageData] },
    'react/jsx-runtime': jsxRuntime,
    '../app/state/motionEnvironment': {}, '../clientApi': {}, './ExecutorIcon': {},
    './botCatParts': catParts, './state/botAvatarState': avatarState,
    './state/useAvatarMotion': { useAvatarMotion: () => ({ active: false }) },
  };
  runInNewContext(ts.transpileModule(read('./BotAvatar.tsx'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
  }).outputText, { exports, require(id: string) { assert.ok(Object.hasOwn(imports, id), id); return imports[id]; } });
  assert.ok(exports.BotAvatar);
  return exports.BotAvatar;
}

test('generated and image Bot avatars use the shared 28% rounded-rectangle treatment', () => {
  const workspaceId = 'bot', label = 'Peer';
  const avatar = generateAvatar(workspaceId);
  const BotAvatar = loadAvatar();
  const generated = renderToStaticMarkup(BotAvatar({ workspaceId, label, avatar: { ...avatar, backdrop: true } }));
  assert.match(generated, /<rect class="bot-avatar-backdrop"[^>]*width="58" height="58" rx="16\.24"/);
  assert.doesNotMatch(generated, /<circle class="bot-avatar-backdrop"/);
  const withoutPlate = renderToStaticMarkup(BotAvatar({ workspaceId, label, avatar: { ...avatar, backdrop: false } }));
  assert.doesNotMatch(withoutPlate, /class="bot-avatar-backdrop"/);
  const PhotoAvatar = loadAvatar({ key: 'bot:photo', dataUrl: 'data:image/png;base64,AA==' });
  assert.match(renderToStaticMarkup(PhotoAvatar({ workspaceId, label, avatar: { kind: 'image', ref: 'photo' } })), /class="bot-avatar bot-avatar-image"/);
  const css = read('./styles/bot-list.css');
  assert.match(read('../styles/tokens.css'), /--ui-radius-avatar:\s*28%;/);
  assert.match(css, /\.bot-avatar-backdrop\s*\{[^}]*rx: calc\(var\(--ui-radius-avatar\) \* 0\.90625\)/);
  assert.match(css, /\.bot-avatar-image\s*\{[^}]*border-radius: var\(--ui-radius-avatar\)/);
});

test('the work panel status dot anchors to the trailing bottom corner of the avatar', () => {
  const css = read('./styles/bot-work-panel.css');
  assert.match(css, /\.bot-work-panel-avatar\s*\{[^}]*position: relative/);
  assert.match(css, /\.bot-work-panel-live-dot\s*\{[^}]*position: absolute; inset-block-end: 0; inset-inline-end: 0/);
});
