#!/usr/bin/env python3
"""Real PTY E2E tests for P6 native Bot shell, Classic chat shell, ModelPicker, approvals, and mode switching."""
import argparse
import errno
import fcntl
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import pty
import re
import select
import signal
import sqlite3
import struct
import subprocess
import sys
import termios
import threading
import time
import unicodedata


def assert_no_user_state(home):
    # Core can initialize the disposable projection even on a read-only visit.
    allowed = {'.store-index.lease', 'store-index.sqlite', 'store-index.sqlite-wal', 'store-index.sqlite-shm'}
    for entry in home.iterdir():
        assert entry.name in allowed and not entry.is_symlink() and entry.is_file(), entry
    index = home / 'store-index.sqlite'
    if index.exists():
        # Match peer-store's SqliteReadSnapshot::Checkpointed rule: cleanly closed WAL databases
        # have no -wal/-shm sidecars and require immutable=1 under mode=ro on SQLite 3.54+.
        has_sidecars = (home / 'store-index.sqlite-wal').exists() or (home / 'store-index.sqlite-shm').exists()
        query = '?mode=ro' if has_sidecars else '?mode=ro&immutable=1'
        with sqlite3.connect(index.as_uri() + query, uri=True) as db:
            for table in ('conversations_index', 'goals_index', 'approvals_index', 'input_settlement',
                          'conversation_usage_totals', 'usage_dedup', 'conversation_segments', 'conversation_tail_index'):
                assert not db.execute(f'SELECT 1 FROM {table} LIMIT 1').fetchone(), table


def frame(delta, stop=None):
    return {'choices': [{'index': 0, 'delta': delta, 'finish_reason': stop}]}


def visible_text(raw: bytes) -> str:
    text = re.sub(rb'\x1b\[[0-?]*[ -/]*[@-~]', b'', raw).decode('utf-8', 'replace')
    return ''.join(text.split())


# Ratatui draws incremental screen diffs. Reassemble cursor-addressed text when
# asserting the current route instead of matching text anywhere in the output log.
def current_screen(raw, rows, cols):
    stream = raw.decode('utf-8', 'replace')
    screen = [[' '] * cols for _ in range(rows)]
    x = y = 0
    escapes = re.compile(r'\x1b\[(?P<csi>[0-?]*[ -/]*)(?P<cmd>[@-~])|\x1b\][^\x07]*?(?:\x07|\x1b\\)|\x1b.')
    index = 0
    while index < len(stream):
        char = stream[index]
        index += 1
        if char == '\x1b':
            match = escapes.match(stream, index - 1)
            if not match:
                continue
            index = match.end()
            params, cmd = match.group('csi', 'cmd')
            if params is None or re.search('[^0-9;]', params):
                continue
            values = [int(item or 0) for item in params.split(';')]
            first = values[0] or 1
            if cmd in ('H', 'f'):
                y, x = first - 1, (values[1] or 1) - 1 if len(values) > 1 else 0
            elif cmd == 'G':
                x = first - 1
            elif cmd == 'J' and values[0] in (2, 3):
                screen = [[' '] * cols for _ in range(rows)]
            elif cmd == 'K' and 0 <= y < rows:
                start = 0 if values[0] in (1, 2) else x
                end = x + 1 if values[0] == 1 else cols
                screen[y][start:end] = [' '] * max(0, end - start)
            continue
        if char == '\r':
            x = 0
        elif char == '\n':
            y += 1
        elif char >= ' ' and char != '\x7f' and 0 <= y < rows and 0 <= x < cols:
            if unicodedata.combining(char):
                if x > 0:
                    screen[y][x - 1] += char
                continue
            width = 2 if unicodedata.east_asian_width(char) in ('F', 'W') else 1
            screen[y][x] = char
            if width == 2 and x + 1 < cols:
                screen[y][x + 1] = ''
            x += width
    return '\n'.join(''.join(line) for line in screen)


