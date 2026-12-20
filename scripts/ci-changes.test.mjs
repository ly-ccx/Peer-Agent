import assert from 'node:assert/strict';
import test from 'node:test';
import { classifyChanges } from './ci-changes.mjs';

const pr = (files, headRef = 'feature/example') => classifyChanges({ event: 'pull_request', files, headRef });
const none = { l2_full: false, docs_only: false, rust: false, desktop: false, ts: false };

test('documentation takes precedence in application and crate directories', () => {
  assert.deepEqual(pr(['README.md', 'apps/desktop-nsh/README.md', 'crates/peer-cli/notes.md', 'docs/site.html', 'skills/foo/info.json', 'release-notes/v1.md', '.github/actions/ci-node/README.md']), {
    ...none, docs_only: true,
  });
  assert.deepEqual(pr(['docs/site.html', 'crates/peer-cli/src/terminal/bot_shell.rs']), { ...none, rust: true });
});

test('Rust CLI/TUI stay out of Desktop while shared crates, NSH desktop, and contracts route to their consumers', () => {
  assert.deepEqual(pr(['crates/peer-cli/src/terminal/bot_shell.rs', 'crates/peer-tui/src/lib.rs']), { ...none, rust: true });
  for (const file of ['Cargo.toml', 'src/main.rs', 'src/lib.rs', 'src/core_rpc.rs', 'src/cancellation.rs', 'src/text.rs']) {
    assert.deepEqual(pr([`crates/peer-cli/${file}`]), { ...none, rust: true, desktop: true });
  }
  assert.deepEqual(pr(['crates/peer-core-rpc/src/lib.rs']), { ...none, rust: true, desktop: true });
  assert.deepEqual(pr(['packages/protocol/src/index.ts']), { ...none, rust: true, desktop: true, ts: true });
  assert.deepEqual(pr(['scripts/package-cli-archive.mjs']), { ...none, rust: true, ts: true });
  assert.deepEqual(pr(['apps/gateway/src/main.mjs']), { ...none, ts: true });
  assert.deepEqual(pr(['apps/desktop-nsh/src/main.rs']), { ...none, desktop: true });
});

test('workflow, packaging, release, development push, and Nightly force all L2 jobs', () => {
  for (const file of ['.github/workflows/ci.yml', 'scripts/ci-test.sh', 'scripts/package-desktop-nsh.mjs', 'scripts/generate-nsh-update-manifests.mjs']) {
    assert.equal(pr([file]).l2_full, true);
  }
  assert.equal(pr(['README.md'], 'release/rc48').l2_full, true);
  assert.equal(pr(['README.md'], 'release-notes/rc48').l2_full, false);
  for (const event of [
    { event: 'schedule' },
    { event: 'workflow_dispatch' },
    { event: 'workflow_dispatch', mode: 'l2' },
    { event: 'push', ref: 'refs/heads/PeerAgent/dev/0.1.0' },
  ]) assert.equal(classifyChanges({ ...event, files: [] }).l2_full, true);
  assert.deepEqual(classifyChanges({ event: 'workflow_dispatch', mode: 'l1', files: [] }), {
    ...none, rust: true, desktop: true, ts: true,
  });
});
