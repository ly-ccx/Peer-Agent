// JS-produced persisted bytes, reopened through the shipped native shell.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

const binary = resolve(process.env.PEER_NATIVE_TEST_BINARY ?? 'target/debug/peer-native');
const golden = JSON.parse(
  readFileSync(
    new URL('../../packages/protocol/contracts/native-cli/session-shell.json', import.meta.url),
    'utf8',
  ),
);
for (const fixture of golden.cases) {
  const home = mkdtempSync(join(tmpdir(), 'peer-session-contract-'));
  try {
    const dir = join(home, 'conversations');
    mkdirSync(dir);
    writeFileSync(join(dir, '.goal-to-plan-migrated'), 'fixture');
    for (const [name, rows] of [
      ['index', fixture.index],
      ['a', fixture.messages],
    ]) {
      writeFileSync(join(dir, name + '.jsonl'), rows.map((row) => JSON.stringify(row) + '\n').join(''));
    }
    if (fixture.sidecar) writeFileSync(join(dir, 'a.stream.json'), JSON.stringify(fixture.sidecar));
    const run = (...args: string[]) =>
      spawnSync(binary, args, {
        env: { HOME: home, PEER_AGENT_HOME: home, PATH: '/nonexistent' },
        encoding: 'utf8',
      });
    const list = run('sessions', 'list');
    assert.equal(list.status, fixture.expectedList.exitCode);
    const lines = (values: string[]) => values.map((line) => line + '\n').join('');
    assert.equal(list.stdout, lines(fixture.expectedList.stdout));
    assert.equal(list.stderr, lines(fixture.expectedList.stderr));
    if (fixture.expectedMarkdown !== null) {
      const exported = run('export', 'a');
      assert.equal(exported.status, 0, exported.stderr);
      assert.equal(exported.stdout, fixture.expectedMarkdown);
    }
  } finally {
    rmSync(home, { recursive: true, force: true });
  }
}