class MockModelServer:
    def __init__(self, project_creations=None, requested_tools=None, responder=None):
        self.projects = project_creations or {}
        self.requested_tools = dict(requested_tools or {})
        self.requests = []
        self.queued_responses = []
        self.release_cancel = threading.Event()
        self.stream_started = threading.Event()
        self.errors = []
        parent = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, fmt, *args):
                pass

            def do_POST(self):
                try:
                    length = int(self.headers.get('Content-Length', '0'))
                    body = json.loads(self.rfile.read(length))
                    parent.requests.append(body)
                    self.send_response(200)
                    self.send_header('Content-Type', 'text/event-stream')
                    self.end_headers()

                    def emit(val):
                        self.wfile.write(('data: ' + json.dumps(val) + '\n\n').encode())
                        self.wfile.flush()

                    sys_msg = next((m['content'] for m in body['messages'] if m['role'] == 'system'), '')
                    last_user = next((m['content'] for m in reversed(body['messages']) if m['role'] == 'user'), '')
                    last_role = body['messages'][-1]['role']

                    if responder or parent.queued_responses:
                        delta = responder(body) if responder else parent.queued_responses.pop(0)
                        emit(frame(delta, 'tool_calls' if 'tool_calls' in delta else 'stop'))
                    elif 'Project lead rules:' in sys_msg:
                        context = next((
                            m['content'] for m in body['messages']
                            if m['role'] == 'user' and isinstance(m['content'], str) and m['content'].startswith('Host turn context.')
                        ), '')
                        prefix = 'Current input anchors: '
                        anchors = next((
                            json.loads(line.strip().removeprefix(prefix))
                            for line in f'{sys_msg}\n{context}'.splitlines()
                            if line.strip().startswith(prefix)
                        ), [])
                        creation = next((
                            parent.projects[m['content']] for m in reversed(body['messages'])
                            if m['role'] == 'user' and isinstance(m['content'], str)
                            and m['content'] in parent.projects
                        ), None)
                        scenario = next((m['content'] for m in reversed(body['messages'])
                                         if m['role'] == 'user' and isinstance(m['content'], str)
                                         and m['content'] in parent.requested_tools), None)
                        if scenario and last_role == 'user':
                            tool, args = parent.requested_tools.pop(scenario)
                            emit(frame({'tool_calls': [{'index': 0, 'id': 'phase3-tool',
                                'type': 'function', 'function': {'name': tool, 'arguments': json.dumps(args)}}]}, 'tool_calls'))
                        elif creation and last_role == 'user':
                            emit(frame({'tool_calls': [{
                                'index': 0,
                                'id': 'concierge-create',
                                'type': 'function',
                                'function': {
                                    'name': 'create_project_bot',
                                    'arguments': json.dumps(creation),
                                },
                            }]}, 'tool_calls'))
                        elif anchors:
                            emit(frame({'tool_calls': [{
                                'index': 0,
                                'id': 'bot-reply-call',
                                'type': 'function',
                                'function': {
                                    'name': 'post_reply',
                                    'arguments': json.dumps({
                                        'replyTo': [anchors[0]],
                                        'text': 'Native Bot PTY reply succeeded.'
                                    })
                                }
                            }]}, 'tool_calls'))
                        else:
                            emit(frame({'content': 'NO_REPLY'}, 'stop'))
                    elif last_user == 'Stream and cancel':
                        emit(frame({'content': 'Partial classic output'}))
                        parent.stream_started.set()
                        parent.release_cancel.wait(10)
                        return
                    elif last_user == 'Write demo.txt' and last_role == 'user':
                        emit(frame({'tool_calls': [{
                            'index': 0,
                            'id': 'classic-write-1',
                            'type': 'function',
                            'function': {
                                'name': 'write_file',
                                'arguments': json.dumps({
                                    'path': 'demo.txt',
                                    'content': 'hello from native classic tui\n'
                                })
                            }
                        }]}, 'tool_calls'))
                    elif last_user == 'Write demo.txt' and last_role == 'tool':
                        emit(frame({'content': 'Classic write finished cleanly.'}, 'stop'))
                    elif last_user == 'Continue classic':
                        emit(frame({'content': 'Classic resumed cleanly.'}, 'stop'))
                    else:
                        emit(frame({'content': f'Echo: {last_user}'}, 'stop'))

                    emit({'choices': [], 'usage': {'prompt_tokens': 10, 'completion_tokens': 5}})
                    self.wfile.write(b'data: [DONE]\n\n')
                    self.wfile.flush()
                except Exception as exc:
                    parent.errors.append(repr(exc))

        self.server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        self.base_url = f'http://127.0.0.1:{self.server.server_address[1]}/v1'

    def close(self):
        self.release_cancel.set()
        self.server.shutdown()
        self.server.server_close()


