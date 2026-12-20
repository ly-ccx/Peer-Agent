import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import { renderToStaticMarkup } from 'react-dom/server';
import * as jsxRuntime from 'react/jsx-runtime';
import ts from 'typescript';
import { BOT_AVATAR_HEADS, BOT_AVATAR_NECKS, generateAvatar, type BotAvatar as Avatar } from '@peer-agent/protocol';
import * as catParts from './botCatParts.ts';
import * as channelBadge from './botChannelBadge.ts';
import * as avatarState from './state/botAvatarState.ts';

const read = (path: string) => readFileSync(new URL(path, import.meta.url), 'utf8');

function loadAvatar(imageData: unknown = null) {
  const exports: Partial<typeof import('./BotAvatar')> = {};
  const imports: Record<string, unknown> = {
    react: { useEffect() {}, useState: () => [imageData] },
    'react/jsx-runtime': jsxRuntime,
    '../clientApi': {},
    './botChannelBadge': channelBadge,
    './styles/bot-avatar-badge.css': {},
    './ExecutorIcon': {
      ExecutorIcon: (props: { kind?: string; manifestId?: string | null; className?: string }) => jsxRuntime.jsx('svg', {
        'data-executor-kind': props.kind, 'data-runtime-brand': props.manifestId, className: props.className,
      }),
    },
    './CatWorkshopPortrait': {},
    './botCatParts': catParts, './state/botAvatarState': avatarState,
    './state/useAvatarMotion': { useAvatarMotion: () => ({ active: false }) },
  };
  runInNewContext(ts.transpileModule(read('./BotAvatar.tsx'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
  }).outputText, { exports, require(id: string) { assert.ok(Object.hasOwn(imports, id), id); return imports[id]; } });
  assert.ok(exports.BotAvatar);
  return exports.BotAvatar;
}

