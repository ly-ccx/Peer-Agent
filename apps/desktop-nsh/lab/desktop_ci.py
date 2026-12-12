"""Real Xvfb/Wayland/Win32 desktop gates. Never run on a personal desktop."""

import ctypes
import json
import os
from pathlib import Path
import queue
import subprocess
import sys
import tempfile
import threading
import time
import traceback

import psutil
from PIL import ImageGrab, ImageChops

if os.environ.get("GITHUB_ACTIONS") != "true" or sys.platform not in ("linux", "win32"):
    raise SystemExit("Requires a dedicated GitHub Linux or Windows desktop")
# The Actions log pipe on Windows can default to CP1252. The reader
# must be able to log the Chinese draft without terminating early.
sys.stdout.reconfigure(encoding="utf-8")
sys.stderr.reconfigure(encoding="utf-8")
win = sys.platform == "win32"
wayland = os.environ.get("GDK_BACKEND") == "wayland"
name = "windows" if win else "wayland" if wayland else "linux"
out = Path("artifacts")
out.mkdir(exist_ok=True)
exe = Path("target/release/peer-nsh" + (".exe" if win else "")).resolve()
records = {}
failures = []


def gate(label, fn):
    try:
        records[label] = fn()
    except Exception:
        records[label] = {"status": "FAIL", "trace": traceback.format_exc()}
        failures.append(label)
        traceback.print_exc()
    finally:
        (out / f"{name}.json").write_text(
            json.dumps(records, indent=2), encoding="utf8"
        )


def descendants(pid):
    items = []
    for child in psutil.Process(pid).children(recursive=True):
        try:
            items.append((child.pid, child.name(), child.create_time()))
        except psutil.NoSuchProcess:
            pass
    return items


def alive(items):
    running = []
    for pid, label, start in items:
        try:
            p = psutil.Process(pid)
            if p.create_time() == start and p.status() != psutil.STATUS_ZOMBIE:
                running.append((pid, label))
        except psutil.NoSuchProcess:
            pass
    return running


def run(test=None):
    with tempfile.TemporaryDirectory(prefix="peer-nsh-") as home:
        bad = Path(home, "forbidden.html")
        bad.write_text("<title>Changed</title>")
        env = dict(
            os.environ,
            HOME=home,
            LOCALAPPDATA=home,
            PEER_AGENT_HOME=str(Path(home, "data")),
            NSH_TEST_FILE=bad.as_uri(),
            XDG_CACHE_HOME=home,
            XDG_CONFIG_HOME=home,
            XDG_DATA_HOME=home,
        )
        child = subprocess.Popen(
            [str(exe), "--lab" if test else "--smoke"],
            env=env,
            cwd=home,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            stdin=subprocess.PIPE,
            encoding="utf8",
            errors="replace",
        )
        events = []
        lines = queue.Queue()
        watched = set()

        def read():
            for line in child.stdout:
                print(child.pid, line.rstrip(), flush=True)
                try:
                    event = json.loads(line)
                except ValueError:
                    event = {"line": line.strip()}
                events.append(event)
                lines.put(event)
            lines.put(None)

        reader = threading.Thread(target=read, daemon=True)
        reader.start()

        def send(cmd):
            print(">", cmd, flush=True)
            child.stdin.write(cmd + "\n")
            child.stdin.flush()

        def until(key, expected=None, timeout=20):
            end = time.monotonic() + timeout
            while time.monotonic() < end:
                try:
                    event = lines.get(timeout=0.2)
                except queue.Empty:
                    continue
                if event is None:
                    break
                if key in event and (expected is None or event[key] == expected):
                    return event[key]
            raise RuntimeError((key, expected, child.poll(), events[-6:]))

        try:
            until("ready", True)
            layout = next(v for v in events if v.get("ready"))
            assert layout["width"] >= 800 and layout["height"] >= 600, layout
            core = next(v["corePid"] for v in events if "corePid" in v)
            if test:
                watched.update(descendants(child.pid))
                test(child.pid, send, until, events, watched)
        finally:
            if test and child.poll() is None:
                watched.update(descendants(child.pid))
                send("quit")
            try:
                code = child.wait(timeout=12)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait()
                raise
            reader.join(3)
            for _ in range(100):
                if not alive(watched):
                    break
                time.sleep(0.1)
            print(
                "exit", code, "observed children", watched, "remaining", alive(watched)
            )
            assert code == 0 and not alive(watched)
        assert not psutil.pid_exists(core)
        assert any(v.get("line") == "Core reaped" for v in events)
        return {"events": events, "childProcesses": sorted(watched), "remaining": []}


