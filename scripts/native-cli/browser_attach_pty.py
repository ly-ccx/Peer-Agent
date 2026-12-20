"""Submit a selected Chrome tab from a PTY and review its original daemon's real approval."""
import argparse
import json
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import time
from urllib.request import urlopen

from tui_e2e_pty import MockModelServer, PtyRunner, matter_core


def wait_file(path, process):
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline and process.poll() is None:
        if path.exists() and path.stat().st_size:
            return
        time.sleep(.05)
    raise AssertionError(f'Fixture failed to publish {path.name}: {process.poll()}')


def daemon_request(descriptor, method, params):
    with socket.socket(socket.AF_UNIX) as client:
        client.settimeout(12)
        client.connect(descriptor['endpoint'])
        with client.makefile('rwb') as stream:
            requests = [
                ('core.initialize', {'protocolVersion': 1, 'client': {'name': 'peer-cli', 'version': '1'},
                                     'authToken': descriptor['authToken']}),
                (method, params),
            ]
            for index, (method, params) in enumerate(requests, 1):
                stream.write((json.dumps({'jsonrpc': '2.0', 'id': index, 'method': method, 'params': params}) + '\n').encode())
                stream.flush()
                while line := stream.readline():
                    frame = json.loads(line)
                    if frame.get('id') == index:
                        assert 'error' not in frame, frame
                        if index == len(requests):
                            return frame['result']
                        break
                else:
                    raise AssertionError(f'Daemon closed during {method}')


