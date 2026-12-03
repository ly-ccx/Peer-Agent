// Replay a shrunk path with node --test --test-name-pattern=<original property>.
export const propertyOptions = {
  numRuns: Number(process.env.FC_RUNS ?? 64),
  seed: Number(process.env.FC_SEED ?? 5147),
  ...(process.env.FC_PATH ? { path: process.env.FC_PATH, endOnFailure: true } : {}),
};
