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
