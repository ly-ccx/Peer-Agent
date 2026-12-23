// Generate completions from public native help. The parser vectors remain fixed
// and are replayed against peer-native by crates/peer-cli/tests/completions.rs.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

const binary = resolve(process.env.PEER_NATIVE_TEST_BINARY ?? 'target/debug/peer-native');
const home = mkdtempSync(join(tmpdir(), 'peer-shell-contract-'));
const help = (...args: string[]) =>
  execFileSync(binary, [...args, '--help'], {
    cwd: home,
    env: { HOME: home, PEER_AGENT_HOME: home, PATH: '/nonexistent' },
    encoding: 'utf8',
  }).trimEnd();
const file = new URL('../../packages/protocol/contracts/native-cli/shell-completions.json', import.meta.url);
try {
  const rootHelp = help();
  const commands = new Map<string, string>();
  for (const line of rootHelp.split('\n')) {
    const match = /^  peer ([a-z][a-z0-9-]*)\b(.*)/.exec(line);
    if (match && !commands.has(match[1]))
      commands.set(
        match[1],
        match[2]
          .trim()
          .split(/\s{2,}/)
          .at(-1) || match[1],
      );
  }
  commands.set('skill', 'Alias for skills');
  commands.set('help', 'Show help');
  commands.set('version', 'Print the version');
  const children = new Map<string, string[]>();
  const add = (path: string, values: string[]) => children.set(path, [...new Set(values)]);
  add('sessions', ['list', 'resume', 'delete', '--help']);
  add('sessions delete', ['--yes']);
  add('models', ['auth', 'logout', 'status', 'reconcile']);
  add('mcp', ['auth', 'refresh']);
  add('core', ['--stdio', '--daemon', 'status', 'stop']);
  add('core --daemon', ['--socket', '--quiet']);
  add('core status', ['--json']);
  const daemonUsage = [...help('daemon').matchAll(/^  peer daemon (\w+)(.*)$/gm)];
  const daemonActions = [...new Set(daemonUsage.map(([, action]) => action))];
  add('daemon', daemonActions);
  add('recover', ['--plan', '--session']);
  add('completions', ['bash', 'zsh', 'fish']);
  add('update', ['--check', '--help']);
  add('export', ['--output', '--force', '--help']);
  add('bots', ['session', 'matter', 'memory-policy', '--json', '--standalone']);
  add(
    'bots session',
    help('bots', 'session')
      .match(/<(show\|decide)>/)![1]
      .split('|'),
  );
  const matterHelp = help('matter');
  const matter = [...matterHelp.matchAll(/peer matter ([a-z-]+)/g)].map((m) => m[1]);
  assert.ok(matter.length >= 6);
  add('matter', matter);
  add('bots matter', matter);
  const workspaceActions = new Map<string, string[]>();
  for (const family of ['browser', 'group', 'page', 'routine', 'vault', 'skills', 'skill']) {
    assert.ok(commands.has(family));
    const actions = help(family)
      .match(/<([^>]+)>/)![1]
      .split(/\s*\|\s*/);
    workspaceActions.set(family, actions);
    add(
      family,
      actions.map((action) => action.split(' ')[0]),
    );
    for (const action of actions.filter((a) => a.includes(' '))) {
      const [prefix, sub] = action.split(' ');
      const key = family + ' ' + prefix;
      add(key, [...(children.get(key) ?? []), sub]);
    }
  }
  const optionNames = (usage: string) => [...new Set(usage.match(/--[a-z][a-z0-9-]*/g) ?? [])];
  for (const action of daemonActions) {
    const usage = daemonUsage.filter(([, name]) => name === action).map(([, , options]) => options);
    add('daemon ' + action, optionNames(usage.join('\n')));
  }
  add('exec', [...optionNames(help('exec')), '--plan']);
  add('result', optionNames(help('result')));
  add('bots memory-policy', ['--workspace', '--set', '--json', '--standalone']);
  for (const action of children.get('bots session')!)
    add('bots session ' + action, optionNames(help('bots', 'session', action)));
  for (const action of matter) {
    const usage = matterHelp.split('\n').find((line) => line.includes('peer matter ' + action + ' '))!;
    const options = [...optionNames(usage), '--workspace', '--json'];
    add('matter ' + action, options);
    add('bots matter ' + action, options);
  }
  for (const [family, actions] of workspaceActions) {
    for (const action of actions) add(family + ' ' + action, optionNames(help(family, ...action.split(' '))));
  }
  const context = JSON.parse(execFileSync(binary, ['agent-context', '--json'], {
    cwd: home, env: { HOME: home, PATH: '/nonexistent' }, encoding: 'utf8',
  })).data;
  const { binaryVersion, commands: catalog, ...metadata } = context;
  assert.equal(binaryVersion, readFileSync(new URL('../../VERSION', import.meta.url), 'utf8').trim());
  const snapshot = new URL('agent-context.json', file);
  // Keep one command per line so a descriptor change yields a focused review.
  const encoded = JSON.stringify(metadata).slice(0, -1) + ',"commands":[\n' +
    catalog.map((entry: unknown) => JSON.stringify(entry)).join(',\n') + '\n]}\n';
  if (process.argv.includes('--write')) writeFileSync(snapshot, encoded);
  else assert.equal(readFileSync(snapshot, 'utf8').replaceAll('\r\n', '\n'), encoded);
  for (const entry of catalog) {
    for (const path of [entry.path, ...entry.aliases] as string[][]) {
      if (!path.length || path[0].startsWith('-')) continue;
      if (path[0] === 'bot' && !commands.has('bot')) commands.set('bot', 'Compatibility alias for bots matter');
      for (let i = 1; i < path.length; i++) {
        const parent = path.slice(0, i).join(' ');
        add(parent, [...(children.get(parent) ?? []), path[i]]);
      }
      const key = path.join(' ');
      if (entry.flags.length) add(key, [...(children.get(key) ?? []), ...entry.flags.map((f: { name: string }) => f.name)]);
    }
  }
  const flags = ['--global', '--classic', '--help', '--version'];
  const flagDescriptions = [
    'Open the global Peer bot, even when hidden',
    'Open task mode',
    'Show help',
    'Print version',
  ];
  const words = [...commands.keys(), ...flags].join(' ');
  const bash = [
    '_peer() {',
    '  local cur="${COMP_WORDS[COMP_CWORD]}" path="" i',
    '  for ((i=1; i<COMP_CWORD; i++)); do path="${path:+$path }${COMP_WORDS[i]}"; done',
    '  case "$path" in',
    `    '') COMPREPLY=( $(compgen -W "${words}" -- "$cur") ) ;;`,
    ...[...children].map(
      ([path, items]) => `    '${path}') COMPREPLY=( $(compgen -W "${items.join(' ')}" -- "$cur") ) ;;`,
    ),
    '    *) COMPREPLY=() ;;',
    '  esac',
    '}',
    'complete -F _peer peer',
    '',
  ].join('\n');
  const zsh = [
    '#compdef peer',
    '_peer() {',
    '  local -a commands',
    '  commands=(',
    ...[...commands].map(([name, description]) => `    '${name}:${description.replaceAll("'", "'\\''")}'`),
    '  )',
    '  if (( CURRENT == 2 )); then',
    '    _describe command commands',
    `    _arguments ${flags.map((f, i) => "'" + f + '[' + flagDescriptions[i] + "]'").join(' ')}`,
    '    return',
    '  fi',
    '  case "${(j: :)words[2,CURRENT-1]}" in',
    ...[...children].map(([path, items]) =>
      path === 'export'
        ? "    export) _arguments '--output[Write to a file]:file:_files' '--force[Overwrite]' '--help[Show help]' ;;"
        : `    '${path}') compadd -- ${items.join(' ')} ;;`,
    ),
    '  esac',
    '}',
    'if (( ${+functions[compdef]} )); then compdef _peer peer; fi',
    '',
  ].join('\n');
  const fish = [
    ...[...commands].map(
      ([name, desc]) =>
        `complete -c peer -n __fish_use_subcommand -a ${name} -d '${desc.replaceAll("'", "\\'")}'`,
    ),
    ...flags.map(
      (flag, i) =>
        `complete -c peer -n __fish_use_subcommand -l ${flag.slice(2)} -d '${flagDescriptions[i]}'`,
    ),
    ...[...children].flatMap(([path, items]) =>
      items.map(
        (item) =>
          `complete -c peer -n 'contains -- "${path}" (string join " " (commandline -opc)[2..-1])' ${item === '--output' ? '-l output -r -F' : item.startsWith('--') ? '-l ' + item.slice(2) : '-a ' + item}`,
      ),
    ),
    '',
  ].join('\n');
  const stored = JSON.parse(readFileSync(file, 'utf8'));
  const next = { ...stored, scripts: { bash, zsh, fish }, help: help('completions'), rootHelp };
  if (process.argv.includes('--write')) writeFileSync(file, JSON.stringify(next, null, 2) + '\n');
  else assert.deepEqual(stored, next);
} finally {
  rmSync(home, { force: true, recursive: true });
}
