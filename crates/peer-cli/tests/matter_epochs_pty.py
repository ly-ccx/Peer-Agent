"""Follow a daemon-dispatched Worker twice and inspect both epochs in a real terminal."""
import argparse
import json
import os
import re
import subprocess
import time
from pathlib import Path

from matter_workspace_pty import device
from workspace_pty import MockModelServer, PtyRunner, F3, ENTER, paste, snapshot


def run(binary, root):
    root.mkdir(parents=True)
    home, project = root / 'home', root / 'project'
    home.mkdir()
    project.mkdir()
    (home / 'settings.json').write_text('{"language":"en-US"}')
    (home / '.native-cli-fixture').touch()
    (home / '.synthetic-vault-key').write_bytes(os.urandom(32))
    env = {'PEER_CREDENTIAL_HELPER_PATH': str(binary.parent / 'examples/vault-fixture'),
           'PATH': os.environ['PATH'], 'NO_PROXY': '*'}
    for args in [('init', '-b', 'main'), ('-c', 'user.name=Peer', '-c', 'user.email=peer@example.test',
                  '-c', 'commit.gpgsign=false', 'commit', '--allow-empty', '-m', 'Initialize')]:
        subprocess.run(['git', *args], cwd=project, capture_output=True, check=True)

    requested = set()
    def respond(body):
        names = {t['function']['name'] for t in body.get('tools', [])}
        if 'dispatch_matter_run' in names:
            for msg in reversed(body['messages']):
                content = msg.get('content')
                if not isinstance(content, str):
                    continue
                match = re.search(r'<matter-data>(.*?)</matter-data>', content, re.S)
                if not match:
                    continue
                context = json.loads(match[1]).get('matter')
                if not context:
                    continue
                for number, prompt in enumerate(['Inspect initial epoch', 'Inspect follow-up epoch']):
                    has_input = any(m.get('role') == 'user' and isinstance(m.get('content'), str)
                                    and prompt in m['content'] for m in body['messages'])
                    if prompt in requested or not has_input:
                        continue
                    run = {'executionMode':'read_only_research', 'instruction':prompt,
                           'requiredCapabilities':[], 'isolation':'none'}
                    if number:
                        prior = context['runs'][0]
                        run.pop('isolation')
                        run.update(sessionId=prior['sessionId'], expectedEpoch=prior['followUpEpoch'])
                    requested.add(prompt)
                    params = {'matterId':context['target']['matterId'], 'revision':context['revision'], 'run':run}
                    return {'tool_calls':[{'index':0, 'id':f'dispatch-epoch-{number}', 'type':'function',
                            'function':{'name':'dispatch_matter_run', 'arguments':json.dumps(params)}}]}
                break
        if 'request_parent_input' in names:
            followup = any('Inspect follow-up epoch' in str(m.get('content','')) for m in body['messages'])
            return {'content': 'Second worker result.' if followup else 'Initial worker result.'}
        return {'content':'Epoch research recorded.'}

    model = MockModelServer(responder=respond)
    try:
        with device(binary, home, env) as call:
            ws = call('project.bot.create', {'path':str(project), 'name':'Research',
                      'startFamiliarize':False})['profile']['workspaceId']
            setup = PtyRunner(binary, project, home, [], env, size=(30,120))
            try:
                setup.wait_screen("Peer·Research")
                setup.send(F3)
                setup.wait_screen('OpenAI-compatibleAPIkey')
                setup.send(ENTER)
                setup.wait_screen('APIbaseURL')
                setup.send(b'\x15'+paste(model.base_url)+ENTER)
                setup.wait_screen('ModelID')
                setup.send(b'phase3-loopback'+ENTER)
                setup.wait_screen('APIkey(masked)')
                setup.send(paste('local-fixture')+ENTER)
                setup.wait_screen('phase3-loopback')
            finally:
                setup.close()
            call('project.bot.hostConfigure', {'enabled':True, 'heartbeatIntervalMs':60})
            policy = call('project.access.read', {'workspaceId':ws})['policy']
            call('project.access.update', {'workspaceId':ws,'accessLevel':'full_local','expectedRevision':policy['revision']})
            call('project.profile.update', {'workspaceId':ws,'planApproval':'never'})
            matter = call('project.matter.create', {'workspaceId':ws,'operationId':'epochs',
                'brief':{'title':'Epoch dossier','goal':'Inspect both epochs','doneMeans':'Both epochs are visible'}})
            scope = {'workspaceId':ws, 'matterId':matter['matterId']}
            for n, prompt in enumerate(['Inspect initial epoch', 'Inspect follow-up epoch']):
                call('project.bot.submitInput', {**scope,'inputId':f'epoch-input-{n}','text':prompt})
                end = time.monotonic() + 55
                while time.monotonic() < end:
                    detail = call('project.matter.get',scope)
                    runs = detail['runs']
                    if len(runs) == n+1 and all(r['state'] in ('settled','result_ready') or
                          r.get('hostStatus') in ('result_ready','accepted','completed') for r in runs):
                        break
                    time.sleep(.15)
                else:
                    (root/'requests.json').write_text(json.dumps(model.requests,ensure_ascii=False))
                    raise AssertionError((requested, runs, detail['matter']['status']))
            assert len({r['sessionId'] for r in runs}) == 1
            assert len({r['followUpEpoch'] for r in runs}) == 2
            (root/'runs.json').write_text(json.dumps(runs,indent=2))
            tui = PtyRunner(binary, project, home, ['matter','open',matter['matterId']], env, size=(38,120))
            try:
                tui.wait_screen('Epochdossier')
                for i, item in enumerate(runs):
                    if i:
                        tui.send(b'\x1b[B')
                    tui.send(ENTER)
                    tui.wait_screen('Gitlineage')
                    screen = tui.wait_screen(f'epoch{item["followUpEpoch"]}')
                    assert 'Coordination' in screen, screen
                    snapshot(tui,root,f'run-epoch-{item["followUpEpoch"]}')
                    tui.send(b'\x1b')
                    tui.wait_screen('Briefandoutputs')
            finally:
                tui.close()
    finally:
        model.close()
    print('One live session, two distinct follow-up epochs and both terminal routes verified.')


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--binary', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    run(args.binary.resolve(), args.output.resolve())
