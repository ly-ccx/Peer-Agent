import { spawnSync } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const fixtureBinary = fileURLToPath(new URL('../../../target/release/examples/bot-history-fixture', import.meta.url));

function runFixture(payload) {
  const result = spawnSync(fixtureBinary, [], {
    input: JSON.stringify(payload),
    encoding: 'utf8',
    maxBuffer: 64 * 1024 * 1024,
  });
  if (result.error) throw result.error;
  if (result.status !== 0) throw Error(result.stdout.trim() || result.stderr);
  const out = result.stdout.trim();
  return out ? JSON.parse(out) : null;
}

function rows(file) {
  return readFileSync(file, 'utf8').split('\n').filter(Boolean).map(JSON.parse);
}

// Once sealed, the legacy file is an alias of the first segment.
export function logicalHistory(file, { maxPages = 0 } = {}) {
  const conversationsDir = path.dirname(file);
  const home = path.dirname(conversationsDir);
  const id = path.basename(file, '.jsonl');
  if (path.basename(conversationsDir) === 'conversations'
      && existsSync(path.join(home, 'project-runtime', 'matters.sqlite'))) {
    const v10 = runFixture({ action: 'read_history', home, id, maxPages });
    if (Array.isArray(v10)) return v10;
  }
  const directory = file.slice(0, -'.jsonl'.length);
  const manifest = path.join(directory, 'manifest.jsonl');
  if (!existsSync(manifest)) return rows(file);
  const history = rows(manifest).flatMap(({ number }) => {
    if (!Number.isSafeInteger(number) || number < 1) throw Error('Invalid segment number');
    return rows(path.join(directory, 'seg-' + String(number).padStart(6, '0') + '.jsonl'));
  });
  const active = path.join(directory, 'active.jsonl');
  return existsSync(active) ? history.concat(rows(active)) : history;
}

export function botHistory(home, id, options = {}) {
  if (existsSync(path.join(home, 'project-runtime', 'matters.sqlite'))) {
    const v10 = runFixture({ action: 'read_history', home, id, maxPages: options.maxPages ?? 0 });
    if (Array.isArray(v10)) return v10;
  }
  return logicalHistory(path.join(home, 'conversations', id + '.jsonl'), options);
}

export function appendBotFixture(home, id, message) {
  const result = runFixture({ home, id, message: { at: new Date().toISOString(), ...message } });
  return result?.id ?? message.id;
}

export function migrateBotShellHomeV10(home) {
  return runFixture({ action: 'migrate_v10', home });
}

export function cutoverLegacyAutomations(home) {
  return runFixture({ action: 'cutover_routines', home });
}
