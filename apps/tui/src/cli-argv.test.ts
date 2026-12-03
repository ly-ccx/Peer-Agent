import { describe, expect, test } from 'bun:test';

import {
  formatPeerHelp,
  parsePeerArgv,
  shouldRefuseInteractiveTui,
} from './cli-argv.ts';
import { CLI_EXIT } from './cli-exit.ts';

describe('parsePeerArgv', () => {
  test('empty argv starts the interactive TUI', () => {
    expect(parsePeerArgv([])).toEqual({ kind: 'tui' });
  });

  test('prints root help', () => {
    expect(parsePeerArgv(['--help'])).toEqual({ kind: 'help', topic: 'root' });
    expect(parsePeerArgv(['-h'])).toEqual({ kind: 'help', topic: 'root' });
  });

  test('prints exec help', () => {
    expect(parsePeerArgv(['exec', '--help'])).toEqual({ kind: 'help', topic: 'exec' });
    expect(parsePeerArgv(['exec', '-h'])).toEqual({ kind: 'help', topic: 'exec' });
  });

  test('version wins over other args', () => {
    expect(parsePeerArgv(['exec', '--version'])).toEqual({ kind: 'version' });
    expect(parsePeerArgv(['-v'])).toEqual({ kind: 'version' });
  });

  test('parses exec defaults', () => {
    expect(parsePeerArgv(['exec', 'list files'])).toEqual({
      kind: 'exec',
      options: {
        access: 'session',
        tools: undefined,
        outputFormat: 'text',
        provider: undefined,
        model: undefined,
        effort: undefined,
        mode: 'chat',
        fast: false,
        workspace: undefined,
        maxTurns: undefined,
        promptParts: ['list files'],
      },
    });
  });

  test('parses exec flags including inline values', () => {
    const parsed = parsePeerArgv([
      'exec',
      '--access=full',
      '--tools',
      'bash,file',
      '--output-format',
      'json',
      '--provider=openai-1',
      '--model',
      'gpt-5.4',
      '--effort=max',
      '--mode',
      'plan',
      '--workspace=/tmp/ws',
      '--max-turns',
      '80',
      '--',
      'fix',
      'tests',
    ]);
    expect(parsed).toEqual({
      kind: 'exec',
      options: {
        access: 'full',
        tools: ['bash', 'file'],
        outputFormat: 'json',
        provider: 'openai-1',
        model: 'gpt-5.4',
        effort: 'max',
        mode: 'plan',
        fast: false,
        workspace: '/tmp/ws',
        maxTurns: 80,
        promptParts: ['fix', 'tests'],
      },
    });
  });

  test('rejects unknown exec flags and bad values', () => {
    expect(parsePeerArgv(['exec', '--nope'])).toMatchObject({
      kind: 'error',
      exitCode: CLI_EXIT.usage,
    });
    expect(parsePeerArgv(['exec', '--access', 'skip'])).toMatchObject({
      kind: 'error',
      message: 'peer exec: --access must be ask, session, or full',
    });
    expect(parsePeerArgv(['exec', '--max-turns', '0'])).toMatchObject({
      kind: 'error',
      message: 'peer exec: --max-turns must be a positive integer',
    });
  });

  test('parses update and rejects extra arguments', () => {
    expect(parsePeerArgv(['update'])).toEqual({ kind: 'update', checkOnly: false });
    expect(parsePeerArgv(['update', '--check'])).toEqual({ kind: 'update', checkOnly: true });
    expect(parsePeerArgv(['update', '--help'])).toEqual({ kind: 'help', topic: 'update' });
    expect(parsePeerArgv(['update', '--force'])).toMatchObject({
      kind: 'error',
      message: 'peer update: unknown option --force',
      exitCode: CLI_EXIT.usage,
    });
    expect(parsePeerArgv(['update', 'now'])).toMatchObject({
      kind: 'error',
      message: 'peer update: unexpected argument now',
    });
  });

  test('parses exec --fast as a boolean flag', () => {
    expect(parsePeerArgv(['exec', '--fast', 'hello'])).toMatchObject({
      kind: 'exec',
      options: { fast: true, promptParts: ['hello'] },
    });
    expect(parsePeerArgv(['exec', '--fast=true'])).toMatchObject({
      kind: 'error',
      message: 'peer exec: --fast does not take a value',
    });
  });
});

describe('formatPeerHelp', () => {
  test('root help does not start a session and mentions exec', () => {
    const help = formatPeerHelp('root', 'peer 0.0.0-test');
    expect(help).toContain('peer 0.0.0-test');
    expect(help).toContain('peer exec');
    expect(help).toContain('peer update');
    expect(help).not.toContain('OpenTUI');
  });

  test('update help documents check-only and separate channels', () => {
    const help = formatPeerHelp('update', 'peer 0.0.0-test');
    expect(help).toContain('peer update --check');
    expect(help).toContain('rc (-rc.N)');
    expect(help).toContain('PEER_AGENT_NO_UPDATE_CHECK=1');
  });

  test('exec help documents default session and required full for evals', () => {
    const help = formatPeerHelp('exec', 'peer 0.0.0-test');
    expect(help).toContain('--access ask|session|full');
    expect(help).toContain('default: session');
    expect(help).toContain('--access full');
    expect(help).toContain('--provider <id>');
    expect(help).toContain('provider::model');
    expect(help).toContain('Do not join with /');
    expect(help).toContain('--max-turns <n>');
    expect(help).toContain('default: none');
    expect(help).toContain('--fast');
  });
});

describe('shouldRefuseInteractiveTui', () => {
  test('refuses when stdout is not a TTY', () => {
    expect(shouldRefuseInteractiveTui(false)).toBe(true);
    expect(shouldRefuseInteractiveTui(undefined)).toBe(true);
    expect(shouldRefuseInteractiveTui(true)).toBe(false);
  });
});

test('bots, classic and global are explicit interactive entry routes', () => {
  expect(parsePeerArgv(['bots'])).toEqual({kind:'tui',bots:true});
  expect(parsePeerArgv(['--classic'])).toEqual({kind:'tui',classic:true});
  expect(formatPeerHelp('root')).toContain('peer bots');
  expect(formatPeerHelp('root')).toContain('peer --classic');
  expect(formatPeerHelp('root')).toContain('even when a bot is bound');
  expect(parsePeerArgv(['--global'])).toEqual({ kind: 'tui', global: true });
  expect(parsePeerArgv(['--global', '--classic'])).toMatchObject({ kind: 'error', exitCode: 2 });
  expect(parsePeerArgv(['--global', '--help'])).toEqual({ kind: 'help', topic: 'root' });
  expect(formatPeerHelp('root')).toContain('Open the global Peer bot, even when hidden');
  expect(formatPeerHelp('root')).toContain('Ctrl+B or F2 to switch bots, or type /classic');
});

test('bot exec keeps the bound model and accepts only a bounded input wait', () => {
  const parsed = parsePeerArgv(['exec', '--bot', '--input-id', 'retry-1', '--wait-ms', '100', 'hello']);
  expect(parsed).toMatchObject({ kind: 'exec', options: { bot: { inputId: 'retry-1', waitMs: 100 }, promptParts: ['hello'] } });
  for (const args of [['--bot', '--access', 'full'], ['--bot', '--model', 'other'], ['--bot', '--wait-ms', '1800001'], ['--input-id', 'retry-1']])
    expect(parsePeerArgv(['exec', ...args, 'hello']).kind).toBe('error');
});