class PtyRunner:
    def __init__(self, binary: Path, cwd: Path, data_home: Path, args, extra_env=None, size=(40, 120)):
        self.master, self.slave = pty.openpty()
        self.size = size
        fcntl.ioctl(self.slave, termios.TIOCSWINSZ, struct.pack('HHHH', *size, 0, 0))
        self.original = termios.tcgetattr(self.slave)
        env = {
            'PATH': '/nonexistent',
            'HOME': str(cwd),
            'PEER_AGENT_HOME': str(data_home),
            'TERM': 'xterm-256color',
            'LANG': 'en_US.UTF-8',
        }
        if extra_env:
            env.update(extra_env)
        self.proc = subprocess.Popen(
            [str(binary), *args],
            stdin=self.slave,
            stdout=self.slave,
            stderr=self.slave,
            cwd=cwd,
            start_new_session=True,
            env=env,
        )
        self.captured = bytearray()

    def drain(self, seconds=0.05):
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            ready, _, _ = select.select([self.master], [], [], 0.02)
            if ready:
                try:
                    chunk = os.read(self.master, 65536)
                    if not chunk:
                        break
                    self.captured.extend(chunk)
                except OSError as err:
                    if err.errno != errno.EIO:
                        raise
                    break

    def wait_text(self, needle: str, timeout=10.0, since: int = 0):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            self.drain(0.04)
            if needle in visible_text(bytes(self.captured[since:])):
                return
            if self.proc.poll() is not None:
                break
        raise AssertionError(
            f'Timed out waiting for {needle!r}; exit={self.proc.poll()}; '
            f'tail={visible_text(bytes(self.captured[since:]))[-600:]!r}'
        )

    def wait_screen(self, needle, timeout=10, absent=()):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            self.drain(0.04)
            screen = current_screen(bytes(self.captured), *self.size)
            if needle in ''.join(screen.split()) and all(text not in screen for text in absent):
                return screen
            if self.proc.poll() is not None:
                break
        raise AssertionError(f'Current frame missing {needle!r}; exit={self.proc.poll()}\n{screen}')

    def send(self, data: bytes):
        os.write(self.master, data)

    def resize(self, rows, cols):
        self.size = rows, cols
        fcntl.ioctl(self.slave, termios.TIOCSWINSZ, struct.pack('HHHH', *self.size, 0, 0))
        os.kill(self.proc.pid, signal.SIGWINCH)

    def wait_exit(self, timeout=8.0) -> int:
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            self.drain(0.04)
            code = self.proc.poll()
            if code is not None:
                return code
        raise AssertionError(f'Process did not exit in {timeout}s')

    def close(self):
        if self.proc.poll() is None:
            try:
                os.killpg(self.proc.pid, signal.SIGTERM)
                self.proc.wait(timeout=3)
            except Exception:
                try:
                    os.killpg(self.proc.pid, signal.SIGKILL)
                    self.proc.wait(timeout=3)
                except Exception:
                    pass
        os.close(self.master)
        os.close(self.slave)


def matter_core(binary, home, operation):
    env = {**os.environ, 'HOME': str(home), 'PEER_AGENT_HOME': str(home)}
    with subprocess.Popen([str(binary), 'core', '--stdio'], stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, text=True, env=env, cwd=home) as core:
        request_id = 0

        def call(method, params):
            nonlocal request_id
            request_id += 1
            core.stdin.write(json.dumps({'jsonrpc': '2.0', 'id': request_id, 'method': method, 'params': params}) + '\n')
            core.stdin.flush()
            for line in core.stdout:
                frame = json.loads(line)
                if frame.get('id') == request_id:
                    assert 'error' not in frame, frame
                    return frame['result']
            raise AssertionError(f'Core closed before {method} responded')

        call('core.initialize', {'protocolVersion': 1, 'client': {'name': 'matter-pty', 'version': '1'}})
        try:
            return operation(call)
        finally:
            call('core.shutdown', {})


