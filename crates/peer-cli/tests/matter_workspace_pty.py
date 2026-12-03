"""Drive Matter with a real terminal and inspect its daemon's committed projections."""
import argparse
from contextlib import contextmanager
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[3] / 'scripts/native-cli'))
from tui_e2e_pty import PtyRunner, current_screen


@contextmanager
def device(binary, home, extra_env=None):
    env = {**os.environ, **(extra_env or {}), 'PEER_AGENT_HOME': str(home), 'HOME': str(home)}
    child = subprocess.Popen([binary, 'core', '--daemon'], cwd=home, env=env, stdout=subprocess.PIPE)
    try:
        assert json.loads(child.stdout.readline())['daemon']
        desc = json.loads((home / 'core-daemon.json').read_text())
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
            connection.connect(desc['endpoint'])
            connection.settimeout(12)
            stream = connection.makefile('rb')
            serial = 0

            def call(method, params):
                nonlocal serial
                serial += 1
                connection.sendall((json.dumps({'jsonrpc':'2.0', 'id':serial, 'method':method, 'params':params})+'\n').encode())
                for line in stream:
                    reply = json.loads(line)
                    if reply.get('id') == serial:
                        assert 'result' in reply and reply['result'].get('ok',True), (method, reply)
                        return reply['result']
                raise AssertionError(method)
            call('core.initialize', {'protocolVersion':1,'client':{'name':'native-pty','version':'1'},'authToken':desc['authToken']})
            yield call
    finally:
        child.terminate()
        child.wait()


def scenario(binary, root):
    root.mkdir(parents=True,exist_ok=True)
    home = root/'data'
    home.mkdir()
    project = root/'work'
    project.mkdir()
    (home/'settings.json').write_text('{"language":"en-US"}')
    with device(binary,home) as call:
        ws = call('project.bot.create',{'path':str(project),'name':'Core','startFamiliarize':False})['profile']['workspaceId']
        call('project.bot.hostConfigure',{'enabled':True})
        created = call('project.matter.create',{'workspaceId':ws,'operationId':'create-matter','brief':{'title':'Check persistence','goal':'Verify 中文验收','doneMeans':'Evidence keeps its identity'}})
        scope = {'workspaceId':ws,'matterId':created['matterId']}
        def doc():
            return call('project.matter.get',scope)
        def ask(question):
            m=doc()['matter']
            return call('project.matter.update',{**scope,'revision':m['revision'],'briefRevision':m['briefRevision'],'operationId':question.replace(' ','-'),
                'patch':{'decision':{'context':'Scope for the review','question':question,'options':[{'id':f'choice-{n}','label':f'Option {n}','recommended':n==4} for n in range(1,6)]}}})
        ask('Choose five')
        tui=PtyRunner(binary,project,home,['matter','open','#1'],size=(30,80))
        try:
            tui.wait_screen('Choosefive')
            tui.wait_screen('Option5')
            tui.send(b'5')
            tui.wait_screen('Decided')
            history=doc()['activityPage']['items']
            answer=next(a for a in history if a['kind']=='decision_answered')
            assert answer['body']=='Option 5',answer
            tui.send(b'\x0e')
            tui.wait_screen('Silentnote')
            tui.send(b'Keep this quiet\r')
            tui.wait_screen('Keepthisquiet')
            until=time.monotonic()+5
            while time.monotonic()<until:
                note=next((a for a in doc()['activityPage']['items'] if a['body']=='Keep this quiet'),None)
                if note:break
                tui.drain(.08)
            assert note
            assert note['kind']=='matter_comment',note
            tui.send(b'\x1b')
            tui.drain(.2)
            tui.send(b'\x03')
            tui.drain(.3)
            if tui.proc.poll() is None:
                tui.send(b'\x03')
            assert tui.wait_exit()==0
        finally:
            (root/'decision-and-note.ansi').write_bytes(tui.captured)
            (root/'decision-and-note.txt').write_text(current_screen(bytes(tui.captured),*tui.size))
            tui.close()
        ask('Second decision')
        tui=PtyRunner(binary,project,home,['matter','open',scope['matterId']],size=(30,119))
        try:
            tui.wait_screen('Seconddecision')
            tui.send(b'\x12')
            tui.wait_screen('Freeanswer')
            tui.send('自由回答已确认'.encode()+b'\r')
            until=time.monotonic()+5
            while time.monotonic()<until:
                if any(a['body']=='自由回答已确认' and a['kind']=='decision_answered' for a in doc()['activityPage']['items']):break
                tui.drain(.08)
            else: raise AssertionError(doc())
            # The dialogue stays at the reader's anchor when the host settles it.
            tui.send(b'\x1b[6~' * 3)
            tui.wait_screen('自由回答已确认')
            tui.send(b'\t')
            tui.send(b'Send to main Bot\r')
            deadline=time.monotonic()+8
            while time.monotonic()<deadline:
                history=call('project.bot.readConversation',scope)
                if any(a.get('kind')=='user_input' and a.get('content')=='Send to main Bot' for a in history.get('messages',[])):break
                tui.drain(.15)
            else:raise AssertionError(history)
            (root/'thread-readback.json').write_text(json.dumps(history,ensure_ascii=False,indent=2))
        finally:
            (root/'thread.ansi').write_bytes(tui.captured)
            (root/'thread.txt').write_text(current_screen(bytes(tui.captured),*tui.size))
            tui.close()
        ascii_tui = PtyRunner(binary,project,home,['matter','open',scope['matterId']],{'TERM':'dumb'},size=(37,79))
        try:
            screen = ascii_tui.wait_screen('Evidencekeepsitsidentity')
            assert '[ ]' in screen and '> #1' in screen, screen
            ascii_tui.wait_screen('|o#')
            (root/'ascii-dossier.txt').write_text(current_screen(bytes(ascii_tui.captured), *ascii_tui.size))
            (root/'ascii-dossier.ansi').write_bytes(ascii_tui.captured)
        finally:
            ascii_tui.close()
        print('Matter choice five, silent note, free answer and thread input verified by Core.')

if __name__=='__main__':
    parser=argparse.ArgumentParser()
    parser.add_argument('--binary',type=Path,required=True)
    parser.add_argument('--output',type=Path,required=True)
    args=parser.parse_args()
    scenario(args.binary.resolve(),args.output.resolve())