def window(pid):
    if win:
        from ctypes import wintypes as wt

        u = ctypes.windll.user32
        handles = []

        @ctypes.WINFUNCTYPE(wt.BOOL, wt.HWND, wt.LPARAM)
        def visit(hwnd, _):
            owner = wt.DWORD()
            u.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
            if owner.value == pid and u.IsWindowVisible(hwnd):
                title = ctypes.create_unicode_buffer(256)
                u.GetWindowTextW(hwnd, title, len(title))
                if title.value == "Peer Desktop":
                    handles.append(hwnd)
            return True

        for _ in range(100):
            u.EnumWindows(visit, 0)
            if handles:
                break
            time.sleep(0.1)
        print("HWNDs", handles, "GetLastError", ctypes.windll.kernel32.GetLastError())
        (hwnd,) = handles
        u.SetForegroundWindow(hwnd)
        rect = wt.RECT()
        assert u.GetWindowRect(hwnd, ctypes.byref(rect))
        dpi = u.GetDpiForWindow(hwnd)
        print("HWND", hwnd, "dpi", dpi, "scale", dpi / 96)
        assert dpi > 0
        return hwnd, (rect.left, rect.top, rect.right, rect.bottom)
    # NSH can report layout before GTK maps the X11 surface. Require
    # the actual mapped Peer title and geometry in this
    # isolated display, even when _NET_WM_PID is not advertised yet.
    try:
        windows = subprocess.check_output(
            ["xdotool", "search", "--sync", "--onlyvisible", "--name", "^Peer Desktop$"],
            text=True, timeout=12,
        ).splitlines()
    finally:
        subprocess.run(["xwininfo", "-root", "-tree"], timeout=5)
    (wid,) = windows
    owner = subprocess.run(
        ["xdotool", "getwindowpid", wid], text=True, stdout=subprocess.PIPE
    )
    if owner.returncode == 0:
        assert int(owner.stdout) == pid, (owner.stdout, pid)
    subprocess.run(["xdotool", "windowfocus", "--sync", wid], check=True, timeout=5)
    geo = subprocess.check_output(
        ["xdotool", "getwindowgeometry", "--shell", wid], text=True
    )
    print(geo)
    d = dict(line.split("=", 1) for line in geo.splitlines())
    x, y, w, h = [int(d[key]) for key in ("X", "Y", "WIDTH", "HEIGHT")]
    assert w >= 800 and h >= 600, geo
    return wid, (x, y, x + w, y + h)


def pixels(pid, send, until, events, watched):
    hwnd, box = window(pid)
    first = None
    for theme in ["paper", "obsidian"]:
        if first is not None:
            send("theme")
        time.sleep(1)
        image = ImageGrab.grab(bbox=box).convert("RGB")
        image.save(out / f"ci-{name}-{theme}.png")
        colors = image.getcolors(image.width * image.height)
        print(theme, box, image.size, len(colors))
        if win and (
            len(colors) <= 64
            or max(n for n, _ in colors) >= image.width * image.height * 0.98
        ):
            print(
                "Desktop capture blank. Retrying direct window capture",
                hwnd,
                ctypes.windll.kernel32.GetLastError(),
            )
            image.save(out / f"raw-{theme}.png")
            image = ImageGrab.grab(window=hwnd).convert("RGB")
            image.save(out / f"ci-{name}-{theme}.png")
            colors = image.getcolors(image.width * image.height)
            print("direct window", theme, image.size, len(colors))
        assert (
            min(image.size) > 300
            and len(colors) > 64
            and max(n for n, c in colors) < image.width * image.height * 0.98
        )
        if first is not None:
            assert (
                ImageChops.difference(first, image)
                .convert("L")
                .point(lambda x: 255 if x > 40 else 0)
                .histogram()[255]
                > image.width * image.height * 0.2
            )
        first = image