def seed_matter(binary, home, workspace, project):
    def seed(call):
        assert call('project.bot.hostConfigure', {'enabled': True})['ok']
        scope = {'workspaceId': workspace}
        parent = call('project.bot.get', scope)['profile']['agentConversationId']
        original = {
            'planId': 'pty-settings-plan', 'conversationId': 'pty-worker-thread',
            'title': 'R3 implement settings', 'goal': 'Preserve older settings',
            'status': 'completed', 'targetWorkspacePath': str(project),
            'updatedAt': '2026-11-30T12:00:00.000Z', 'createdAt': '2026-11-30T12:00:00.000Z',
            'delegationOrigin': {
                'workspaceId': workspace, 'sessionId': 'ac03e57c-frost-implementation',
                'parentConversationId': parent, 'workerConversationId': 'pty-worker-thread', 'anchorMessageId': 'pty-anchor',
                'phase': 'completed', 'followUpEpoch': 2, 'lastWorkerOutput': 'Worker output from the saved Run.',
                'modelSelection': {'worker': {'modelId': 'gpt-6.2-sol', 'reasoningEffort': 'high'}},
            },
            'resultAcceptance': {'acceptedBy': 'user', 'acceptedAt': '2026-11-30T12:00:00.000Z'},
        }
        plans = home / 'goal-plans'
        plans.mkdir(exist_ok=True)
        (plans / 'pty-settings-plan.json').write_text(json.dumps(original) + '\n')
        with (plans / 'index.jsonl').open('a') as index:
            index.write(json.dumps({key: original[key] for key in (
                'planId', 'conversationId', 'title', 'status', 'createdAt', 'updatedAt',
            )}) + '\n')
        created = call('project.matter.create', {
            **scope, 'operationId': 'pty-create',
            'brief': {'title': 'Check persistence', 'goal': 'Retain settings after restart',
                      'doneMeans': [{'id': 'restart', 'status': 'open', 'text': 'Settings survive restart'}]},
        })
        assert created['ok'], created
        matter = {**scope, 'matterId': created['matterId']}
        claimed = call('project.matter.claim_session', {
            **scope, 'operationId': 'pty-claim',
            'claim': {'sessionId': original['delegationOrigin']['sessionId'], 'matterId': created['matterId'],
                      'revision': created['revision']},
        })
        assert claimed['ok'], claimed
        asked = call('project.matter.update', {
            **matter, 'operationId': 'pty-wait',
            'revision': claimed['revision'], 'briefRevision': claimed['briefRevision'],
            'patch': {'decision': {'context': 'Old settings exist', 'question': 'Keep both fields?',
                                   'options': [{'id': 'keep', 'label': 'Keep both', 'recommended': True},
                                               {'id': 'trim', 'label': 'Keep one'}]}},
        })
        assert asked['ok'], asked
        extra = call('project.matter.create', {
            **scope, 'operationId': 'pty-second-matter',
            'brief': {'title': 'Review CI', 'goal': 'Verify all platforms', 'doneMeans': 'CI is green'},
        })
        assert extra['ok'], extra
        return matter, asked['seq'] + 1
    return matter_core(binary, home, seed)


