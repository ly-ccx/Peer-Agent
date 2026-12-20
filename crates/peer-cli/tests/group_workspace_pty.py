"""Run two real daemon-owned speakers, a handoff and an approval from the group terminal."""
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
    (home/'settings.json').write_text('{"language":"en-US"}')
    (home/'.native-cli-fixture').touch()
    (home/'.synthetic-vault-key').write_bytes(os.urandom(32))
    env={'PEER_CREDENTIAL_HELPER_PATH':str(binary.parent/'examples/vault-fixture'),'PATH':os.environ['PATH'],'NO_PROXY':'*'}
    model=MockModelServer()
    try:
        with device(binary,home,env) as call:
            members=[]
            for name in ['Core','Design']:
                project=root/name
                project.mkdir()
                (project/'scope.txt').write_text('Actual group tool output')
                (project/'.peer').mkdir()
                hook={'id':'group-file-review','command':'''printf '%s\n' '{"decision":"ask"}' ''','match':{'capabilityId':'local.file.read'}}
                (project/'.peer/hooks.json').write_text(json.dumps({'hooks':{'PreToolUse':[hook]}}))
                ws=call('project.bot.create',{'path':str(project),'name':name,'startFamiliarize':False})['profile']['workspaceId']
                policy=call('project.access.read',{'workspaceId':ws})['policy']
                call('project.access.update',{'workspaceId':ws,'accessLevel':'full_local','expectedRevision':policy['revision']})
                members.append(ws)
            def cli(*args):
                result=subprocess.run([binary,*args,'--json'],env={**env,'HOME':str(root),'PEER_AGENT_HOME':str(home)},cwd=root/'Core',capture_output=True)
                assert result.returncode==0,(args,result.stdout,result.stderr)
                return json.loads(result.stdout)
            gid=cli('group','create','--name','Studio','--member',members[0],'--member',members[1],'--coordinator',members[0])['meta']['id']
            tui=PtyRunner(binary,root,home,['--global'],env,size=(30,120))
            try:
                tui.wait_screen('F3Connectamodel')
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
                call('project.bot.hostConfigure',{'enabled':True,'heartbeatIntervalMs':60})
                tui.send(b'\x02')
                tui.wait_screen('Studio')
                tui.send(b'Studio'+ENTER)
                tui.wait_screen('[@Core')
                model.queued_responses.extend([{'content':'First speaker prepared the brief.\n'+json.dumps({'group_handoff':{'targetBotId':members[1],'reason':'Review with Design'}})},
                                               {'content':'Second speaker reviewed the brief.'}])
                tui.send(b'@')
                tui.wait_screen('@Core(Tab)')
                tui.send(b'\tplease review'+ENTER)
                def wait_event(kind, predicate=lambda event: True):
                    end=time.monotonic()+25
                    while time.monotonic()<end:
                        events=call('group.chat.window',{'groupChatId':gid})['events']
                        found=next((e for e in reversed(events) if e['type']==kind and predicate(e)),None)
                        if found:return found
                        tui.drain(.1)
                    raise AssertionError((kind,events))
                first=wait_event('user_input')
                assert first['payload']['mentions'][0]['botId']==members[0],first
                wait_event('handoff')
                wait_event('bot_message',lambda e:e.get('authorBotId')==members[1])
                tui.wait_screen('Secondspeakerreviewed')
                snapshot(tui,root,'group-handoff')
                wait_event('turn_state',lambda e:e['payload'].get('state')=='completed')
                save = ('skills', 'save-from-prompt', '--name', 'review-brief',
                        '--description', 'Review a group brief', '--prompt', 'Summarize the reviewed brief.',
                        '--destination', 'workspace', '--group-chat-id', gid, '--message-id', first['messageId'],
                        '--operation-id', 'save-review-brief')
                receipt = cli(*save)
                assert receipt['ok'] and cli(*save) == receipt, receipt
                published = (root / 'Core/skills/review-brief/SKILL.md').read_text()
                assert 'Summarize the reviewed brief.' in published
                (root / 'skill-receipt.json').write_text(json.dumps(receipt, indent=2))
                tui.send(b'/new'+ENTER)
                wait_event('context_boundary')
                model.queued_responses.extend([{'tool_calls':[{'index':0,'id':'group-read-file','type':'function','function':{'name':'read_file','arguments':json.dumps({'path':'scope.txt'})}}]},{'content':'Read complete.'}])
                tui.send(b'Read the file'+ENTER)
                ref=wait_event('approval_ref')
                assert ref['payload']['workspaceId']==members[0]
                # Select the actual approval event from the retained group stream.
                tui.wait_screen('approval_ref')
                events=cli('group','window',gid)['events']
                idx=next(i for i,e in enumerate(events) if e['eventId']==ref['eventId'])
                tui.send(b'\x1b[H')
                tui.drain(.15)
                tui.send(b'\x1b[B'*idx)
                tui.wait_screen('>Core·approval_ref')
                tui.send(ENTER)
                tui.wait_screen('Pendingapproval')
                snapshot(tui,root,'group-approval')
                tui.send(b'1')
                wait_event('bot_message',lambda e:'Read complete.' in json.dumps(e))
                wait_event('turn_state',lambda e:e.get('turnId')==ref['turnId'] and e['payload'].get('state')=='completed')
                model.queued_responses.append({'tool_calls':[{'index':0,'id':'review-next-file','type':'function',
                    'function':{'name':'read_file','arguments':json.dumps({'path':'scope.txt'})}}]})
                send = ('group','send',gid,'--text','Review the next file','--input-id','retry-group-cli')
                sent = cli(*send)
                replay = cli(*send)
                assert replay['inputId'] == sent['inputId'] and replay['turnId'] == sent['turnId']
                wait_event('approval_ref',lambda e:e.get('turnId')==sent['turnId'])
                cancelled = cli('group','cancel',gid,'--turn-id',sent['turnId'],'--scope','turn')
                wait_event('turn_state',lambda e:e.get('turnId')==sent['turnId'] and e['payload'].get('state')=='cancelled')
                (root/'group-cli.json').write_text(json.dumps([sent,replay,cancelled],indent=2))
                (root/'group-window.json').write_text(json.dumps(cli('group','window',gid),ensure_ascii=False,indent=2))
                assert not model.errors
            finally:
                snapshot(tui,root,'last-group')
                tui.close()
    finally:
        model.close()
    print('Daemon group mention, speaker handoff, approval ownership and conversation boundary verified.')


if __name__=='__main__':
    parser=argparse.ArgumentParser()
    parser.add_argument('--binary',type=Path,required=True)
    parser.add_argument('--output',type=Path,required=True)
    args=parser.parse_args()
    run(args.binary.resolve(),args.output.resolve())
