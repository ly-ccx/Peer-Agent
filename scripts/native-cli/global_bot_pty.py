#!/usr/bin/env python3
"""ADR 146 isolated real PTY acceptance with a loopback model and credential fixture."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time

from tui_e2e_pty import MockModelServer, PtyRunner, current_screen

CTRL_B, CTRL_P, F3, F4, F5 = b'\x02', b'\x10', b'\x1bOR', b'\x1bOS', b'\x1b[15~'
UP, DOWN, HOME, END, PAGE_DOWN = b'\x1b[A', b'\x1b[B', b'\x1b[H', b'\x1b[F', b'\x1b[6~'
ESC, ENTER = b'\x1b', b'\r'
SECRET = 'fixture-key-not-on-screen'


def paste(text):
    return b'\x1b[200~' + text.encode() + b'\x1b[201~'


def capture(runner, output, name):
    runner.drain(0.08)
    screen = current_screen(bytes(runner.captured), *runner.size)
    (output / f'{name}.txt').write_text(screen + '\n')
    return screen


def roster(home):
    file = home / 'projects' / 'registry.json'
    return json.loads(file.read_text())['projects'] if file.exists() else []


def wait_until(check, runner, timeout=8):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if value := check():
            return value
        runner.drain(0.04)
    raise AssertionError('Store receipt did not arrive')


def close(runner, output, name):
    runner.drain()
    (output / f'{name}.ansi').write_bytes(runner.captured)
    runner.close()


def settings(runner):
    runner.send(CTRL_P)
    runner.wait_screen('Commandsandshortcuts')
    runner.send(HOME + ENTER)
    runner.wait_screen('Showglobalbotinlist')


def exit_shell(runner):
    runner.send(b'\x03')
    assert runner.wait_exit() == 0


def fixture_tools(output):
    directory = output / 'tools'
    directory.mkdir()
    git_log = output / 'git-probes.txt'
    git = directory / 'git'
    git.write_text(f'#!/bin/sh\necho "${{PWD}}" >> "{git_log}"\nprintf "%s\\n" spy-branch\n')
    git.chmod(0o700)
    helper = directory / 'credential-helper'
    # File content is an isolated fixture, outside the candidate's app data.
    vault = output / 'fixture-vault.json'
    helper.write_text(f"""#!{sys.executable}
import json, pathlib, sys
request = json.load(sys.stdin)
path = pathlib.Path({str(vault)!r})
secrets = json.loads(path.read_text()) if path.exists() else {{}}
if request['action'] == 'set':
    secrets[request['key']] = request['secret']
    path.write_text(json.dumps(secrets))
    response = {{'status':'ok'}}
elif request['action'] == 'get':
    response = {{'status':'ok','secret':secrets.get(request['key'])}}
elif request['action'] == 'delete':
    secrets.pop(request['key'], None)
    path.write_text(json.dumps(secrets))
    response = {{'status':'ok'}}
else:
    raise ValueError(request['action'])
