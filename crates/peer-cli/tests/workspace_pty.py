"""Native process/PTY acceptance. All app data lives under the supplied scratch root."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[3] / 'scripts/native-cli'))
from tui_e2e_pty import MockModelServer, PtyRunner, current_screen
from global_bot_pty import F3, ENTER, paste, roster

SIZES = [(29, 12), (30, 9), (40, 16), (79, 24), (80, 24), (119, 30), (120, 30), (160, 40)]


def snapshot(tui, root, name):
    tui.drain(.12)
    raw = bytes(tui.captured)
    (root / (name + '.ansi')).write_bytes(raw)
    screen = current_screen(raw, *tui.size)
    (root / (name + '.txt')).write_text(screen + '\n')
    return screen


def run(binary, root):
    root.mkdir(parents=True, exist_ok=True)
    home = root / 'data'
    home.mkdir()
    cwd = root / 'cwd'
    cwd.mkdir()
    target = root / 'target'
    target.mkdir()
    (home / 'settings.json').write_text('{"language":"en-US","themeMode":"dark"}')
    (home / '.native-cli-fixture').touch()
    (home / '.synthetic-vault-key').write_bytes(os.urandom(32))
    env = {'PEER_CREDENTIAL_HELPER_PATH': str(binary.parent / 'examples/vault-fixture'),
           'PATH': os.environ['PATH'], 'NO_PROXY': '*'}
    assert Path(env['PEER_CREDENTIAL_HELPER_PATH']).is_file()
    names = ['Deny tiny A', 'Cancel tiny B', 'Approve after resize']
    model = MockModelServer({name: {'mode': 'bind', 'folderPath': str(target),
                                    'displayName': 'Reviewed project'} for name in names})
    tui = PtyRunner(binary, cwd, home, ['--global'], env, size=(24, 80))
    try:
        tui.wait_screen('F3Connectamodel')
        tui.send(F3)
        tui.wait_screen('OpenAI-compatibleAPIkey')
        tui.send(ENTER)
        tui.wait_screen('APIbaseURL')
        tui.send(b'\x15' + paste(model.base_url) + ENTER)
        tui.wait_screen('ModelID')
        tui.send(b'phase3-loopback' + ENTER)
        tui.wait_screen('APIkey(masked)')
        tui.send(paste('phase3-local-fixture') + ENTER)
        tui.wait_screen('phase3-loopback')
        for prompt, ending in zip(names, ['deny', 'cancel', 'allow']):
            tui.send(paste(prompt) + ENTER)
            tui.wait_screen('Pendingapproval', timeout=16)
            for cols, rows in SIZES if ending == 'allow' else [SIZES[ending == 'cancel']]:
                tui.resize(rows, cols)
                if cols < 30 or rows < 10:
                    tui.wait_screen('Enlargeterminal')
                    tui.send(b'12')
                    tui.wait_screen('Enlargeterminal')
                    assert len(roster(home)) == 1
                else:
                    tui.wait_screen('Pendingapproval')
                snapshot(tui, root, f'{cols}x{rows}-{ending}')
            if ending == 'deny':
                tui.send(b'3')
            elif ending == 'cancel':
                tui.send(b'\x1b')
                tui.drain(.22)
                tui.send(b'\x1b[14~')
                tui.wait_screen('Enlargeterminal')
                tui.send(b'\x03')
            else:
                tui.resize(24, 80)
                tui.wait_screen('Pendingapproval')
                tui.send(paste('12') + b'\x1b[49;1:2u')
                tui.drain(.2)
                assert len(roster(home)) == 1
                tui.send(b'1')
            tui.resize(24, 80)
            tui.drain(.8)
            if ending == 'allow':
                assert any(Path(b['path']).resolve() == target.resolve() for b in roster(home))
            else:
                assert len(roster(home)) == 1
        assert not model.errors, model.errors
        tui.wait_screen('NativeBotPTYreplysucceeded')
        tui.send(b'\x03')
        tui.drain(.35)
        if tui.proc.poll() is None:
            tui.send(b'\x03')
        assert tui.wait_exit() == 0
    finally:
        snapshot(tui, root, 'last-review')
        tui.close()
        model.close()

    with subprocess.Popen([binary, 'core', '--daemon'], stdout=subprocess.PIPE, cwd=cwd,
                          env={**env, 'HOME':str(cwd),'PEER_AGENT_HOME':str(home)}) as daemon:
        try:
            assert json.loads(daemon.stdout.readline())['daemon']
            for mode, extra in [('ansi', {}), ('mono', {'NO_COLOR':'1'}), ('ascii', {'TERM':'dumb'})]:
                tui = PtyRunner(binary, cwd, home, [], {**env, **extra}, size=(24, 80))
                try:
                    tui.wait_screen('Peer·Peer')
                    tui.send(b'\x02')
                    tui.wait_screen('Workspace')
                    nav = snapshot(tui, root, mode + '-navigator')
                    assert all(x in nav for x in ['Pages', 'Routines', 'Vault', '[Global]']), nav
                    for i, name in enumerate(['Pages','Routines','Vault']):
                        tui.send(b'\x1b[B' + ENTER)
                        tui.wait_screen(name)
                        snapshot(tui, root, mode + '-' + name)
                        if name == 'Pages':
                            tui.send(b'\t')
                            tui.wait_screen('Matters')
                            tui.send(b'/Quarterly'+ENTER)
                            tui.wait_screen('Quarterly')
                        if name == 'Routines':
                            tui.send(b'\t')
                            tui.wait_screen('ReusableSkills')
                            tui.send(b'\t')
                            tui.wait_screen('TabRoutines/Skills')
                        tui.send(b'\x1b')
                        tui.wait_screen('Workspace')
                    colors = re.search(rb'\x1b\[(?:38|48);(?:5|2);',bytes(tui.captured))
                    assert bool(colors) == (mode != 'mono')
                    if mode == 'mono':
                        controls = set(re.findall(rb'\x1b\[([0-9;:]*)m', bytes(tui.captured)))
                        assert b'7' in controls
                        for sequence in controls:
                            values = {int(v) for v in sequence.split(b';') if v.isdigit()}
                            assert not values.intersection(set(range(30, 50)) | set(range(90, 108)) | {58,59}), sequence
                    tui.send(b'\x1b')
                    tui.drain(.2)
                    tui.send(b'\x03')
                    assert tui.wait_exit() == 0
                finally:
                    tui.close()
        finally:
            daemon.terminate()
            daemon.wait()
    print(json.dumps({'sizes':SIZES,'checks':['concierge scope, resize, deny, cancel, paste and repeat',
                                             'directory navigation','terminal color modes']}))


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--binary', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    run(args.binary.resolve(), args.output.resolve())