def run_frost(binary, output, env, c1_ws, c1_home):
    # Case 6: the live TUI uses the same SQLite decisions, comments and Runs as Core.
    c6_ws = output / 'second-frost-bot'
    c6_ws.mkdir()
    second = PtyRunner(binary, c6_ws, c1_home, ['bots'], extra_env=env)
    try:
        second.wait_screen('case1-ws')
        second.send(b'\x10')
        second.wait_screen('命令与快捷键')
        second.send(b'\x1b[B\r')
        second.wait_screen('把这个目录绑定为机器人')
        second.send(b'\r')
        second.wait_text('·second-frost-bot')
        second.send(b'\x03')
        assert second.wait_exit() == 0
    finally:
        second.close()
    registry = json.loads((c1_home / 'projects/registry.json').read_text())
    first_id = next(row['workspaceId'] for row in registry['projects'] if Path(row['path']) == c1_ws)
    second_id = next(row['workspaceId'] for row in registry['projects'] if Path(row['path']) == c6_ws)

    def verify_takeover(call):
        assert call('project.bot.hostConfigure', {'enabled': True})['ok']
        created = call('project.matter.create', {
            'workspaceId': second_id, 'operationId': 'pty-host-lease',
            'brief': {'title': 'Check host handoff', 'goal': 'Test takeover', 'doneMeans': 'Terminal owns lease'},
        })
        assert created['ok'], created
        held = PtyRunner(binary, c6_ws, c1_home, [], extra_env=env, size=(24, 80))
        try:
            hosted = held.wait_screen('●Desktop托管')
            assert 'Ctrl+T' in hosted.splitlines()[1], hosted
            assert not re.search(r'desktop-[0-9a-f-]{36}', hosted), hosted
            held.send(b'\x14')  # Ctrl+T, using the existing /takeover request.
            local = held.wait_screen('●本机执行', timeout=12)
            assert '当前持有执行权' not in local, local
            held.send(b'\x03')
            assert held.wait_exit() == 0
        finally:
            held.close()

    matter_core(binary, c1_home, verify_takeover)
    scope, decision_seq = seed_matter(binary, c1_home, first_id, c1_ws)
    matter = PtyRunner(binary, c1_ws, c1_home, [], extra_env={**env, 'COLORTERM': 'truecolor'}, size=(34, 120))
    try:
        matter.wait_screen('·case1-ws')
        matter.send(b'\x1b[200~Main chat draft\x1b[201~')
        matter.wait_screen('Mainchatdraft')
        matter.send(b'\x1b[14~')  # F4 opens Tier 2 from the chat-only default.
        matter.wait_screen('工作现场')
        matter.send(b'\x1b[14~')
        matter.drain(0.2)
        assert all('工作现场' not in row for row in current_screen(bytes(matter.captured), *matter.size).splitlines()[1:4])
        matter.send(b'\x1b[17~')  # F6 opens and focuses the same dock.
        matter.wait_screen('1待确认')
        matter.send(b'\x1b[B\r')
        matter.wait_screen('①约定与产物')
        matter.wait_screen('Settingssurviverestart')
        matter.wait_screen('Keepbothfields?')
        matter.wait_screen('发给case1-ws·任务书#1')
        matter.send(b'\x10')  # Command picker can open a retained legacy surface from Matter.
        matter.wait_screen('命令与快捷键')
        matter.send(b'\x1b[B' * 7 + b'\r')  # /cards
        matter.wait_screen('待处理·↑↓选卡片')
        matter.send(b'\x1b')
        matter.wait_screen('发给case1-ws·任务书#1')
        matter.send(b'1')
        settled = matter.wait_screen(f'#{decision_seq}你·已决定', absent=('快捷决策', '1 待确认'))
        assert '快捷决策' not in settled and '1 待确认' not in settled
        (output / 'frost-settled.ansi').write_bytes(matter.captured)
        matter.send(b'\x0e')  # Silent notes have an explicit composer.
        matter.wait_screen('静默备注')
        matter.send(b'Matter thread only\r')
        matter.wait_screen(f'#{decision_seq + 1}你·静默备注')
        matter.send(b'\t\r')
        matter.wait_screen('›🐱R3implementsettings')
        matter.wait_screen('WorkeroutputfromthesavedRun.')
        matter.send(b'c')
        matter.wait_screen('▾协同记录')
        matter.wait_screen('暂无协同记录')
        matter.send(b'\x1b')
        matter.wait_screen('①约定与产物')
        matter.send(b'\x1b')
        matter.wait_screen('Mainchatdraft')
        matter.send(b'\x02')  # Ctrl+B
        matter.wait_screen('Workspace')
        matter.send(b'second\r')
        matter.wait_screen('发给second-frost-bot')
        matter.send(b'\x02case1\r')
        matter.wait_screen('Mainchatdraft')
        matter.send(b'\x03')
        matter.drain(0.2)
        if matter.proc.poll() is None:
            matter.send(b'\x03')
        assert matter.wait_exit() == 0
    finally:
        matter.close()

    with sqlite3.connect(c1_home / 'project-runtime/matters.sqlite') as db:
        document = json.loads(db.execute('SELECT brief_json FROM matters WHERE matter_id = ?', (scope['matterId'],)).fetchone()[0])
        assert document['needsYou'] is False, document
        assert document['lastDecisionReceipt']['answerOptionId'] == 'keep', document
        activities = db.execute(
            'SELECT seq,kind,actor_kind,body,operation_id FROM matter_activities WHERE matter_id=? ORDER BY seq',
            (scope['matterId'],),
        ).fetchall()
        assert [(seq, kind, actor, body) for seq, kind, actor, body, _ in activities[-2:]] == [
            (decision_seq, 'decision_answered', 'user', 'Keep both'),
            (decision_seq + 1, 'comment', 'user', 'Matter thread only'),
        ], activities
        assert len({row[4] for row in activities}) == len(activities), activities

    def verify_threads(call):
        main = call('project.bot.readConversation', {'workspaceId': first_id})
        thread = call('project.matter.get', scope)
        assert main['ok'] and thread['ok'], (main, thread)
        assert 'Matter thread only' not in json.dumps(main), main
        assert any(item['seq'] == decision_seq + 1 and item['kind'] == 'comment' and
                   item['body'] == 'Matter thread only' for item in thread['activities']), thread
    matter_core(binary, c1_home, verify_threads)
    return {'case': 'matter-pty-keyboard-run-bot-and-sqlite-settlement', 'passed': True}


