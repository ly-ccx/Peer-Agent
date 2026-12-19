#!/usr/bin/env node
// Refresh the vendored ACP Registry snapshot. Runtime startup never calls the network.
import { createHash } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const SOURCE = 'https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json';
const destination = resolve(dirname(fileURLToPath(import.meta.url)), '../packages/runtime-manifest/registry/acp-registry.json');
const mode = process.argv[2];

function fail(message) {
  console.error(message);
  process.exit(1);
}

function hasCommandFields(spec) {
  return spec && typeof spec === 'object'
    && (spec.args === undefined || (Array.isArray(spec.args) && spec.args.every(arg => typeof arg === 'string')))
    && (spec.env === undefined || (spec.env && typeof spec.env === 'object' && !Array.isArray(spec.env)
      && Object.values(spec.env).every(value => typeof value === 'string')));
}

function assertAcpRegistry(data) {
  if (!data || typeof data !== 'object' || typeof data.version !== 'string' || !data.version.trim()) {
    fail('ACP registry is missing version');
  }
  if (!Array.isArray(data.agents) || data.agents.length < 47) {
    fail(`ACP registry needs at least 47 agents, found ${data.agents?.length ?? 0}`);
  }
  const ids = new Set();
  for (const agent of data.agents) {
    if (!agent || typeof agent.id !== 'string' || !/^[a-z][a-z0-9-]{0,55}$/.test(agent.id)) {
      fail(`ACP registry agent has an invalid id: ${agent?.id}`);
    }
    if (ids.has(agent.id)) fail(`ACP registry duplicates ${agent.id}`);
    ids.add(agent.id);
    if (typeof agent.name !== 'string' || !agent.name.trim()) fail(`${agent.id} is missing a name`);
    const distribution = agent.distribution;
    if (!distribution || typeof distribution !== 'object') fail(`${agent.id} is missing distribution`);
    const kinds = ['npx', 'uvx', 'binary'].filter(kind => Object.hasOwn(distribution, kind));
    if (!kinds.length) fail(`${agent.id} has no npx, uvx, or binary distribution`);
    for (const kind of kinds) {
      const spec = distribution[kind];
      if (kind === 'binary') {
        const platforms = spec && typeof spec === 'object' && !Array.isArray(spec) ? Object.values(spec) : [];
        if (!platforms.length || platforms.some(platform => !hasCommandFields(platform)
          || typeof platform.archive !== 'string' || !platform.archive.startsWith('https://')
          || typeof platform.cmd !== 'string' || !platform.cmd.trim()
          || (platform.sha256 !== undefined && !/^[a-fA-F0-9]{64}$/.test(platform.sha256)))) {
          fail(`${agent.id} has an invalid binary distribution`);
        }
      } else if (!hasCommandFields(spec) || typeof spec.package !== 'string' || !spec.package.trim()) {
        fail(`${agent.id} has an invalid ${kind} distribution`);
      }
    }
  }
  return data;
}

if (mode === '--check' || mode === '--write-digest') {
  assertAcpRegistry(JSON.parse(readFileSync(destination, 'utf8')));
  if (mode === '--write-digest') {
    const { loadManifestCatalog } = await import('../packages/runtime-manifest/src/index.ts');
    const catalog = JSON.stringify(loadManifestCatalog(), (_key, value) =>
      value && typeof value === 'object' && !Array.isArray(value)
        ? Object.fromEntries(Object.keys(value).sort().map(key => [key, value[key]]))
        : value);
    const checksum = createHash('sha256').update(catalog).digest('hex');
    writeFileSync(resolve(dirname(destination), 'catalog.sha256'), `${checksum}\n`);
  }
  console.log(`ACP registry snapshot is valid: ${destination}`);
} else if (!mode) {
  const response = await fetch(SOURCE);
  if (!response.ok) fail(`ACP registry download failed: ${response.status}`);
  const data = assertAcpRegistry(await response.json());
  writeFileSync(destination, `${JSON.stringify(data, null, 2)}\n`);
  console.log(`Wrote ${data.agents.length} ACP registry agents to ${destination}`);
  console.log('After reviewing the snapshot, run this script with --write-digest and rerun both manifest test suites.');
} else {
  fail('Usage: node scripts/sync-acp-registry.mjs [--check | --write-digest]');
}
