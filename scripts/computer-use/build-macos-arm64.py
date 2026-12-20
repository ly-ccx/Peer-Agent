#!/usr/bin/env python3
"""Audit and build the independently pinned, preflight-only Peer helper."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import tarfile
import tempfile
import urllib.request


SCRIPT = Path(__file__).resolve().parent
PIN = json.loads((SCRIPT / "cua-driver.lock.json").read_text())
DRIVER = "libs/cua-driver/rust"
BIN = "peer-computer-use-helper"
CARGO = shutil.which("cargo")
PACKAGE = PIN["package"]


def digest(path):
    hasher = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            hasher.update(block)
    return hasher.hexdigest()


def run(*args, cwd=None, capture=False, env=None):
    return subprocess.run(
        args, cwd=cwd, env=env, check=True, text=True,
        stdout=subprocess.PIPE if capture else None
    ).stdout


def extract(archive, tmp):
    root = f"cua-{PIN['commit']}"
    with tarfile.open(archive, "r:gz") as source:
        for entry in source:
            workspace_paths = (f"{root}/{DRIVER}/", f"{root}/libs/cua/")
            if entry.name != f"{root}/LICENSE.md" and not entry.name.startswith(workspace_paths):
                continue
            path = Path(entry.name)
            if path.is_absolute() or ".." in path.parts:
                raise SystemExit("Unsafe path in pinned archive")
            if not entry.isdir() and not entry.isfile():
                raise SystemExit(f"Unsupported archive entry: {entry.name}")
            source.extract(entry, tmp)
    return tmp / root


def audit(driver, env):
    target = PIN["target"]
    metadata = json.loads(run(
        CARGO, "metadata", "--locked", "--filter-platform", target, "--format-version", "1",
        cwd=driver, capture=True, env=env,
    ))
    by_key = {(item["name"], item["version"]): item for item in metadata["packages"]}
    tree = run(
        CARGO, "tree", "--locked", "--target", target, "-p", PACKAGE, "--no-default-features",
        "-e", "normal,build", "--prefix", "none", "--format", "{p}",
        cwd=driver, capture=True, env=env,
    )
    packages = set()
    for row in tree.splitlines():
        match = re.match(r"^([^ ]+) v([^ ]+)", row)
        if match:
            packages.add(match.groups())
        elif row not in {"", "[build-dependencies]", "[dev-dependencies]"}:
            raise SystemExit(f"Unexpected cargo tree row: {row}")
    if (PACKAGE, PIN["tag"].removeprefix("cua-driver-rs-v")) not in packages:
        raise SystemExit("SDK missing from selected graph")
    records = []
    for name, version in sorted(packages):
        package = by_key[(name, version)]
        if any(part in name.lower() for part in PIN["excludedComponents"]):
            raise SystemExit(f"Excluded dependency: {name}")
        if package["source"] is not None and not package["source"].startswith("registry+"):
            raise SystemExit(f"Unexpected source for {name}: {package['source']}")
        if package["source"] is None:
            crate_dir = Path(package["manifest_path"]).parent.resolve()
            if not crate_dir.is_relative_to(driver.resolve()):
                raise SystemExit(f"Path dependency outside reviewed archive: {name}")
        license_text = package["license"]
        identifiers = set(re.split(r"[/()\s]+", license_text or "")) - {"", "OR", "AND", "WITH"}
        if not identifiers or identifiers - set(PIN["allowedLicenses"]):
            raise SystemExit(f"Unapproved license: {name} {version} ({license_text})")
        license_file = package["license_file"]
        if license_file:
            path = Path(package["manifest_path"]).parent / license_file
            if not path.is_file():
                raise SystemExit(f"Missing declared license file: {name} {version}")
        records.append({
            "name": name, "version": version, "license": license_text,
            "licenseFile": license_file, "source": package["source"] or "pinned-upstream",
            "licenseFileSha256": digest(path) if license_file else None,
        })
    return records


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True, help="new directory outside Peer")
    parser.add_argument("--archive", type=Path, help="local copy of the pinned archive")
    args = parser.parse_args()
    if not CARGO or (platform.system(), platform.machine()) != ("Darwin", "arm64"):
        raise SystemExit("A native macOS arm64 Cargo toolchain is required")
    out = args.output.resolve()
    if out.is_relative_to(SCRIPT.parents[1]):
        raise SystemExit("Output must be outside the Peer workspace")
    out.mkdir()
    with tempfile.TemporaryDirectory(prefix="peer-cua-audit-") as directory:
        tmp = Path(directory)
        archive = args.archive or tmp / "cua.tar.gz"
        if not args.archive:
            with urllib.request.urlopen(PIN["sourceUrl"], timeout=60) as response, archive.open("wb") as file:
                shutil.copyfileobj(response, file)
        if digest(archive) != PIN["archiveSha256"]:
            raise SystemExit("Pinned source archive digest mismatch")
        source = extract(archive, tmp)
        driver = source / DRIVER
        if digest(driver / "Cargo.lock") != PIN["cargoLockSha256"]:
            raise SystemExit("Pinned upstream Cargo.lock digest mismatch")
        license_file = source / "LICENSE.md"
        if not license_file.read_text().startswith("MIT License\n"):
            raise SystemExit("Pinned root license is not MIT")
        sdk = driver / "crates" / PACKAGE
        upstream_manifest = sdk / "Cargo.toml"
        upstream_manifest.write_text(upstream_manifest.read_text() + f'\n[[bin]]\nname = "{BIN}"\npath = "peer_helper.rs"\n')
        shutil.copyfile(SCRIPT / "helper.rs", sdk / "peer_helper.rs")
        target_dir = tmp / "target"
        env = dict(os.environ, CARGO_TARGET_DIR=str(target_dir), MACOSX_DEPLOYMENT_TARGET="14.0")
        records = audit(driver, env)
        run(CARGO, "build", "--release", "--locked", "--no-default-features", "--target",
            PIN["target"], "-p", PACKAGE, "--bin", BIN, cwd=driver, env=env)
        binary = out / BIN
        shutil.copy2(target_dir / PIN["target"] / "release" / BIN, binary)
        links = run("/usr/bin/otool", "-L", str(binary), capture=True)
        if "/usr/lib/libSystem.B.dylib" not in links or any(
            line.startswith("\t") and not line.lstrip().startswith(("/System/Library/", "/usr/lib/"))
            for line in links.splitlines()
        ):
            raise SystemExit("Unexpected native link in helper")
        shutil.copyfile(license_file, out / "LICENSE.cua-driver.md")
        (out / "native-links.txt").write_text(links)
        (out / "dependency-licenses.json").write_text(json.dumps(records, indent=2) + "\n")
        receipt = dict(PIN, dependencyCount=len(records), adapterSha256=digest(SCRIPT / "helper.rs"),
                       binarySha256=digest(binary), allowedOperations=["hello", "preflight", "stop"],
                       defaultFeatures=False, productionEligible=False)
        (out / "build-receipt.json").write_text(json.dumps(receipt, indent=2) + "\n")
    print(f"macOS arm64 candidate: {out}")


if __name__ == "__main__":
    main()
