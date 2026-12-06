import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, rmSync, statSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { setJsonWriteObserver, writeJsonAtomic } from './goal-plan-files.mjs';

test('each plan write reports the serialized byte count, including a multi-megabyte body', () => {
  const secret = 'super-secret-plan-body';
  const seen = [];
  const previous = setJsonWriteObserver((sample) => seen.push({ ...sample }));
  const dir = mkdtempSync(path.join(tmpdir(), 'plan-write-'));
  const file = path.join(dir, 'plan.json');
  const expectWrite = (obj) => {
    const expected = Buffer.byteLength(JSON.stringify(obj, null, 2));
    const before = seen.length;
    writeJsonAtomic(file, obj);
    const rows = seen.slice(before);
    assert.deepEqual(rows.map((sample) => sample.phase), ['stringify', 'write']);
    assert.equal(rows[0].bytes, expected);
    assert.equal(rows[1].bytes, expected);
    assert.equal(statSync(file).size, expected);
    assert.ok(rows.every((sample) => Number.isFinite(sample.ms) && sample.ms >= 0 && sample.ms < 60_000));
    assert.equal(JSON.stringify(rows).includes(secret), false);
    return expected;
  };
  try {
    const small = expectWrite({ goal: secret, tasks: [{ title: 'keep' }] });
    assert.ok(small < 1000);
    const large = expectWrite({ goal: secret, blob: 'x'.repeat(2_000_000) });
    assert.ok(large > 2_000_000);
    assert.equal(readFileSync(file, 'utf8').includes(secret), true);
  } finally {
    setJsonWriteObserver(previous);
    rmSync(dir, { recursive: true, force: true });
  }
});

test('plan body cache evicts by entry count and encoded size, and skips an oversized body', async t => {
  const { goalPlanBodyCacheUsage, readJson } = await import('./goal-plan-files.mjs');
  const { mkdtempSync, rmSync, writeFileSync } = await import('node:fs');
  const dir = mkdtempSync(path.join(tmpdir(), 'peer-plan-cache-lru-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  for (let index = 0; index < 40; index++) {
    const file = path.join(dir, 'small-' + index);
    writeFileSync(file, JSON.stringify({ index }));
    assert.equal(readJson(file).index, index);
  }
  assert.equal(goalPlanBodyCacheUsage().entries, 32);
  const raw = JSON.stringify({ trace: 'x'.repeat(21 * 1024 * 1024) });
  for (const name of ['a', 'b']) {
    const file = path.join(dir, name);
    writeFileSync(file, raw);
    assert.ok(readJson(file).trace.length > 20 * 1024 * 1024);
    assert.ok(goalPlanBodyCacheUsage().bytes <= 32 * 1024 * 1024);
  }
  const oversized = path.join(dir, 'oversized');
  writeFileSync(oversized, JSON.stringify({ trace: 'x'.repeat(33 * 1024 * 1024) }));
  const before = goalPlanBodyCacheUsage();
  assert.ok(readJson(oversized).trace.length > 32 * 1024 * 1024);
  assert.deepEqual(goalPlanBodyCacheUsage(), before);
  t.diagnostic('cache bounded at 32 entries and 32 MiB encoded bodies');
});

test('large delegated plan bodies survive ordinary cache churn and revalidate on replacement', async t => {
  const { goalPlanBodyCacheUsage, readJson } = await import('./goal-plan-files.mjs');
  const { mkdtempSync, renameSync, rmSync, writeFileSync } = await import('node:fs');
  const dir = mkdtempSync(path.join(tmpdir(), 'peer-large-plan-cache-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const readPlan = file => readJson(file, { retainLargeDelegatedPlan: true });
  const raw = JSON.stringify({ delegationOrigin: { sessionId: 's' }, trace: 'x'.repeat(33 * 1024 * 1024) });
  const [first, second, third, replacement] = ['first', 'second', 'third', 'replacement'].map(name => path.join(dir, name));
  for (const file of [first, second, third, replacement]) writeFileSync(file, raw);
  const firstBody = readPlan(first);
  const secondBody = readPlan(second);
  for (let index = 0; index < 40; index++) {
    const file = path.join(dir, `ordinary-${index}`);
    writeFileSync(file, '{}');
    readJson(file);
  }
  assert.equal(readPlan(first), firstBody);
  assert.equal(readPlan(second), secondBody);

  readPlan(third);
  assert.equal(readPlan(second), secondBody, 'a third large plan evicts only the least-recently used body');
  assert.equal(goalPlanBodyCacheUsage().largeDelegated.entries, 2);
  const reloaded = readPlan(first);
  assert.notEqual(reloaded, firstBody);
  renameSync(replacement, first);
  assert.notEqual(readPlan(first), reloaded, 'a same-size replacement must invalidate a cached body');
  assert.deepEqual(goalPlanBodyCacheUsage().largeDelegated, { entries: 2, bytes: 2 * Buffer.byteLength(raw) });
});
