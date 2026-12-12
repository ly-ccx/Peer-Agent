"""WebKit XPC services are parented by launchd. Attribute via macOS responsibility."""
import ctypes
import json
import subprocess
import sys
pid = int(sys.argv[1])
responsible = ctypes.CDLL(None).responsibility_get_pid_responsible_for_pid
rows = subprocess.check_output(['/bin/ps', '-axo', 'pid=,ppid=,rss=,time=,comm='], text=True).splitlines()
tree = []
for row in rows:
    fields = row.split(None, 4)
    if len(fields) != 5:
        continue
    p, parent, rss, cpu, name = fields
    if int(p) == pid or int(parent) == pid or ('WebKit' in name and responsible(int(p)) == pid):
        tree.append(dict(pid=int(p), ppid=int(parent), rssKiB=int(rss), cpu=cpu, name=name.split('/')[-1]))
print(json.dumps(dict(treeMiB=sum(p['rssKiB'] for p in tree)/1024, processes=tree)))