print(json.dumps({{'version':1,'ok':True,'data':response}}))
""")
    helper.chmod(0o700)
    return git_log, {'PATH': str(directory), 'PEER_CREDENTIAL_HELPER_PATH': str(helper)}


def accept(binary, output):
    output.mkdir(parents=True)
    output = output.resolve()
    cwd = output / 'unbound'
    cwd.mkdir()
    home = output / 'data'
    home.mkdir()
    (home / 'settings.json').write_text('{"language":"en-US","themeMode":"dark"}')
    git_log, env = fixture_tools(output)
    long_path = output.joinpath(*['跨项目验收目录' * 9 + str(i) for i in range(4)], '真实目标目录')
    long_path.mkdir(parents=True)
    denied = output / 'deny'
    denied.mkdir()
    requests = {
        'Deny the requested bot': {'mode':'bind','folderPath':str(denied),'displayName':'Denied project'},
        'Cancel the requested bot': {'mode':'managed','displayName':'Cancelled project'},
        'Bind the long path': {'mode':'bind','folderPath':str(long_path),'displayName':'Reviewed project',
                               'avatar':{'kind':'generated','shape':'star','color':'#6474e5','variant':0,
                                         'head':'none','neck':'moon','backdrop':True}},
        'Look up this binding': {'mode':'bind','folderPath':str(long_path),'displayName':'Ignored rename'},
    }
    model = MockModelServer(requests)
    try:
        baseline = roster(home)
        for flags, expected in [([], 2), (['--global'], 2), (['--classic'], 2),
                                (['--help'], 0), (['--version'], 0), (['bots','--json'], 0),
                                (['doctor'], None)]:
            result = subprocess.run([str(binary), *flags], cwd=cwd, stdin=subprocess.DEVNULL,
                                    capture_output=True, env={**env, 'HOME':str(cwd), 'PEER_AGENT_HOME':str(home)},
                                    check=False)
            if expected is not None:
                assert result.returncode == expected, (flags, result)
            assert roster(home) == baseline and not (home / 'global-workspace').exists(), flags

        tui = PtyRunner(binary, cwd, home, [], {**env, 'COLORTERM':'truecolor'}, size=(34, 120))
        try:
            tui.wait_screen('F3Connectamodel')
            start = capture(tui, output, '120x34-obsidian-start')
            assert 'Peer · Peer' in start and 'spy-branch' not in start
            assert not git_log.exists(), 'The global launch invoked git'
            global_entry, = roster(home)
            assert Path(global_entry['path']).resolve() == home / 'global-workspace'
            assert cwd not in [Path(row['path']).resolve() for row in roster(home)]
            tui.send(b'Deny the requested bot' + F3)
            tui.wait_screen('OpenAI-compatibleAPIkey')
            tui.send(ENTER)
            tui.wait_screen('APIbaseURL')
            tui.send(b'\x15' + paste(model.base_url) + ENTER)
            tui.wait_screen('ModelID')
            tui.send(b'mock-pty-model' + ENTER)
            tui.wait_screen('APIkey(masked)')
            tui.send(paste(SECRET))
            tui.wait_screen('********')
            capture(tui, output, '120x34-masked-key')
            tui.send(ENTER)
            tui.wait_screen('mock-pty-model')
            tui.wait_screen('Denytherequestedbot')
            assert SECRET.encode() not in tui.captured
            assert SECRET not in (home / 'llm-providers.json').read_text()
            tui.send(ENTER)
            tui.wait_screen('Pendingapproval')
            capture(tui, output, '120x34-pending-deny')
            tui.send(b'n')
            tui.wait_screen('NativeBotPTYreplysucceeded')
            assert len(roster(home)) == 1 and not list(denied.iterdir()), 'Denial produced a project effect'

            tui.send(b'Cancel the requested bot' + ENTER)
            tui.wait_screen('Createamanagedprojectbot')
            tui.send(b'2')
            tui.wait_screen('Peer·Peer')
            assert len(roster(home)) == 1 and not (cwd/'Peer').exists(), 'Cancel produced a managed project'
            tui.drain(0.3)

            tui.send(b'Bind the long path' + ENTER)
            tui.wait_screen('Reviewedproject', timeout=20)
            tui.wait_screen('Silvercat·Indigo·Moon')
            tui.resize(9, 29)
            tui.wait_screen('Enlargeterminal')
            capture(tui, output, '29x9-review-blocked')
            tui.send(b'y1')
            tui.drain(0.35)
            assert len(roster(home)) == 1, 'Tiny terminal approved a project'
            tui.resize(10, 30)
            tui.wait_screen('Pendingapproval')
            onset = capture(tui, output, '30x10-review-first-page')
            assert '真实目标目录' not in onset
            tui.send(PAGE_DOWN * 8)
            tui.wait_screen('真实目标目录')
            capture(tui, output, '30x10-review-last-page')
            tui.resize(24, 80)
            tui.wait_screen('Pendingapproval')
            tui.send(paste('1y') + ENTER + b'\x1b[121;1:2u')
            tui.drain(0.35)
            assert len(roster(home)) == 1, 'Paste, Enter or key repeat approved a project'
            tui.send(PAGE_DOWN * 6)
            tui.wait_screen('真实目标目录')
            capture(tui, output, '80x24-review-long-path')
            tui.send(ESC)
            tui.wait_screen('Approvalpending')
            tui.send(b'draft remains here')
            tui.send(F4)
            tui.wait_screen('Pendingapproval')
            tui.send(b'1')
            wait_until(lambda: len(roster(home)) == 2, tui)
            project = next(row for row in roster(home) if row != global_entry)
            assert Path(project['path']).resolve() == long_path
            tui.wait_screen('OpenReviewedproject')
            tui.wait_screen('draftremainshere')
            tui.send(F5)
            tui.wait_screen('Evidence')
            shown_evidence = capture(tui, output, '80x24-settled-evidence')
            assert re.search(r'Evidence tool-result://tc-[0-9a-f-]{36}', shown_evidence), shown_evidence
            assert 'Peer·Peer' in ''.join(capture(tui, output, '80x24-remains-in-peer').split())
            creation_trace = list((home / 'projects').rglob('*.json'))
            assert creation_trace, 'No project metadata'
            profile = json.loads((home / 'projects' / global_entry['workspaceId'] / 'profile.json').read_text())
            history = home / 'conversations' / (profile['agentConversationId'] + '.jsonl')
            expected_call = re.search(r'Evidence tool-result://(tc-[0-9a-f-]{36})', shown_evidence)[1]
            matches = [(call['result'], grant)
                       for message in map(json.loads, history.read_text().splitlines())
                       for call in message.get('segments', [])
                       if call.get('toolCallId') == expected_call
                       for grant in message.get('permissionGrants', [])
                       if grant['toolCallId'] == expected_call]
            [(result, grant)] = matches
            assert result['capabilityId'] == 'local.project.concierge.create'
            assert result['status'] == 'success' and grant['granted'] is True
            assert result['evidence']['permissionGrantId'] == grant['grantId']

            tui.send(CTRL_P)
            tui.wait_screen('OpenReviewedproject')
            tui.send(ESC)
            tui.wait_screen('draftremainshere')
            tui.send(CTRL_P)
            tui.wait_screen('Commandsandshortcuts')
            tui.send(ENTER)
            tui.wait_screen('Peer·Reviewedproject')
            assert git_log.exists() and str(home/'global-workspace') not in git_log.read_text()
            tui.send(CTRL_B)
            pinned = tui.wait_screen('[Global]Peer')
            assert any('─' * 50 in row and '╭' not in row and '╰' not in row for row in pinned.splitlines()), pinned
            capture(tui, output, '80x24-pinned')
            tui.send(b'Peer' + ENTER)
            tui.wait_screen('draftremainshere')
            # Open settings from the palette after its one reply action.
            tui.send(CTRL_P)
            tui.wait_screen('Commandsandshortcuts')
            tui.send(DOWN + ENTER)
            tui.wait_screen('Showglobalbotinlist')
            tui.send(DOWN + b' ')
            tui.wait_screen('Pinglobalbot[Off]')
            tui.send(ESC)
            tui.drain(0.12)
            tui.send(CTRL_B)
            mixed = tui.wait_screen('[Global]Peer')
            assert not any('─' * 50 in row and '╭' not in row and '╰' not in row for row in mixed.splitlines()), mixed
            capture(tui, output, '80x24-mixed')
            tui.send(ESC)
            tui.drain(0.12)
            tui.send(CTRL_P)
            tui.wait_screen('Commandsandshortcuts')
            tui.send(DOWN + ENTER)
            tui.wait_screen('Showglobalbotinlist')
            tui.send(b' ')
            tui.wait_screen('Showglobalbotinlist[Off]')
            tui.send(ESC)
            tui.wait_screen('draftremainshere')
            tui.send(CTRL_B)
            hidden_list = tui.wait_screen('Workspace')
            assert '[Global]' not in hidden_list
            tui.send(ESC)
            tui.drain(0.1)
            tui.send(b'\x03\x03')
            assert tui.wait_exit() == 0
        finally:
            close(tui, output, 'obsidian-truecolor')

        hidden = PtyRunner(binary, cwd, home, [], env, size=(24, 80))
        try:
            hidden.wait_screen('Bots')
            assert '[Global]' not in capture(hidden, output, '80x24-hidden-launch')
            exit_shell(hidden)
        finally:
            close(hidden, output, 'implicit-hidden')

        explicit = PtyRunner(binary, cwd, home, ['--global'], {**env, 'TERM':'dumb'}, size=(24, 80))
        try:
            explicit.wait_screen('Peer·Peer')
            assert not json.loads((home/'settings.json').read_text())['globalBot']['visible']
            explicit.send(CTRL_P)
            explicit.wait_screen('Commandsandshortcuts')
            explicit.send(DOWN + ENTER)
            explicit.wait_screen('Showglobalbotinlist')
            explicit.send(b' ' + DOWN + b' ')
            explicit.wait_screen('Pinglobalbot[On]')
            explicit.send(ESC)
            explicit.drain(0.12)
            explicit.send(CTRL_B)
            ascii_frame = explicit.wait_screen('[Global]Peer')
            assert '-' * 50 in ascii_frame
            assert re.search(rb'\x1b\[(?:38|48);5;', explicit.captured)
            capture(explicit, output, '80x24-ascii-ansi256-restored')
            explicit.send(ESC)
            explicit.drain(0.12)
            explicit.send(b'Look up this binding' + ENTER)
            explicit.wait_screen('Reply「Lookupthisbinding」')
            explicit.send(F5)
            explicit.wait_screen('ALREADY_BOUND')
            assert len(roster(home)) == 2
            capture(explicit, output, '80x24-already-bound')
            exit_shell(explicit)
        finally:
            close(explicit, output, 'explicit-hidden-ascii')

        bound = PtyRunner(binary, long_path, home, [], env, size=(24, 80))
        try:
            bound.wait_screen('Peer·Reviewedproject')
            exit_shell(bound)
        finally:
            close(bound, output, 'bound-project')
        assert not model.errors, model.errors
        assert len(roster(home)) == 2
        assert not (cwd/'.git').exists() and not (home/'global-workspace'/'.git').exists()
        results = {'passed': True, 'binarySha256': hashlib.sha256(binary.read_bytes()).hexdigest(),
                   'globalWorkspaceId':global_entry['workspaceId'], 'createdWorkspaceId':project['workspaceId'],
                   'sizes':[[120,34], [80,24], [30,10], [29,9]],
                   'captures':[p.name for p in sorted(output.glob('*.txt'))]}
        (output/'results.json').write_text(json.dumps(results, indent=2) + '\n')
        print(json.dumps(results))
    finally:
        model.close()


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--binary', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    accept(args.binary.resolve(), args.output)
