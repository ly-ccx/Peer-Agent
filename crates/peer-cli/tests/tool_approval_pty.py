"""Exercise the three Vault decisions on a live project tool, including durable rule activation."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import time

from matter_workspace_pty import device
from workspace_pty import MockModelServer, PtyRunner, F3, ENTER, paste, snapshot


def run(binary, root):
    root.mkdir(parents=True)
    home=root/'home'
    home.mkdir()
    project=root/'project'
    project.mkdir()
    (project/'.peer').mkdir()
    (project/'.peer/hooks.json').write_text(json.dumps({'hooks':{'PreToolUse':[{
        'id':'review-file','command':'''printf '%s\n' '{"decision":"ask"}' ''',
        'match':{'capabilityId':'local.file.read'}}]}}))
    cases=['Reject file access','Allow one read','Remember this read']
    for i in range(3):
        (project/f'proof-{i}.txt').write_text(f'TOOL-PROOF-{i}')
    model=MockModelServer(requested_tools={name:('read_file',{'path':f'proof-{i}.txt'}) for i,name in enumerate(cases)})
    (home/'settings.json').write_text('{"language":"en-US"}')
    (home/'.native-cli-fixture').touch()
    (home/'.synthetic-vault-key').write_bytes(os.urandom(32))
    env={'PEER_CREDENTIAL_HELPER_PATH':str(binary.parent/'examples/vault-fixture'),'PATH':os.environ['PATH'],'NO_PROXY':'*'}
    try:
        with device(binary,home) as call:
            ws=call('project.bot.create',{'path':str(project),'name':'Core','startFamiliarize':False})['profile']['workspaceId']
            def review_rows():
                file=home/'project-runtime'/ws/'approvals.jsonl'
                return {row['approvalId']:row for row in map(json.loads,file.read_text().splitlines())}
            policy=call('project.access.read',{'workspaceId':ws})['policy']
            call('project.access.update',{'workspaceId':ws,'accessLevel':'full_local','expectedRevision':policy['revision']})
            tui=PtyRunner(binary,project,home,[],env,size=(24,80))
            try:
                tui.wait_screen('Peer·Core')
                tui.send(F3)
                tui.wait_screen('OpenAI-compatibleAPIkey')
                tui.send(ENTER)
                tui.wait_screen('APIbaseURL')
                tui.send(b'\x15'+paste(model.base_url)+ENTER)
                tui.wait_screen('ModelID')
                tui.send(b'phase3-loopback'+ENTER)
                tui.wait_screen('APIkey(masked)')
                tui.send(paste('local-fixture')+ENTER)
                tui.wait_screen('phase3-loopback')
                ledger=[]
                for i,name in enumerate(cases):
                    tui.send(paste(name)+ENTER)
                    tui.wait_screen('Pendingapproval',timeout=18)
                    snapshot(tui,root,f'review-{i}')
                    card=next(row for row in review_rows().values() if row['state']=='open')
                    assert 'allow_always' in card['allowedDecisions'],card
                    if i==0:
                        tui.resize(12,29)
                        tui.wait_screen('Enlargeterminal')
                        tui.send(b'12')
                        tui.wait_screen('Enlargeterminal')
                        tui.send(b'3')
                        tui.resize(24,80)
                    else:
                        tui.resize(9,30)
                        tui.wait_screen('Enlargeterminal')
                        tui.send(b'12')
                        tui.wait_screen('Enlargeterminal')
                        tui.resize(24,80)
                        tui.wait_screen('Pendingapproval')
                        tui.send(paste('12')+b'\x1b[49;1:2u')
                        tui.drain(.25)
                        tui.wait_screen('Pendingapproval')
                        if i==1:
                            tui.send(b'\x1b')
                            tui.drain(.2)
                            tui.send(b'2')
                            tui.drain(.2)
                            assert not call('vault.rules.list',{})['items']
                            tui.send(b'\x7f\x1b[14~')
                            tui.wait_screen('Pendingapproval')
                        tui.send(b'1' if i==1 else b'2')
                    until=time.monotonic()+12
                    while time.monotonic()<until:
                        tui.drain(.09)
                        rows=review_rows()
                        if rows[card['approvalId']]['state'] not in ('open','stale'):break
                    else: raise AssertionError(('unsettled',name,rows))
                    rules=call('vault.rules.list',{})['items']
                    assert len(rules)==int(i==2),rules
                    ledger.append({'decision':['deny','allow_once','allow_always'][i],'approvalId':card['approvalId'],'rules':rules})
                    tui.drain(.6)
                (root/'decisions.json').write_text(json.dumps(ledger,indent=2))
                def cli(*args):
                    proc = subprocess.run([binary, *args, '--json'], cwd=project,
                        env={**env, 'HOME':str(root), 'PEER_AGENT_HOME':str(home)}, capture_output=True)
                    value = json.loads(proc.stdout)
                    assert proc.returncode == 0, (args, value)
                    return value
                rule = rules[0]
                draft = {key:rule[key] for key in ['botScope','capability','scopeConstraint']}
                draft['decision'] = 'ask_first'
                changed = cli('vault','rules','update',rule['id'],'--expected-revision',str(rule['revision']),
                              '--rule', json.dumps(draft))
                updated = cli('vault','rules','list','--bot',ws)['items'][0]
                assert updated['decision'] == 'ask_first'
                revoked = cli('vault','rules','revoke',rule['id'],'--expected-revision',str(updated['revision']))
                assert not cli('vault','rules','list','--bot',ws)['items']
                audit = cli('vault','rules','list','--bot',ws,'--include-revoked')
                assert audit['items'][0]['revokedAt']
                (root/'vault-cli.json').write_text(json.dumps([changed,revoked,audit],indent=2))
                assert model.requests and not model.errors
            finally:
                snapshot(tui,root,'last-tool-frame')
                tui.close()
    finally:
        model.close()
    print('Real Runner decisions and durable Vault rule verified.')


if __name__=='__main__':
    parser=argparse.ArgumentParser()
    parser.add_argument('--binary',type=Path,required=True)
    parser.add_argument('--output',type=Path,required=True)
    args=parser.parse_args()
    run(args.binary.resolve(),args.output.resolve())
