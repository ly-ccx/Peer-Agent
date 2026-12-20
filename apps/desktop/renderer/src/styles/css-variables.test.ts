import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import test from 'node:test';

test('renderer CSS declares each custom property used without a fallback', () => {
  const root = new URL('../', import.meta.url);
  const sources = readdirSync(root, { recursive: true, encoding: 'utf8' })
    .filter(file => file.endsWith('.css'))
    .map(file => ({
      file,
      source: readFileSync(new URL(file, root), 'utf8').replace(/\/\*[^]*?\*\//g, ''),
    }));
  const defined = new Set(sources.flatMap(({ source }) =>
    Array.from(source.matchAll(/(--[\w-]+)\s*:/g), match => match[1])));
  const missing = sources.flatMap(({ file, source }) =>
    Array.from(source.matchAll(/\bvar\(\s*(--[\w-]+)\s*\)/g))
      .filter(match => !defined.has(match[1]))
      .map(match => `${file}: ${match[1]}`));
  assert.deepEqual([...new Set(missing)], []);
});

test('Frost secondary text meets 4.5:1 on Paper and Obsidian reading and control surfaces', () => {
  const css = readFileSync(new URL('./tokens.css', import.meta.url), 'utf8').replace(/\/\*[^]*?\*\//g, '');
  function luminance(hex: string) {
    const [r, g, b] = hex.match(/../g)!.map(pair => parseInt(pair, 16) / 255)
      .map(value => value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4);
    return 0.2126 * r + 0.7152 * g + 0.0722 * b;
  }
  for (const theme of [':root', '[data-theme="dark"]']) {
    const block = css.split(theme + ' {')[1].split('}')[0];
    const colors = new Map([...block.matchAll(/--([\w-]+):\s*#([\da-f]{6});/gi)].map(match => [match[1], luminance(match[2])]));
    const ink = colors.get('graphite-fade')!;
    for (const surface of ['paper-base', 'paper-sheet', 'paper-raised', 'paper-sunken', 'paper-hover', 'paper-active',
      'control-fill', 'control-fill-hover', 'control-fill-active']) {
      const background = colors.get(surface)!;
      const ratio = (Math.max(ink, background) + 0.05) / (Math.min(ink, background) + 0.05);
      assert.ok(ratio >= 4.5, theme + ' on ' + surface + ': ' + ratio);
    }
  }
});
