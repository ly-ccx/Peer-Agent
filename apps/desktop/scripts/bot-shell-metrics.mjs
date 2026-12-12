import assert from 'node:assert/strict';

// Retain the RC smoke budgets independently of the retired runtime-node bench.
const budgets = Object.freeze({ list: 100, search: 150, received: 300 });

export function metric(name, samples, budget = budgets[name]) {
  assert.ok(Number.isFinite(budget), 'known smoke budget required');
  assert.equal(samples.length, 5, 'five samples required');
  assert.ok(samples.every(x => Number.isFinite(x) && x >= 0), 'finite nonnegative samples required');
  const median = [...samples].sort((a, b) => a - b)[2];
  return { samples, median, budget, pass: median < budget };
}

// ADR 133 moved filtering, corpus stamps and indexing into Rust. Observe
// exactly one round trip for each production method and its actual results.
const timingSeams = [
  ['return classicCoreBridge.projectBotList({', 'const rcListStart = performance.now(); return classicCoreBridge.projectBotList({'],
  ['return { ok: true, items: items.map(withAgentStatus) };', `const result = { ok: true, items: items.map(withAgentStatus) }; globalThis.rcBotShellRecord('list', { count: result.items.length, durationMs: performance.now() - rcListStart }); return result;`],
  ['return classicCoreBridge.projectBotSearch({ query }).then(', 'const rcStart = performance.now(); return classicCoreBridge.projectBotSearch({ query }).then('],
  ['res => ({ ok: true, items: Array.isArray(res?.items) ? res.items : [], hits: Array.isArray(res?.hits) ? res.hits : [] }),',
    `res => { const result = { ok: true, items: Array.isArray(res?.items) ? res.items : [], hits: Array.isArray(res?.hits) ? res.hits : [] }; globalThis.rcBotShellRecord('search', { count: result.hits.length, totalMs: performance.now() - rcStart }); return result; },`],
];

export function observeNativeCatalog(service) {
  for (const [before, after] of timingSeams) {
    assert.equal(service.split(before).length, 2, `exact native observation seam required for ${before}`);
    service = service.replace(before, after);
  }
  return service;
}
