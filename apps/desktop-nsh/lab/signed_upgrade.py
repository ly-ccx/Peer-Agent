"""macOS regression: signed_upgrade.py NEW.app OLD.app [OLD.app ...].

Use a temporary home and the shipping offscreen GUI. A second client keeps the
old daemon alive past GUI exit. It disconnects immediately after launching the replacement.
"""
import hashlib
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess as sp
import sys
import tempfile
import time


def install(source, app):
    sp.run(["ditto", source, app], check=True)
    sp.run(["codesign", "--verify", "--deep", "--strict", app], check=True)
    return hashlib.sha256((app / "Contents/Resources/bin/peer-native").read_bytes()).hexdigest()


def connect(home):
    desc = json.loads((home / "core-daemon.json").read_bytes())
    assert Path(desc["endpoint"]).resolve() == home / "run/core.sock"
    sock = socket.socket(socket.AF_UNIX)
    sock.settimeout(6)
    sock.connect(desc["endpoint"])
    reader = sock.makefile("rb")

    def rpc(i, method, **params):
        request = dict(jsonrpc="2.0", id=i, method=method, params=params)
        sock.sendall(json.dumps(request).encode() + b"\n")
        for line in reader:
            msg = json.loads(line)
            if msg.get("id") == i and "method" not in msg:
                assert "result" in msg, (method, msg.get("error", {}).get("code"))
                return msg["result"]
        raise RuntimeError("unexpected EOF")

    hello = rpc(1, "core.initialize", protocolVersion=1, authToken=desc["authToken"],
                client=dict(name="upgrade-check", version="1.0.0"))
    assert hello["pid"] == desc["pid"]
    return desc["pid"], rpc, lambda: (reader.close(), sock.close())


def alive(pid):
    return sp.run(["ps", "-p", str(pid)], stdout=sp.DEVNULL).returncode == 0


def check(root, old, new):
    home = root / "data"
    home.mkdir(mode=0o700)
    app = root / "Peer Agent.app"
    exe = app / "Contents/MacOS/Peer Agent"
    result = root / "probe.json"
    descriptor = home / "core-daemon.json"

    def start(trace):
        result.unlink(missing_ok=True)
        env = dict(HOME=str(root), PEER_AGENT_HOME=str(home), PEER_DATA_HOME=str(home),
                   PATH="/usr/bin:/bin:/usr/sbin:/sbin", TMPDIR=str(root),
                   PEER_NSH_PERF_PROBE="1", PEER_NSH_IDLE_HOLD_SECS="3",
                   PEER_NSH_START_TIMINGS="1", PEER_NSH_PERF_OUT=str(result))
        with trace.open("wb") as log:
            return sp.Popen([exe], env=env, cwd=root, stdout=sp.DEVNULL, stderr=log)

    def finish(process):
        rc = process.wait(timeout=45)
        report = json.loads(result.read_bytes())
        assert rc == 0 and report["ready"] and report["connected"] and report["lastError"] is None, report
        assert report["activationPolicy"] == "Prohibited"
        assert all(report[k] is False for k in ("appActive", "windowVisible", "windowFocused"))
        return report

    old_hash = install(old, app)
    proc = start(root / "before.log")
    for _ in range(400):
        if descriptor.exists() or proc.poll() is not None:
            break
        time.sleep(.025)
    pid, _, close = connect(home)
    try:
        before = finish(proc)
        assert before["daemonPid"] == pid and alive(pid)
        shutil.rmtree(app)
        new_hash = install(new, app)
        assert old_hash != new_hash and alive(pid) and json.loads(descriptor.read_bytes())["pid"] == pid
        trace = root / "after.log"
        successor = start(trace)
    finally:
        close()
    after = finish(successor)
    timings = [line for line in trace.read_text(errors="replace").splitlines()
               if line.startswith("START_TIMING ")]
    assert any("discover_signed_ms=" in line and "found=true" in line for line in timings), timings
    assert any("verify_loaded_pre_ms=" in line and "ok=false" in line for line in timings), timings
    assert sum("spawn_daemon_ms=" in line for line in timings) == 1, timings
    assert after["daemonPid"] != pid and not alive(pid)
    assert before["serverVersion"] == after["serverVersion"]
    for _ in range(100):
        if not alive(after["daemonPid"]) and not descriptor.exists():
            break
        time.sleep(.1)
    assert not descriptor.exists() and not (home / "run/core.sock").exists()
    assert not alive(after["daemonPid"])
    print(json.dumps(dict(old_sha256=old_hash, new_sha256=new_hash, old_pid=pid,
                          first_launch=after, timings=timings, orphan_count=0)), flush=True)


if __name__ == "__main__":
    if len(sys.argv) < 3 or not __debug__:
        raise SystemExit(__doc__)
    for source in sys.argv[2:]:
        with tempfile.TemporaryDirectory(dir="/private/tmp", prefix="peer-upgrade-") as path:
            root = Path(path)
            try:
                check(root, source, sys.argv[1])
            finally:
                if (root / "data/core-daemon.json").exists():
                    _, shutdown, disconnect = connect(root / "data")
                    try:
                        shutdown(2, "core.shutdown", shutdownDaemon=True)
                    finally:
                        disconnect()
