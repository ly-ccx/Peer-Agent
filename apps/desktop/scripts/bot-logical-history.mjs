import { spawnSync } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

function rows(file) {
  return readFileSync(file, 'utf8').split('\n').filter(Boolean).map(JSON.parse);
}

// Once sealed, the legacy file is an alias of the first segment.
export function logicalHistory(file) {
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

export function botHistory(home, id) {
  return logicalHistory(path.join(home, 'conversations', id + '.jsonl'));
}

export function appendBotFixture(home, id, message) {
  const binary = fileURLToPath(new URL('../../../target/release/examples/bot-history-fixture', import.meta.url));
  const result = spawnSync(binary, [], {
    input: JSON.stringify({ home, id, message: { at: new Date().toISOString(), ...message } }),
    encoding: 'utf8',
  });
  if (result.error) throw result.error;
  if (result.status !== 0) throw Error(result.stdout.trim() || result.stderr);
}
