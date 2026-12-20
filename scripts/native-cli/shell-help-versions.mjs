// Match the version in each generated JSON help header without reserializing the fixture.
export const shellHelpVersions = [
  ['shell-completions.json', 'help'],
  ['shell-completions.json', 'rootHelp'],
  ['session-shell.json', 'sessions'],
  ['session-shell.json', 'doctor'],
  ['session-shell.json', 'export'],
].map(([file, key]) => ({
  file: `packages/protocol/contracts/native-cli/${file}`,
  key,
  header: new RegExp(String.raw`^( +"${key}": "peer )([^"\\\s]+)(?=\\n)`, 'gm'),
}));
