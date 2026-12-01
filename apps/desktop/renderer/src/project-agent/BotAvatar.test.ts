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
    react: { useEffect() {}, useState: () => [imageData] },
    'react/jsx-runtime': jsxRuntime,
    '../clientApi': {}, './ExecutorIcon': {},
    './botCatParts': catParts, './state/botAvatarState': avatarState,
    './state/useAvatarMotion': { useAvatarMotion: () => ({ active: false }) },
  };
  runInNewContext(ts.transpileModule(read('./BotAvatar.tsx'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
  }).outputText, { exports, require(id: string) { assert.ok(Object.hasOwn(imports, id), id); return imports[id]; } });
  assert.ok(exports.BotAvatar);
  return exports.BotAvatar;
}

test('generated Bot avatars match the full-bleed Style A geometry and ignore legacy accessories', () => {
  const workspaceId = 'bot', label = 'Peer';
  const avatar = { ...generateAvatar(workspaceId), shape: 'square' } as const;
  const BotAvatar = loadAvatar();
  const generated = renderToStaticMarkup(BotAvatar({ workspaceId, label, avatar }));
  const legacy = renderToStaticMarkup(BotAvatar({
    workspaceId, label, avatar: { ...avatar, backdrop: false, head: 'beret', neck: 'scarf' },
  }));
  assert.equal(legacy, generated);
  assert.match(generated, /viewBox="0 0 100 100"/);
  assert.match(generated, /<rect class="bot-avatar-backdrop" width="100" height="100"/);
  assert.match(generated, /<circle class="bot-avatar-glow" cx="82" cy="18" r="14"/);
  assert.match(generated, /transform="translate\(-8, 12\) rotate\(19 42 62\)"/);
  assert.match(generated, /d="M4 102 C2 64 16 32 50 32 C82 32 95 58 88 86 C83 102 68 110 46 110 Z" fill="#FFFDF8" stroke="#241F1E" stroke-width="4.2"/);
  assert.match(generated, /cx="75" cy="91" rx="11" ry="8.5"/);
  assert.match(generated, /--cat-bg-light:#DCEBFF;--cat-bg-dark:#2A384D/);
  const css = read('./styles/bot-list.css');
  assert.match(read('../styles/tokens.css'), /--ui-radius-avatar:\s*28%;/);
  assert.match(css, /\.bot-avatar-portrait\s*\{[^}]*border-radius: inherit;[^}]*overflow: hidden/);
  assert.match(css, /\[data-theme="dark"\] \.bot-avatar-backdrop \{ fill: var\(--cat-bg-dark\)/);
  assert.match(css, /@media \(prefers-reduced-motion: reduce\) \{[^}]*\.bot-avatar-eyes[^}]*animation: none/);
});

test('all avatar moods render the expected eyes on the same cat', () => {
  const workspaceId = 'bot', label = 'Peer';
  const avatar = { ...generateAvatar(workspaceId), shape: 'circle' } as const;
  const BotAvatar = loadAvatar();
  const eyes = {
    idle: /data-avatar-expression="round".*cx="37" cy="62" r="6.2".*r="2.2" fill="#FFFFFF"/,
    working: /data-avatar-expression="gaze" transform="translate\(1.4 -1.8\)"/,
    thinking: /data-avatar-expression="gaze" transform="translate\(1.4 -1.8\)"/,
    waiting_provider: /data-avatar-expression="alert".*r="2.8" fill="#FFFFFF"/,
    needs_you: /data-avatar-expression="alert".*r="2.8" fill="#FFFFFF"/,
    error: /data-avatar-expression="alert".*r="2.8" fill="#FFFFFF"/,
    reply: /data-avatar-expression="smile".*M31 63 Q37 56 43 63 M57 63 Q63 56 69 63/,
    sleeping: /data-avatar-expression="asleep".*M31 63 Q37 68 43 63 M57 63 Q63 68 69 63/,
    paused: /data-avatar-expression="asleep".*M31 63 Q37 68 43 63 M57 63 Q63 68 69 63/,
  } satisfies Record<avatarState.BotAvatarMood, RegExp>;
  for (const mood of Object.keys(eyes) as avatarState.BotAvatarMood[]) {
    const markup = renderToStaticMarkup(BotAvatar({ workspaceId, label, avatar, mood, animate: true }));
    assert.match(markup, eyes[mood], mood);
    assert.match(markup, /data-avatar-breed="black"/);
    assert.match(markup, /d="M43 75 Q46.5 79 50 74 Q53.5 79 57 75" fill="none" stroke="#E8DCE0"/);
  }
});

test('uploaded images use the shared corner radius and fall back to the generated identity while loading', () => {
  const workspaceId = 'bot', label = 'Peer';
  const avatar = { kind: 'image', ref: 'photo' } as const;
  const fallback = renderToStaticMarkup(loadAvatar()({ workspaceId, label, avatar }));
  assert.match(fallback, /data-avatar-kind="generated"/);
  const PhotoAvatar = loadAvatar({ key: 'bot:photo', dataUrl: 'data:image/png;base64,AA==' });
  assert.match(renderToStaticMarkup(PhotoAvatar({ workspaceId, label, avatar })), /class="bot-avatar bot-avatar-image"/);
  assert.match(read('./styles/bot-list.css'), /\.bot-avatar-image\s*\{[^}]*border-radius: var\(--ui-radius-avatar\)/);
});

test('the work panel status dot anchors to the trailing bottom corner of the avatar', () => {
  const css = read('./styles/bot-work-panel.css');
  assert.match(css, /\.bot-work-panel-avatar\s*\{[^}]*position: relative/);
  assert.match(css, /\.bot-work-panel-live-dot\s*\{[^}]*position: absolute; inset-block-end: 0; inset-inline-end: 0/);
});
