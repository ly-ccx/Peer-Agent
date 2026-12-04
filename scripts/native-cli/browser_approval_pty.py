"""Exercise a real native Bot browser approval with private homes and an offline model."""
import argparse
import json
import os
from pathlib import Path
import shutil
import sys
import tempfile
import time
from tui_e2e_pty import MockModelServer, PtyRunner, matter_core


def run(binary):
    # Resolve before starting the PTY, whose isolated PATH cannot discover Chromium on Linux.
    browser = os.environ.get('PEER_BROWSER_EXECUTABLE')
    if not browser and sys.platform == 'linux':
        names = ('chromium', 'chromium-browser', 'google-chrome', 'chrome-for-testing', 'chrome-headless-shell')
        browser = next((path for name in names if (path := shutil.which(name))), None)
        assert browser, 'Browser approval requires an installed Chromium or PEER_BROWSER_EXECUTABLE'
    with tempfile.TemporaryDirectory(prefix='peer-browser-pty-') as temp:
        root = Path(temp)
        project, home = root / 'review-project', root / 'data'
        project.mkdir()
        home.mkdir()
        profile = matter_core(binary, home, lambda call: call('project.bot.create', {
            'path': str(project), 'name': 'Review Bot', 'startFamiliarize': False,
        }))['profile']
        ws = profile['workspaceId']
        (home / 'settings.json').write_text(json.dumps({'language': 'en-US', 'localAccessLevel': 'ask_before_local'}))
        prompts = ['Deny browser session', 'Cancel browser session', 'Approve browser session']
        model = MockModelServer(requested_tools={p: ('browser_session', {'action': 'open', 'targetKind': 'managed_isolated'}) for p in prompts})
        env = {'PEER_MODEL_API_KEY': 'fixture', 'PEER_MODEL_BASE_URL': model.base_url, 'PEER_MODEL_ID': 'mock-pty-model'}
        if browser:
            env['PEER_BROWSER_EXECUTABLE'] = str(Path(browser).resolve(strict=True))
        tui = PtyRunner(binary, project, home, [], extra_env=env, size=(28, 100))
        path = home / 'project-runtime' / ws / 'approvals.jsonl'

        def latest():
            rows = [json.loads(s) for s in path.read_text().splitlines()] if path.exists() else []
            return next((r for r in reversed(rows) if r['capabilityId'] == 'local.browser.session'), {})

        def wait_state(state, approval=None):
            end = time.monotonic() + 18
            while time.monotonic() < end:
                tui.drain(.05)
                row = latest()
                if row.get('state') == state and (approval is None or row['approvalId'] == approval):
                    return row['approvalId']
            raise AssertionError((state, latest()))

        try:
            tui.wait_screen('ReviewBot')
            for index, prompt in enumerate(prompts):
                tui.send(prompt.encode() + b'\r')
                tui.wait_screen('Pendingapproval')
                approval = wait_state('open')
                if index == 0:
                    for size in [(24, 29), (9, 80)]:
                        tui.resize(*size)
                        tui.wait_screen('Enlarge')
                        tui.send(b'12\x1b[200~1\x1b[201~')
                        tui.drain(.35)
                        assert latest()['state'] == 'open'
                    tui.send(b'3')
                    wait_state('denied', approval)
                    tui.resize(28, 100)
                elif index == 1:
                    tui.send(b'\x1b')
                    tui.drain(.3)
                    assert latest()['state'] == 'open'
                    tui.send(b'\x03')
                    end = time.monotonic() + 12
                    while time.monotonic() < end and latest()['state'] == 'open':
                        tui.drain(.05)
                    assert latest()['state'] in ('cancelled', 'denied', 'stale'), latest()
                else:
                    tui.send(b'2')
                    tui.drain(.3)
                    assert latest()['state'] == 'open'
                    tui.send(b'1')
                    wait_state('approved', approval)
                print(json.dumps({'case': prompt, 'state': latest()['state']}), flush=True)
                tui.drain(1)
            assert not model.errors, model.errors
        finally:
            tui.close()
            model.close()


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('binary', type=Path)
    run(parser.parse_args().binary.resolve())