def run_frost_only(binary, output):
    output.mkdir(parents=True, exist_ok=True)
    root, home = output / 'case1-ws', output / 'case1-home'
    root.mkdir()
    home.mkdir()
    first = PtyRunner(binary, root, home, ['bots'])
    try:
        first.wait_screen('暂无可见的Bot')
        first.send(b'\x10')
        first.wait_screen('命令与快捷键')
        first.send(b'\x1b[B\r')
        first.wait_screen('把这个目录绑定为机器人')
        first.send(b'\r')
        first.wait_text('·case1-ws')
        first.send(b'\x03')
        assert first.wait_exit() == 0
    finally:
        first.close()
    result = run_frost(binary, output, {}, root, home)
    (output / 'results.json').write_text(json.dumps([result], indent=2) + '\n')
    print(json.dumps(result))


def run_all(binary: Path, output: Path):
    output.mkdir(parents=True, exist_ok=True)
    model = MockModelServer()
    env = {
        'PEER_MODEL_API_KEY': 'test-key',
        'PEER_MODEL_BASE_URL': model.base_url,
        'PEER_MODEL_ID': 'mock-pty-model',
    }
    results = []
    try:
        # Case 1: Bot bind -> chat -> reply -> /tasks -> /model -> /bots (ADR 122) -> exit
        c1_ws = output / 'case1-ws'
        c1_home = output / 'case1-home'
        c1_ws.mkdir(); c1_home.mkdir()
        r1 = PtyRunner(binary, c1_ws, c1_home, ['bots'], extra_env=env)
        try:
            r1.wait_text('暂无可见的Bot')
            r1.send(b'\x10')
            r1.wait_text('命令与快捷键')
            r1.send(b'\x1b[B\r')
            r1.wait_text('把这个目录绑定为机器人')
            r1.wait_text('否，返回')
            r1.send(b'\r')  # Confirm bind
            r1.wait_text('·case1-ws')
            r1.send(b'Hello native bot\r')
            r1.wait_text('NativeBotPTYreplysucceeded')
            r1.send(b'/tasks\r')
            r1.wait_screen('暂无委派任务')
            r1.send(b'\x1b')
            r1.wait_screen('NativeBotPTYreplysucceeded')
            r1.send(b'\x1b[200~/model\x1b[201~\r')
            r1.wait_text('模型选择')
            r1.send(b'\x1b')
            r1.drain(0.1)
            r1.send(b'/bots\r')
            r1.wait_text('›')
            assert 'F2·普通任务模式' not in visible_text(bytes(r1.captured))
            r1.send(b'\x03')
            code = r1.wait_exit()
            assert code == 0, f'case1 exit={code}'
            results.append({'case': 'bot-bind-chat-and-subcommands', 'passed': True})
        finally:
            r1.close()

        # Case 2: Classic chat -> write_file approval -> real file written -> Ctrl-C cancel -> continue -> exit
        c2_ws = output / 'case2-ws'
        c2_home = output / 'case2-home'
        c2_ws.mkdir(); c2_home.mkdir()
        seeded_settings = json.dumps({
            'schemaVersion': 3,
            'activeWorkspace': str(c2_ws),
            'workspaces': [{'id': 'ws-case2', 'path': str(c2_ws)}],
            'appearance': {'mode': 'dark'},
            'workbench': {'open': False},
            'developer': {'projectAgentMode': False},
            'effort': 'high',
            'fallbackVision': {'providerId': 'mock'},
            'inputPrediction': {'enabled': False},
            'modelRouting': {'roles': {}, 'tiers': {}},
            'remoteAccess': {'enabled': False},
            'updateChannel': 'beta',
            'composerDrafts': {},
            'localAccessLevel': 'ask_before_local',
            'projectAgent': {
                'shell': 'bots',
                'shellIntroPending': False,
                'shellIntroDismissed': True,
                'proactivity': 'standard',
                'quietHours': {'enabled': False, 'start': '22:00', 'end': '08:00'},
                'digestTime': '09:00',
            },
        })
        (c2_home / 'settings.json').write_text(seeded_settings)
        r2 = PtyRunner(binary, c2_ws, c2_home, ['--classic'], extra_env=env)
        try:
            r2.wait_text('◆Peer')
            r2.wait_text('modeagent')
            r2.send(b'Write demo.txt\r')
            r2.wait_text('本地授权请求')
            r2.send(b'y')
            r2.wait_text('Classicwritefinishedcleanly')
            assert (c2_ws / 'demo.txt').read_text() == 'hello from native classic tui\n'
            r2.drain(0.3)

            r2.send(b'Stream and cancel\r')
            r2.wait_text('Partialclassicoutput')
            r2.send(b'\x03')
            model.release_cancel.set()
            r2.wait_text('本轮已停止')

            r2.send(b'Continue classic\r')
            r2.wait_text('Classicresumedcleanly')
            assert (c2_home / 'settings.json').read_text() == seeded_settings
            r2.send(b'\x03')
            code = r2.wait_exit()
            assert code == 0, f'case2 exit={code}'
            results.append({'case': 'classic-stream-approval-cancel-continue', 'passed': True})
        finally:
            r2.close()

        # Case 3: F2 opens the Bot picker. The command palette preserves live Classic switching.
        c3_ws = output / 'case3-ws'
        c3_home = output / 'case3-home'
        c3_ws.mkdir(); c3_home.mkdir()
        r3 = PtyRunner(binary, c3_ws, c3_home, ['bots'], extra_env=env)
        try:
            r3.wait_text('暂无可见的Bot')
            r3.send(b'\x1bOQ')  # F2
            r3.wait_text('Workspace')
            r3.send(b'\x1b')
            r3.drain(0.15)
            r3.send(b'\x10')  # Ctrl+P
            r3.wait_text('命令与快捷键')
            r3.send(b'\x1b[B' * 6 + b'\r')  # /classic
            r3.wait_text('◆Peer')
            r3.wait_text('modeagent')
            r3.send(b'/bots\r')
            r3.wait_text('暂无可见的Bot')
            r3.send(b'\x03')
            code = r3.wait_exit()
            assert code == 0, f'case3 exit={code}'
            assert_no_user_state(c3_home)
            results.append({'case': 'f2-bot-picker-and-classic-command-roundtrip', 'passed': True})
        finally:
            r3.close()

        # Case 4: Classic /new -> Ctrl+X L resume -> /help -> /version -> /mode & Ctrl+X 1 -> /permissions -> /theme -> /skill -> /mcp -> /compact
        c4_ws = output / 'case4-ws'
        c4_home = output / 'case4-home'
        c4_ws.mkdir(); c4_home.mkdir()
        r4 = PtyRunner(binary, c4_ws, c4_home, ['--classic'], extra_env=env)
        try:
            r4.wait_text('◆Peer')
            r4.wait_text('modeagent')
            r4.send(b'First topic\r')
            r4.wait_text('Echo:Firsttopic')
            r4.drain(0.2)

            since = len(r4.captured)
            r4.send(b'/new\r')
            r4.wait_text('已开始新会话', since=since)

            since = len(r4.captured)
            r4.send(b'\x18l')  # Ctrl+X then l -> Resume picker
            r4.wait_text('恢复会话', since=since)
            r4.wait_text('Firsttopic', since=since)

            since = len(r4.captured)
            r4.send(b'\r')
            r4.wait_text('已恢复会话', since=since)
            r4.wait_text('Echo:Firsttopic', since=since)

            since = len(r4.captured)
            r4.send(b'/help\r')
            r4.wait_text('帮助·快捷键', since=since)
            r4.send(b'\x1b')
            r4.drain(0.08)

            since = len(r4.captured)
            r4.send(b'/version\r')
            r4.wait_text('peer0.', since=since)

            since = len(r4.captured)
            r4.send(b'/mode\r')
            r4.wait_text('选择下一条消息的运行模式', since=since)
            since = len(r4.captured)
            r4.send(b'2')
            r4.wait_text('运行模式已切换为Plan', since=since)

            since = len(r4.captured)
            r4.send(b'\x181')  # Ctrl+X then 1 -> Agent
            r4.wait_text('运行模式已切换为Agent', since=since)

            since = len(r4.captured)
            r4.send(b'/permissions\r')
            r4.wait_text('本地权限策略', since=since)
            r4.send(b'\x1b')
            r4.drain(0.08)

            since = len(r4.captured)
            r4.send(b'/theme\r')
            r4.wait_text('主题', since=since)
            r4.wait_text('[1]深色(Dark)', since=since)
            r4.send(b'\x1b')
            r4.drain(0.08)

            since = len(r4.captured)
            r4.send(b'/skill\r')
            r4.wait_text('Skills技能管理', since=since)
            r4.send(b'\x1b')
            r4.drain(0.08)

            since = len(r4.captured)
            r4.send(b'/mcp\r')
            r4.wait_text('MCPServers管理', since=since)
            r4.send(b'\x1b')
            r4.drain(0.08)

            since = len(r4.captured)
            r4.send(b'Continue classic\r')
            r4.wait_text('Classicresumedcleanly', since=since)
            r4.drain(0.2)

            since = len(r4.captured)
            r4.send(b'/compact\r')
            r4.wait_text('已完成上下文压缩', since=since)

            r4.send(b'\x03')
            code = r4.wait_exit()
            assert code == 0, f'case4 exit={code}'
            results.append({'case': 'classic-resume-pickers-and-leader-chords', 'passed': True})
        finally:
            r4.close()

        # Case 5: Explicit binding refusal (No / Esc) returns to the roster with zero writes
        c5a_ws = output / 'case5a-ws'
        c5a_home = output / 'case5a-home'
        c5a_ws.mkdir(); c5a_home.mkdir()
        r5a = PtyRunner(binary, c5a_ws, c5a_home, ['bots'], extra_env=env)
        try:
            r5a.wait_screen('暂无可见的Bot')
            r5a.send(b'\x10')
            r5a.wait_screen('命令与快捷键')
            r5a.send(b'\x1b[B\r')
            r5a.wait_screen('把这个目录绑定为机器人')
            r5a.send(b'\x1b[C\r')
            r5a.wait_screen('暂无可见的Bot')
            r5a.send(b'\x03')
            code = r5a.wait_exit()
            assert code == 0, f'case5a exit={code}'
            assert_no_user_state(c5a_home)
        finally:
            r5a.close()

        c5b_ws = output / 'case5b-ws'
        c5b_home = output / 'case5b-home'
        c5b_ws.mkdir(); c5b_home.mkdir()
        r5b = PtyRunner(binary, c5b_ws, c5b_home, ['bots'], extra_env=env)
        try:
            r5b.wait_screen('暂无可见的Bot')
            r5b.send(b'\x10')
            r5b.wait_screen('命令与快捷键')
            r5b.send(b'\x1b[B\r')
            r5b.wait_screen('把这个目录绑定为机器人')
            r5b.send(b'\x1b')
            r5b.wait_screen('暂无可见的Bot')
            r5b.send(b'\x03')
            code = r5b.wait_exit()
            assert code == 0, f'case5b exit={code}'
            assert_no_user_state(c5b_home)
        finally:
            r5b.close()
        results.append({'case': 'bind-refusal-returns-to-roster-without-writing', 'passed': True})

        results.append(run_frost(binary, output, env, c1_ws, c1_home))

        assert not model.errors, f'Mock model server errors: {model.errors}'
        (output / 'results.json').write_text(json.dumps(results, indent=2) + '\n')
        print(json.dumps({'passed': len(results), 'results': results}))
    finally:
        model.close()


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--binary', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--frost-only', action='store_true')
    args = parser.parse_args()
    run = run_frost_only if args.frost_only else run_all
    run(args.binary.resolve(), args.output.resolve())
