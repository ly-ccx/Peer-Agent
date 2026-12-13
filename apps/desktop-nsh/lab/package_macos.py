"""Developer ID beta. Preserve the pinned signatures and publish with RENAME_EXCL."""
import ctypes
import hashlib
import json
import os
from pathlib import Path
import plistlib
import re
import shutil
import subprocess
import sys
import tempfile

IDENTITY = "Developer ID Application: Xu Chu (82672N97RP)"
VERSION = "0.1.0-rc.55-beta.1"
NAME = "Peer Companion"
APP = NAME + ".app"
IMAGE = f"Peer-Companion-{VERSION}-arm64.dmg"
BINS = {
    "peer-native": "0fa0baf18c87cd46d454c52a3fdf98638f6dfe636ea5048daa1f283a46f1b8f5",
    "peer-credential-helper": "3dd912a7e1b0428aa77223e7c016c9d5c182d134cd27b6425de0dc90b1ae6f4a",
}
O = Path(os.environ["O"]).resolve()
SOURCE = Path(os.environ["PEER_NATIVE"]).resolve().parent
DEST = Path(sys.argv[1]).absolute()
if not __debug__ or DEST.exists() or not SOURCE.is_relative_to("/private/tmp"):
    raise ValueError("require assertions, new destination and isolated /tmp inputs")


def run(*args, cwd=None):
    return subprocess.check_output(args, cwd=cwd, text=True, stderr=subprocess.STDOUT)


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def signature(path):
    run("codesign", "--verify", "--deep", "--strict", path)
    info = run("codesign", "-dvvv", path)
    assert "Authority=" + IDENTITY in info
    return re.search(r"^CDHash=(\w+)$", info, re.M)[1]


def publish(src, dest):
    libc = ctypes.CDLL(None, use_errno=True)
    if libc.renamex_np(os.fsencode(src), os.fsencode(dest), 4):
        raise OSError(ctypes.get_errno(), "exclusive rename failed", str(dest))


def inventory(tmp):
    for out in (O, tmp):
        subprocess.run([sys.executable, "lab/sbom_audit.py", out], check=True)
    files = {}
    for target in ("linux-x64", "windows-x64", "macos-arm64"):
        name = f"sbom-{target}.cdx.json"
        assert (O / name).read_bytes() == (tmp / name).read_bytes()
        assert json.loads((O / name).read_bytes())["specVersion"] == "1.5"
        files[name] = sha(O / name)
    return files


def assemble(app, tmp):
    root = app / "Contents"
    res = root / "Resources"
    (res / "bin").mkdir(parents=True)
    (root / "MacOS").mkdir()
    ui = root / "MacOS/peer-nsh"
    shutil.copy(Path(os.environ["CARGO_TARGET_DIR"]) / "release/peer-nsh", ui)
    shutil.copy("../desktop/build/icon.icns", res)
    shutil.copy("THIRD_PARTY_NOTICES.md", res)
    shutil.copy(O / "sbom-macos-arm64.cdx.json", res)
    info = dict(CFBundleIdentifier="com.peer.agent.companion", CFBundleName=NAME,
                CFBundleDisplayName=NAME, CFBundleIconFile="icon.icns",
                CFBundleExecutable="peer-nsh", CFBundlePackageType="APPL",
                CFBundleVersion="55.1", CFBundleShortVersionString=VERSION,
                LSMinimumSystemVersion="14.0", NSHighResolutionCapable=True, LSUIElement=True)
    (root / "Info.plist").write_bytes(plistlib.dumps(info))
    for name, digest in BINS.items():
        assert sha(SOURCE / name) == digest
        shutil.copy(SOURCE / name, res / "bin" / name)
    subprocess.run(["codesign", "--force", "--options", "runtime", "--timestamp",
                    "--sign", IDENTITY, app], check=True)
    signatures = {APP: signature(app)}
    for name, digest in BINS.items():
        path = res / "bin" / name
        assert sha(path) == digest
        signatures[name] = signature(path)
        # These two Rust CLIs have no Objective-C method sections.
        assert "__objc_methname" not in run("otool", "-l", path)
        assert not re.search(r"OBJC_CLASS_\$_(?:NS|WK)|_(?:web|network|gpu)ProcessIdentifier",
                             run("nm", "-u", path))
    subprocess.run([sys.executable, "lab/private_api.py", tmp, ui], check=True)
    audit = json.loads((tmp / "webview-security.json").read_text())["staticAudit"]
    assert audit["binarySHA256"] == sha(ui)
    return signatures, audit


def disk(staging, tmp, expected):
    image = staging / IMAGE
    link = staging / "Applications"
    link.symlink_to("/Applications")
    run("hdiutil", "create", "-quiet", "-format", "UDZO", "-volname", NAME,
        "-srcfolder", staging, tmp / IMAGE)
    link.unlink()
    (tmp / IMAGE).rename(image)
    run("hdiutil", "verify", image)
    mount = tmp / "volume"
    mount.mkdir()
    run("hdiutil", "attach", "-readonly", "-nobrowse", "-noautoopen",
        "-mountpoint", mount, image)
    try:
        assert os.statvfs(mount).f_flag & os.ST_RDONLY
        assert signature(mount / APP) == expected
        for name, digest in BINS.items():
            assert sha(mount / APP / "Contents/Resources/bin" / name) == digest
    finally:
        run("hdiutil", "detach", mount)
    return sha(image)


with tempfile.TemporaryDirectory(dir=DEST.parent, prefix=".companion-") as work:
    tmp = Path(work)
    staging = tmp / "release"
    sbom = inventory(tmp)
    signatures, audit = assemble(staging / APP, tmp)
    image_hash = disk(staging, tmp, signatures[APP])
    files = sorted(p for p in staging.rglob("*") if p.is_file())
    (staging / "SHA256SUMS.txt").write_text("".join(
        f"{sha(p)}  {p.relative_to(staging)}\n" for p in files))
    verify = ["shasum", "-a", "256", "-c", "SHA256SUMS.txt"]
    run(*verify, cwd=staging)
    publish(staging, DEST)
    checks = run(*verify, cwd=DEST)
    assert checks.count(": OK") == len(files)
    assert signature(DEST / APP) == signatures[APP]
    report = dict(head=run("git", "rev-parse", "HEAD").strip(), path=str(DEST), identity=IDENTITY,
                  cdHash=signatures, notarized=False, pinnedSHA256=BINS, dmgSHA256=image_hash,
                  mountedReadOnlyCDHash=signatures[APP], checks=checks.splitlines(),
                  staticAudit=audit, reproducibleSBOM=sbom,
                  licenses=json.loads((O / "license-gate.json").read_text())["components"])
    (O / "s3-signing-and-sbom.json").write_text(json.dumps(report, indent=2)+"\n")
    print(checks)