def ime(pid, send, until, events, watched):
    hwnd, _ = window(pid)
    send("focus-editor")
    time.sleep(0.4)
    if win:
        u = ctypes.windll.user32

        from ctypes import wintypes as wt

        # The top-level NSH WndProc routes to a windowless RichEdit via
        # text_input::ime. Verify the focused HWND and native guard on receipt.
        class GuiThreadInfo(ctypes.Structure):
            _fields_ = [
                ("cbSize", wt.DWORD), ("flags", wt.DWORD),
                ("active", wt.HWND), ("focus", wt.HWND), ("capture", wt.HWND),
                ("menu", wt.HWND), ("move", wt.HWND), ("caret", wt.HWND),
                ("rect", wt.RECT),
            ]

        info = GuiThreadInfo()
        info.cbSize = ctypes.sizeof(info)
        tid = u.GetWindowThreadProcessId(hwnd, None)
        if not u.GetGUIThreadInfo(tid, ctypes.byref(info)):
            raise ctypes.WinError()
        print("IME thread", tid, "active", info.active, "focus", info.focus)
        assert info.focus == hwnd, (info.focus, hwnd)
        u.SendMessageW.argtypes = [wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM]
        u.SendMessageW.restype = ctypes.c_ssize_t

        def msg(code, value=0, param=0):
            result = u.SendMessageW(hwnd, code, value, param)
            print(
                "SendMessageW",
                hex(code),
                value,
                param,
                result,
                ctypes.windll.kernel32.GetLastError(),
            )

        def enter():
            msg(0x100, 13, 0x1C0001)
            msg(0x101, 13, -1071906815)

        def dispatch(code, composing, flags=0):
            msg(code, 0, flags)
            actual = until("imeDispatch")
            assert actual == [hwnd, code, composing], actual

        dispatch(0x10D, True)
        dispatch(0x10F, True, 8)
    else:

        def key(*keys):
            subprocess.run(
                ["xdotool", "key", "--delay", "80", *keys], check=True, timeout=10
            )

        def enter():
            key("Return")

        key("ctrl+shift+u", "4", "f", "6", "0")
        until("composing", True)
    enter()
    if win:
        assert until("imeReturn") == [True, False]
    time.sleep(0.35)
    assert not any(v.get("rpc") == "project.bot.submitInput" for v in events)
    if win:
        dispatch(0x10E, False)
        for c in "你好":
            msg(0x102, ord(c), 1)
        assert u.GetForegroundWindow() == hwnd
        u.keybd_event(16, 0, 0, 0)
        try:
            time.sleep(0.12)
            enter()
            assert until("imeReturn") == [False, True]
        finally:
            u.keybd_event(16, 0, 2, 0)
    else:
        key("shift+Return")
    time.sleep(0.3)
    send("inspect-editor")
    draft = until("draft")
    assert draft == ("你好\n" if win else "你\n"), repr(draft)
    enter()
    if win:
        assert until("imeReturn") == [False, False]
    until("rpc", "project.bot.submitInput")
    time.sleep(0.3)
    assert sum(v.get("rpc") == "project.bot.submitInput" for v in events) == 1


def web(pid, send, until, events, watched):
    window(pid)
    send("web")
    try:
        until("webMessage", "Ready", 45)
    except RuntimeError:
        print("WebView startup descendants", descendants(pid))
        ImageGrab.grab().save(out / f"raw-{name}-web.png")
        raise
    watched.update(descendants(pid))
    assert any(
        ("msedgewebview2" if win else "webkit") in label.lower()
        for _, label, _ in watched
    ), watched
    for cmd, url in [("external", "https://example.com"), ("local-file", "file://")]:
        send(cmd)
        error = until("webError")
        assert url in error and "not granted" in error, error
        send("verify-page")
        until("webMessage", "Intact")
    send("home")
    until("line", "web unmounted")
    if win:
        browsers = {row for row in watched if "msedgewebview2" in row[1].lower()}
        for _ in range(120):
            if not alive(browsers):
                break
            time.sleep(0.1)
        print("WebView2 after unmount", alive(browsers))
        assert not alive(browsers)
    print("still running after unmount", alive(watched))


if wayland:
    gate("wayland", run)
else:
    for i in range(5):
        gate("cycle" + str(i), run)
    for label, probe in [("pixels", pixels), ("ime", ime), ("web", web)]:
        gate(label, lambda: run(probe))
if failures:
    raise SystemExit("Failed gates: " + str(failures))