test('generated Bot avatars preserve the Style A geometry and share theme paint with accessories', () => {
  const workspaceId = 'bot', label = 'Peer';
  const avatar = { ...generateAvatar(workspaceId), shape: 'square', color: '#6474e5', head: 'beret', neck: 'scarf' } as const;
  const BotAvatar = loadAvatar();
  const generated = renderToStaticMarkup(BotAvatar({ workspaceId, label, avatar }));
  const legacy = renderToStaticMarkup(BotAvatar({
    workspaceId, label, avatar: { ...avatar, backdrop: false, color: '#0891b2' },
  }));
  assert.equal(legacy, renderToStaticMarkup(BotAvatar({
    workspaceId, label, avatar: { ...avatar, color: '#55bac7' },
  })));
  assert.match(legacy, /data-avatar-breed="calico"/);
  assert.match(legacy, /--cat-bg-light:#DCF3F6;--cat-bg-dark:#1F373B/);
  assert.match(legacy, /data-avatar-neck="scarf" fill="#55bac7".*data-avatar-head="beret" fill="#55bac7".*transform="rotate\(19 75 91\)"/);
  assert.match(generated, /viewBox="0 0 100 100"/);
  assert.match(generated, /<rect class="bot-avatar-backdrop" width="100" height="100"/);
  assert.match(generated, /<circle class="bot-avatar-glow" cx="82" cy="18" r="14"/);
  assert.match(generated, /transform="translate\(-8, 12\) rotate\(19 42 62\)"/);
  assert.match(generated, /d="M4 102 C2 64 16 32 50 32 C82 32 95 58 88 86 C83 102 68 110 46 110 Z" fill="#FFFDF8" stroke="#241F1E" stroke-width="4.2"/);
  assert.match(generated, /cx="75" cy="91" rx="11" ry="8.5"/);
  assert.match(generated, /--cat-bg-light:#DFE8FF;--cat-bg-dark:#243150/);
  assert.match(generated, /data-avatar-head="beret" fill="#5b7cfa"/);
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
    const markup = renderToStaticMarkup(BotAvatar({ workspaceId, label, avatar: { ...avatar, head: 'glasses' }, mood, animate: true }));
    assert.match(markup, /data-avatar-head="glasses".*cx="37" cy="62" r="10.6" fill="#FFFFFF" fill-opacity="0.18".*cx="63" cy="62" r="10.6"/);
    assert.match(markup, eyes[mood], mood);
    assert.match(markup, /data-avatar-breed="black"/);
    assert.match(markup, /d="M43 75 Q46.5 79 50 74 Q53.5 79 57 75" fill="none" stroke="#E8DCE0"/);
  }
});

test('all accessories draw in the portrait, with legacy empty values indistinguishable from explicit none', () => {
  const workspaceId = 'bot', label = 'Peer';
  const avatar = generateAvatar(workspaceId);
  const BotAvatar = loadAvatar();
  for (const head of BOT_AVATAR_HEADS) {
    for (const neck of BOT_AVATAR_NECKS) {
      const markup = renderToStaticMarkup(BotAvatar({ workspaceId, label, avatar: { ...avatar, head, neck } }));
      assert.equal(markup.includes(`data-avatar-head="${head}"`), head !== 'none');
      assert.equal(markup.includes(`data-avatar-neck="${neck}"`), neck !== 'none');
    }
  }
  const empty = renderToStaticMarkup(BotAvatar({ workspaceId, label, avatar: { ...avatar, head: 'none', neck: 'none' } }));
  for (const invalid of [undefined, null, '', 'retired']) {
    const legacy = { ...avatar, head: invalid, neck: invalid } as unknown as Avatar;
    assert.equal(renderToStaticMarkup(BotAvatar({ workspaceId, label, avatar: legacy })), empty);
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

test('channel badges sit on the top-right sky opening and leave the bottom-right status point alone', () => {
  const workspaceId = 'bot', label = 'Peer';
  const avatar = { ...generateAvatar(workspaceId), shape: 'circle' } as const;
  const BotAvatar = loadAvatar();
  const plain = renderToStaticMarkup(BotAvatar({ workspaceId, label, avatar }));
  assert.equal(plain.includes('bot-avatar-channel-badge'), false);
  assert.equal(plain.includes('bot-avatar-executor'), false);
  const codex = renderToStaticMarkup(BotAvatar({
    workspaceId, label, avatar, executorKind: 'codex', runtimeManifestId: 'codex',
  }));
  assert.match(codex, /class="bot-avatar-channel-badge"/);
  assert.match(codex, /data-badge-corner="top-right"/);
  assert.match(codex, /data-channel-badge="codex"/);
  assert.match(codex, /data-runtime-brand="codex"/);
  assert.equal(codex.includes('bot-avatar-executor'), false);
  assert.match(codex, /d="M4 102 C2 64 16 32 50 32/);
  const peerCore = renderToStaticMarkup(BotAvatar({
    workspaceId, label, avatar, executorKind: 'peer', runtimeManifestId: null,
  }));
  assert.equal(peerCore.includes('data-badge-corner'), false);
  assert.equal(peerCore.includes('llm-brand'), false);
  for (const engine of [
    ['claude-code', 'claude_code'],
    ['opencode', 'opencode'],
    ['cursor', 'cursor'],
    ['github-copilot-cli', 'github-copilot-cli'],
    ['antigravity-acp', 'antigravity-acp'],
  ]) {
    const markup = renderToStaticMarkup(BotAvatar({
      workspaceId, label, avatar, executorKind: engine[0], runtimeManifestId: engine[1],
    }));
    assert.match(markup, /data-badge-corner="top-right"/);
    assert.match(markup, new RegExp(`data-channel-badge="${engine[1]}"`));
    assert.equal(markup.includes('is-raster'), false);
    assert.equal(markup.includes('llm-brand'), false);
  }
  const badge = read('./styles/bot-avatar-badge.css');
  assert.match(badge, /\.bot-avatar-channel-badge\s*\{[^}]*top:\s*-3px;[^}]*right:\s*-3px;/);
  assert.equal(/bottom:\s*0/.test(badge), false);
  assert.match(read('./styles/persistent-workspace.css'), /\.ws-point,\s*\.ws-star\s*\{[^}]*right:\s*-2px;[^}]*bottom:\s*-2px;/);
});
