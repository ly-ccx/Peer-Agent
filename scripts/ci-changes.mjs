import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

const isDocs = file => file.endsWith('.md') || /^(skills|release-notes|docs)\//.test(file);
const isCi = file => /^\.github\/(workflows|actions)\//.test(file)
  || /^scripts\/(ci-|native-cli\/verify\.mjs$|adr140-rc46-fixture\.mjs$)/.test(file)
  || /^apps\/desktop\/scripts\/(bot-|quick-chat-|fallback-vision-|startup-surface-|long-history-render-|shared-ui-convention-|seed-bot-shell-|lab-(?:main-thread|process-identity|workspace-isolate)|work-budget-fixture|perf-project-agent)/.test(file);

export function classifyChanges({ event, ref, headRef, mode, files }) {
  const l2 = files === null || event === 'schedule'
    || event === 'workflow_dispatch' && mode !== 'l1'
    || event === 'push' && ref === 'refs/heads/PeerAgent/dev/0.1.0'
    || event === 'pull_request' && headRef.startsWith('release/')
    || files.some(file => !isDocs(file) && isCi(file));
  const docsOnly = files?.length > 0 && files.every(isDocs);
  const manual = event === 'workflow_dispatch';
  const affected = (...matchers) => manual || Boolean(files?.some(file =>
    !isDocs(file) && matchers.some(matcher => matcher.test(file))));

  return {
    l2_full: l2,
    docs_only: docsOnly,
    rust: affected(/^(crates\/|Cargo\.(toml|lock)$|\.cargo\/|scripts\/native-cli\/|packages\/(?:protocol|npm-cli)\/|scripts\/(?:package-cli-archive|prepare-macos-cli-helper)(?:\.test)?\.mjs$)/),
    desktop: affected(
      /^(apps\/desktop\/|packages\/|crates\/peer-(core-rpc|project-agent|protocol|runtime|store|credential-helper)\/|capabilities\/|Cargo\.(toml|lock)$|\.cargo\/)/,
      // Desktop launches this binary with "core --stdio". Its argument
      // dispatch, startup, shutdown and crate manifest are shared with CLI.
      /^crates\/peer-cli\/(?:Cargo\.toml|src\/(?:main|lib|core_rpc|cancellation|text)\.rs)$/,
    ),
    ts: affected(/^(apps\/|packages\/|scripts\/|marketplace\/|capabilities\/|package\.json$|pnpm-(lock\.yaml|workspace\.yaml)$|tsconfig.*\.json$|\.npmrc$)/),
  };
}

function changedRange(event, payload) {
  if (event === 'pull_request') {
    return [payload.pull_request.base.sha + '...' + payload.pull_request.head.sha];
  } else if (event === 'push') {
    // A newly created ref has no prior tree. Run the full workflow.
    if (/^0+$/.test(payload.before)) return null;
    return [payload.before, payload.after];
  }
  return [];
}

function changedFiles(event, payload, range) {
  if (!range?.length) return range;
  try {
    // Renames count as removal from the source category and addition to the destination.
    return execFileSync('git', ['diff', '--name-only', '--no-renames', '-z', ...range, '--'], { encoding: 'utf8' })
      .split('\0').filter(Boolean);
  } catch (error) {
    if (event !== 'push' || !payload.forced) throw error;
    console.warn('The pre-force-push commit is unavailable. Running full CI.');
    return null;
  }
}

function checkDocs(files, range) {
  const markdown = files.filter(file => file.endsWith('.md') && existsSync(file));
  execFileSync('git', ['--literal-pathspecs', 'diff', '--check', ...range, '--', ...files], { stdio: 'inherit' });
  const failures = [];
  for (const file of markdown) {
    const document = readFileSync(file, 'utf8').replace(/^ *(?:`{3,}|~{3,}).*\n[\s\S]*?^ *(?:`{3,}|~{3,})[^\n]*$/gm, '');
    for (const [, target] of document.matchAll(/\[[^\]\n]+\]\(<?([^\s)>]+)>?(?:\s+"[^"]*")?\)/g)) {
      if (/^(?:[a-z][a-z0-9+.-]*:|\/|#)/i.test(target)) continue;
      const filename = decodeURIComponent(target.split('#')[0]);
      if (!existsSync(path.resolve(path.dirname(file), filename))) failures.push(`${file} → ${target}`);
    }
  }
  if (failures.length) throw Error(`Broken relative Markdown links:\n${failures.join('\n')}`);
  console.log(`Checked relative links in ${markdown.length} changed Markdown files.`);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const event = process.env.GITHUB_EVENT_NAME;
  const payload = JSON.parse(readFileSync(process.env.GITHUB_EVENT_PATH, 'utf8'));
  const range = changedRange(event, payload);
  const files = changedFiles(event, payload, range);
  if (process.argv.includes('--check-docs')) {
    const docs = files?.filter(isDocs) ?? [];
    if (docs.length) checkDocs(docs, range);
  } else {
    const flags = classifyChanges({
      event, ref: process.env.GITHUB_REF, headRef: process.env.GITHUB_HEAD_REF ?? '',
      mode: payload.inputs?.mode, files,
    });
    const sha = execFileSync('git', ['rev-parse', 'HEAD'], { encoding: 'utf8' }).trim();
    for (const [key, value] of Object.entries({ ...flags, sha })) console.log(`${key}=${value}`);
  }
}
