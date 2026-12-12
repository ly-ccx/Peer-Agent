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
