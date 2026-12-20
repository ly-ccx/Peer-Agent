// Exercise every frozen routing, OS proxy and trust-selection vector in Rust.
// Public TLS / proxy / OAuth requests also run in the native_episode suite.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';

const output = execFileSync(
  'cargo',
  [
    'test',
    '--locked',
    '-p',
    'peer-runtime',
    '--lib',
    'network::',
    '--',
    '--test-threads=2',
    '--format=pretty',
  ],
  { encoding: 'utf8' },
);
for (const name of [
  'routing_matches_actual_ts_including_exact_host_and_no_proxy_precedence',
  'os_proxy_and_trust_selection_match_actual_ts',
]) {
  assert.ok(output.includes(name + ' ... ok'), output);
}
