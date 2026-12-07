import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { highlightCode } from './codeHighlighter.ts';
import { planClosedCodeHighlight } from './highlightBudget.ts';
import { createCodeHighlightClient, type HighlightTransport, type HighlightWorkerMessage } from './codeHighlightWorkerClient.ts';

function fakeTransport() {
  const listeners = new Set<(message: HighlightWorkerMessage) => void>();
  const posts: { id: number; code: string; language: string }[] = [];
  let failPost = false;
  const transport: HighlightTransport = {
    post(message) {
      if (failPost) throw new Error('worker down');
      posts.push({ ...message });
    },
    subscribe(listener) {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
  };
  return {
    transport,
    posts,
    emit(message: HighlightWorkerMessage) {
      for (const listener of [...listeners]) listener(message);
    },
    fail() { failPost = true; },
  };
}

const sample = 'const a = 1;';

test('a cache miss posts once and a later hit stays on the main thread', () => {
  const fake = fakeTransport();
  const client = createCodeHighlightClient({ transport: fake.transport, schedule: (run) => run() });
  const seen: Array<string | null> = [];
  client.request(sample, 'ts', (value) => seen.push(value.html));
  assert.equal(fake.posts.length, 1);
  fake.emit({ id: fake.posts[0]!.id, html: '<span class="hljs-keyword">const</span>', language: 'typescript' });
  client.request(sample, 'ts', (value) => seen.push(value.html));
  assert.equal(fake.posts.length, 1);
  assert.deepEqual(seen, ['<span class="hljs-keyword">const</span>', '<span class="hljs-keyword">const</span>']);
});

test('two listeners for the same block share one worker post', () => {
  const fake = fakeTransport();
  const client = createCodeHighlightClient({ transport: fake.transport, schedule: (run) => run() });
  const code = 'const shared = 1;';
  const first: Array<string | null> = [];
  const second: Array<string | null> = [];
  client.request(code, 'ts', (value) => first.push(value.html));
  client.request(code, 'ts', (value) => second.push(value.html));
  assert.equal(fake.posts.length, 1);
  fake.emit({ id: fake.posts[0]!.id, html: '<span>shared</span>', language: 'typescript' });
  assert.deepEqual(first, ['<span>shared</span>']);
  assert.deepEqual(second, ['<span>shared</span>']);
});

test('a cancelled listener drops a stale worker response', () => {
  const fake = fakeTransport();
  const client = createCodeHighlightClient({ transport: fake.transport, schedule: (run) => run() });
  const seen: Array<string | null> = [];
  const cancel = client.request('const stale = 1;', 'ts', (value) => seen.push(value.html));
  cancel();
  client.request('const fresh = 2;', 'ts', (value) => seen.push(value.html));
  fake.emit({ id: 1, html: 'STALE', language: 'typescript' });
  assert.deepEqual(seen, []);
  fake.emit({ id: fake.posts.at(-1)!.id, html: 'FRESH', language: 'typescript' });
  assert.deepEqual(seen, ['FRESH']);
});

test('oversized and unclosed blocks never reach the worker', () => {
  const fake = fakeTransport();
  const client = createCodeHighlightClient({ transport: fake.transport, schedule: (run) => run() });
  client.request('x'.repeat(20_001), 'ts', () => { throw new Error('oversized block was highlighted'); });
  assert.equal(fake.posts.length, 0);
  assert.equal(planClosedCodeHighlight('const open = 1;', 'ts', false).action, 'skip');
});

test('a failed worker falls back without blocking the caller', () => {
  const fake = fakeTransport();
  fake.fail();
  const client = createCodeHighlightClient({
    transport: fake.transport,
    highlight: () => ({ html: '&lt;script&gt;', language: 'typescript' }),
    schedule: (run) => run(),
  });
  const seen: Array<string | null> = [];
  client.request('const fallback = 1;', 'ts', (value) => seen.push(value.html));
  assert.deepEqual(seen, ['&lt;script&gt;']);
});

test('highlight.js still escapes markup before it can reach the DOM', () => {
  const result = highlightCode('<script>alert(1)</script>\nconst ok = 1;', 'js');
  assert.match(result.html ?? '', /&lt;script&gt;/);
  assert.doesNotMatch(result.html ?? '', /<script>/);
});

test('the worker entry is the packaged module worker', () => {
  const worker = readFileSync(new URL('./codeHighlight.worker.ts', import.meta.url), 'utf8');
  const entry = readFileSync(new URL('./codeHighlightWorkerEntry.ts', import.meta.url), 'utf8');
  assert.match(worker, /MAX_HIGHLIGHT_CHARS/);
  assert.match(worker, /highlightCode/);
  assert.match(worker, /loadHighlightLanguage/);
  assert.match(entry, /new Worker\(new URL\('\.\/codeHighlight\.worker\.ts', import\.meta\.url\), \{ type: 'module' \}\)/);
});