def run(binary, chrome_binary, approve):
    with tempfile.TemporaryDirectory(prefix='peer-attach-pty-') as directory:
        root = Path(directory)
        home, project, chrome_data = root / 'data', root / 'project', root / 'chrome'
        home.mkdir()
        project.mkdir()
        profile = matter_core(binary, home, lambda call: call('project.bot.create', {
            'path': str(project), 'name': 'Attach Bot', 'startFamiliarize': False,
        }))['profile']
        ws = profile['workspaceId']
        (home / 'settings.json').write_text(json.dumps({'language': 'en-US', 'localAccessLevel': 'ask_before_local'}))
        model = MockModelServer()
        env = {**os.environ, 'PEER_AGENT_HOME': str(home), 'HOME': str(root), 'PEER_MODEL_API_KEY': 'fixture',
               'PEER_MODEL_BASE_URL': model.base_url, 'PEER_MODEL_ID': 'mock-pty-model',
               'PEER_AGENT_DISABLE_LEGACY_MIGRATION': '1'}
        daemon = subprocess.Popen([binary, 'core', '--daemon'], cwd=project, env=env, stdout=subprocess.DEVNULL)
        chrome = None
        tui = None
        try:
            descriptor_path = home / 'core-daemon.json'
            wait_file(descriptor_path, daemon)
            descriptor = json.loads(descriptor_path.read_text())
            assert daemon_request(descriptor, 'project.bot.hostConfigure', {'enabled': True, 'heartbeatIntervalMs': 100})['ok']
            chrome = subprocess.Popen([chrome_binary, '--user-data-dir=' + str(chrome_data), '--headless=new',
                                       '--remote-debugging-port=0', '--no-first-run', '--no-default-browser-check',
                                       '--disable-background-networking', '--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1',
                                       model.base_url], cwd=project, env=env, stderr=subprocess.DEVNULL)
            endpoint = chrome_data / 'DevToolsActivePort'
            wait_file(endpoint, chrome)

            def browser(*args):
                call = subprocess.run([binary, 'browser', *args, '--json'], cwd=project, env=env,
                                      check=False, capture_output=True, timeout=20, text=True)
                result = json.loads(call.stdout)
                assert call.returncode == 0 and result['ok'], result
                return result

            fixture_port = int(endpoint.read_text().splitlines()[0])

            def tab_ids():
                with urlopen(f'http://127.0.0.1:{fixture_port}/json/list', timeout=3) as response:
                    return {t['id'] for t in json.load(response) if t['type'] == 'page'}

            instance = browser('discover', '--endpoint-file', str(endpoint))
            target, = instance['tabs']
            choice = browser('attach', instance['instanceId'], '--target-id', target['targetId'], '--ttl-seconds', '180')
            selection = choice['selectionId']
            original_tabs = tab_ids()
            assert target['targetId'] in original_tabs
            conversation = profile['agentConversationId']
            for surface in ('routine_run', 'group_speaker', 'worker'):
                result = daemon_request(descriptor, 'project.bot.submitInput', {
                    'workspaceId': ws, 'surface': surface, 'inputId': 'browser-attach-' + selection,
                    'text': 'Scope check', 'browserSelection': {'selectionId': selection,
                    'conversationId': conversation, 'connectionGeneration': choice['details']['connectionGeneration']},
                })
                assert result.get('code') == 'BROWSER_ATTACH_SCOPE_CHANGED', (surface, result)
            other = project.parent / 'other'
            other.mkdir()
            other_bot = daemon_request(descriptor, 'project.bot.create', {
                'path': str(other), 'name': 'Other Bot', 'startFamiliarize': False,
            })['profile']
            refused = daemon_request(descriptor, 'browser.control', {'workspaceId': other_bot['workspaceId'],
                'conversationId': other_bot['agentConversationId'], 'action': 'revoke', 'selectionId': selection})
            assert not refused['ok'], refused
            assert tab_ids() == original_tabs
            prompt = 'Open the selected tab'
            model.requested_tools[f'{prompt}\n\nBrowser target: explicit_attach. Selection ID: {selection}.'] = (
                'browser_session', {'action': 'open', 'targetKind': 'explicit_attach', 'selectionId': selection})
            tui = PtyRunner(binary, project, home, [], size=(32, 120), extra_env={
                'PEER_MODEL_API_KEY': 'fixture', 'PEER_MODEL_BASE_URL': model.base_url, 'PEER_MODEL_ID': 'mock-pty-model'})
            tui.wait_screen('AttachBot')
            tui.send(f'\x1b[200~/browser run {selection} {prompt}\x1b[201~\r'.encode())
            tui.wait_screen('Browser·Daemon')
            tui.wait_screen('Review·', timeout=25)
            tui.send(b'\x1b[B\x1b[B\r')
            screen = tui.wait_screen('Pendingapproval')
            assert 'Allow once' in screen and 'Disabled' in screen, screen
            tui.send(b'2')
            tui.drain(.3)
            tui.wait_screen('Pendingapproval')
            tui.send(b'1' if approve else b'3')
            expected = 'approved' if approve else 'denied'
            path = home / 'project-runtime' / ws / 'approvals.jsonl'
            deadline = time.monotonic() + 15
            while time.monotonic() < deadline:
                rows = [json.loads(s) for s in path.read_text().splitlines()]
                if any(r.get('state') == expected and r['capabilityId'] == 'local.browser.session' for r in rows):
                    break
                tui.drain(.1)
            else:
                raise AssertionError(f'Missing the durable {expected} decision from the daemon')
            if approve:
                deadline = time.monotonic() + 20
                while time.monotonic() < deadline:
                    receipts = [m for req in model.requests for m in req['messages'] if m.get('role') == 'tool']
                    if any('explicit_attach' in str(m['content']) and 'profileId' in str(m['content']) for m in receipts):
                        break
                    tui.drain(.1)
                else:
                    raise AssertionError(('Missing tool receipt for original target', receipts[-1:]))
                daemon.kill()
                daemon.wait(timeout=10)
            else:
                deadline = time.monotonic() + 8
                while any(r['selectionId'] == selection for r in browser('status')['selections']):
                    assert time.monotonic() < deadline, 'Denied choice remained usable'
                    time.sleep(.1)
                subprocess.run([binary, 'core', 'stop'], env=env, cwd=project, check=True, timeout=12, capture_output=True)
                daemon.wait(timeout=10)
            assert chrome.poll() is None and tab_ids() == original_tabs
            print(json.dumps({'host': 'daemon', 'selectedTarget': target['targetId'], 'origin': target['origin'],
                              'nonInheritingSurfaces': ['routine_run', 'group_speaker', 'worker'], 'foreignRevokeDenied': True,
                              'decision': expected, 'persistentApprovalBlocked': True, 'chromePid': chrome.pid,
                              'chromeAlive': True, 'originalTabs': sorted(original_tabs), 'closedTabs': 0,
                              'daemonExit': 'killed' if approve else 'stopped'}), flush=True)
        finally:
            if tui:
                tui.close()
            if daemon.poll() is None:
                subprocess.run([binary, 'core', 'stop'], env=env, cwd=project, timeout=12, capture_output=True)
                if daemon.poll() is None:
                    daemon.terminate()
            daemon.wait(timeout=12)
            if chrome:
                chrome.terminate()
                chrome.wait(timeout=12)
            model.close()


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('binary', type=Path)
    parser.add_argument('chrome', type=Path)
    args = parser.parse_args()
    for approve in (False, True):
        run(args.binary.resolve(), args.chrome.resolve(), approve)
