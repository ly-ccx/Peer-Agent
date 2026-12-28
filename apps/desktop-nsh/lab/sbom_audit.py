#!/usr/bin/env python3
"""Deterministic CycloneDX 1.5 SBOM generator, zero-QuickJS/Electron gate,
and closed SPDX license + two-face embedded grammar audit for apps/desktop-nsh.

Python 3.9+ stdlib only (zero third-party pip dependencies).

Usage:
    python3 apps/desktop-nsh/lab/sbom_audit.py [--out <dir>] [--manifest <Cargo.toml>]
"""

import argparse
import hashlib
import json
import re
import struct
import subprocess
import sys
import zlib
from collections import Counter
from pathlib import Path
from urllib.parse import quote

TARGETS = (
    ("macos-arm64", "aarch64-apple-darwin"),
    ("windows-x64", "x86_64-pc-windows-msvc"),
    ("linux-x64", "x86_64-unknown-linux-gnu"),
)

# Forbidden JS VM / Electron / Chromium runtime crates (ADR 166 hard ban).
FORBIDDEN_CRATE_PATTERNS = (
    re.compile(r"(?:^|[-_])quickjs(?:[-_]|$)", re.I),
    re.compile(r"(?:^|[-_])rquickjs(?:[-_]|$)", re.I),
    re.compile(r"^nsh-js$", re.I),
    re.compile(r"^nsh-bundler$", re.I),
    re.compile(r"(?:^|[-_])rusty[-_]?v8(?:[-_]|$)", re.I),
    re.compile(r"(?:^|[-_])electron(?:[-_]|$)", re.I),
    re.compile(r"(?:^|[-_])chromium(?:[-_]|$)", re.I),
)

# Closed SPDX permissive + weak-copyleft allowlist (zero GPL / AGPL / LGPL / SSPL / proprietary).
ALLOWED_LICENSES = {
    "MIT",
    "MIT-0",
    "Apache-2.0",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "ISC",
    "Zlib",
    "Unicode-3.0",
    "Unicode-DFS-2016",
    "MPL-2.0",
    "CDLA-Permissive-2.0",
    "BSL-1.0",
    "CC0-1.0",
    "bzip2-1.0.6",
    "OpenSSL",
}

# Permitted only as non-selected OR alternatives (e.g. `Unlicense OR MIT`);
# standalone `0BSD` / `Unlicense` fail closed matching exp-nsh-native-app policy.
OR_ONLY_ALTERNATIVES = {"0BSD", "Unlicense"}

ALLOWED_WITH_EXCEPTIONS = {
    ("Apache-2.0", "LLVM-exception"),
}

TWO_FACE_LICENSE_NAMES = (
    "Sublime",
    "Mit",
    "Bsd2Clause",
    "Bsd2ClauseFreeBsd",
    "Unlicense",
    "Bsd3Clause",
    "Apache2",
    "Wtfpl",
)


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def encode_deterministic(obj: object) -> bytes:
    return (json.dumps(obj, indent=2, sort_keys=True, ensure_ascii=False) + "\n").encode("utf-8")


def select_spdx(expr: str) -> str:
    """Closed SPDX evaluator. Unknown leaves, copyleft (GPL/AGPL/LGPL), and
    unreviewed exceptions fail closed with ValueError."""
    if not expr or not expr.strip():
        raise ValueError("empty SPDX license expression")

    normalized = expr.replace("/", " OR ").replace("(", " ( ").replace(")", " ) ")
    tokens = iter(normalized.split())
    token = next(tokens, None)

    def take():
        nonlocal token
        old = token
        token = next(tokens, None)
        return old

    def atom():
        value = take()
        if value is None:
            raise ValueError(f"unexpected end of SPDX expression: {expr}")
        if value == "(":
            selected = either()
            if take() != ")":
                raise ValueError(f"unmatched '(' in SPDX expression: {expr}")
            return selected
        if value in {"AND", "OR", "WITH", ")"}:
            raise ValueError(f"unexpected operator '{value}' in SPDX expression: {expr}")
        if token == "WITH":
            take()
            exc = take()
            if (value, exc) not in ALLOWED_WITH_EXCEPTIONS:
                raise ValueError(f"unapproved SPDX exception '{value} WITH {exc}' in: {expr}")
            return f"{value} WITH {exc}"
        if value not in ALLOWED_LICENSES | OR_ONLY_ALTERNATIVES:
            raise ValueError(f"disallowed or unknown SPDX license '{value}' in: {expr}")
        return value if value in ALLOWED_LICENSES else None

    def both():
        left = atom()
        while token == "AND":
            take()
            right = atom()
            left = f"{left} AND {right}" if left and right else None
        return left

    def either():
        options = [both()]
        while token == "OR":
            take()
            options.append(both())
        valid = [opt for opt in options if opt is not None]
        if not valid:
            return None
        for pref in ("Apache-2.0", "MIT", "BSD-3-Clause", "BSD-2-Clause", "ISC"):
            if pref in valid:
                return pref
        return valid[0]

    chosen = either()
    if token is not None or chosen is None:
        raise ValueError(f"SPDX expression not satisfied by allowlist: {expr}")
    return chosen


def parse_lockfile_packages(lock_text: str) -> list:
    """Minimal stdlib Cargo.lock [[package]] parser (works on Python 3.9+)."""
    packages = []
    current = None
    for raw_line in lock_text.splitlines():
        line = raw_line.strip()
        if line == "[[package]]":
            if current:
                packages.append(current)
            current = {}
            continue
        if current is None or not line or line.startswith("#"):
            continue
        if line.startswith("name = "):
            current["name"] = line.split("=", 1)[1].strip().strip('"')
        elif line.startswith("version = "):
            current["version"] = line.split("=", 1)[1].strip().strip('"')
        elif line.startswith("checksum = "):
            current["checksum"] = line.split("=", 1)[1].strip().strip('"')
    if current:
        packages.append(current)
    return packages


def audit_two_face_embedded_licenses(pkg_manifest_path: Path) -> dict:
    """Decompresses and audits every embedded grammar/theme license inside two-face."""
    ack_bin = pkg_manifest_path.parent / "generated" / "acknowledgements_full.bin"
    if not ack_bin.is_file():
        return {"present": False}

    raw = zlib.decompress(ack_bin.read_bytes())
    pos = 0

    def read_u64() -> int:
        nonlocal pos
        (val,) = struct.unpack_from("<Q", raw, pos)
        pos += 8
        return val

    def read_u32() -> int:
        nonlocal pos
        (val,) = struct.unpack_from("<I", raw, pos)
        pos += 4
        return val

    def read_str() -> str:
        nonlocal pos
        length = read_u64()
        text = raw[pos : pos + length].decode("utf-8", errors="replace")
        pos += length
        return text

    def read_list() -> list:
        count = read_u64()
        items = []
        for _ in range(count):
            ty_idx = read_u32()
            ty = (
                TWO_FACE_LICENSE_NAMES[ty_idx]
                if ty_idx < len(TWO_FACE_LICENSE_NAMES)
                else f"Unknown({ty_idx})"
            )
            text = read_str()
            rel_path = read_str()
            items.append((ty, rel_path, text))
        return items

    syntaxes = read_list()
    themes = read_list()
    if pos != len(raw):
        raise ValueError(f"two-face acknowledgements parse mismatch: {pos} != {len(raw)}")

    syntax_counts = Counter(ty for ty, _, _ in syntaxes)
    theme_counts = Counter(ty for ty, _, _ in themes)

    copyleft_hits = []
    copyleft_re = re.compile(r"\b(?:GNU GENERAL PUBLIC|AGPL|LGPL|GPLv[23]|GPL-[23])\b", re.I)
    for group, entries in (("syntax", syntaxes), ("theme", themes)):
        for ty, rel_path, text in entries:
            if copyleft_re.search(text):
                copyleft_hits.append(f"{group}:{rel_path}:{ty}")

    if copyleft_hits:
        raise ValueError(f"two-face embedded copyleft license detected: {copyleft_hits}")

    return {
        "present": True,
        "ackBinSHA256": sha256_bytes(ack_bin.read_bytes()),
        "syntaxCount": len(syntaxes),
        "themeCount": len(themes),
        "syntaxLicenses": dict(sorted(syntax_counts.items())),
        "themeLicenses": dict(sorted(theme_counts.items())),
        "copyleftHits": copyleft_hits,
    }


def run_self_tests() -> None:
    for evil in (
        "GPL-3.0-only",
        "MIT OR AGPL-3.0-only",
        "MIT AND LGPL-2.1",
        "SSPL-1.0",
        "FSL-1.1-MIT",
        "Proprietary",
        "MIT WITH custom-exception",
        "MIT OR",
        "0BSD",
        "Unlicense",
        "",
    ):
        try:
            select_spdx(evil)
        except ValueError:
            continue
        raise AssertionError(f"SPDX policy fail-open on: {evil!r}")


def check_forbidden_name(name: str) -> None:
    for pat in FORBIDDEN_CRATE_PATTERNS:
        if pat.search(name):
            raise ValueError(f"Forbidden runtime dependency detected (ADR 166 ban): {name}")


def audit_workspace(manifest: Path, out_dir: Path) -> dict:
    run_self_tests()
    project_license = Path(__file__).resolve().parents[3] / "LICENSE"
    project_license_name = project_license.read_text(encoding="utf-8").splitlines()[0]
    lock_path = manifest.parent / "Cargo.lock"
    if not lock_path.is_file():
        raise FileNotFoundError(f"Cargo.lock missing: {lock_path}")

    lock_bytes = lock_path.read_bytes()
    lock_packages = parse_lockfile_packages(lock_bytes.decode("utf-8"))
    for pkg in lock_packages:
        name = pkg.get("name", "")
        if name:
            check_forbidden_name(name)

    checksums = {
        (p["name"], p["version"]): p["checksum"]
        for p in lock_packages
        if "name" in p and "version" in p and "checksum" in p
    }

    out_dir.mkdir(parents=True, exist_ok=True)
    target_counts = {}
    selected_licenses = {}
    license_histogram = Counter()
    two_face_audit = {"present": False}
    license_failures = []

    for label, triple in TARGETS:
        raw_meta = subprocess.check_output(
            [
                "cargo",
                "metadata",
                "--manifest-path",
                str(manifest),
                "--format-version=1",
                "--locked",
                "--filter-platform",
                triple,
            ],
            encoding="utf-8",
        )
        meta = json.loads(raw_meta)
        pkgs = {p["id"]: p for p in meta["packages"]}
        root_id = meta["resolve"]["root"]
        ids = {}
        for pid, p in pkgs.items():
            ids[pid] = f"pkg:cargo/{quote(p['name'])}@{p['version']}"

        components = []
        root_component = None
        for pid, p in sorted(pkgs.items(), key=lambda kv: (kv[1]["name"], kv[1]["version"])):
            name = p["name"]
            version = p["version"]
            check_forbidden_name(name)

            if name == "two-face" and not two_face_audit.get("present"):
                two_face_audit = audit_two_face_embedded_licenses(Path(p["manifest_path"]))

            is_local = p.get("source") is None
            entry = {
                "type": "application" if pid == root_id else "library",
                "name": name,
                "version": version,
                "bom-ref": ids[pid],
                "purl": ids[pid],
            }

            if is_local:
                license_name = "Peer Agent First-Party"
                if p.get("license_file"):
                    declared = Path(p["manifest_path"]).parent / p["license_file"]
                    if declared.resolve() == project_license:
                        license_name = project_license_name
                entry["licenses"] = [{"license": {"name": license_name}}]
            else:
                spdx = p.get("license") or ""
                if not spdx:
                    # Inspect crate LICENSE file presence for crates using license-file only
                    # (e.g. ring, webpki-roots, unicode-ident edge cases).
                    license_file = p.get("license_file")
                    if name == "ring" and license_file:
                        spdx = "ISC AND MIT AND OpenSSL"
                    elif license_file:
                        license_failures.append(
                            f"{name}@{version}: missing SPDX `license` (uses license-file={license_file})"
                        )
                        spdx = ""
                if spdx:
                    try:
                        chosen = select_spdx(spdx)
                        key = f"{name}@{version}"
                        selected_licenses[key] = {"declared": spdx, "selected": chosen}
                        license_histogram[chosen] += 1
                        entry["licenses"] = [{"expression": spdx}]
                    except ValueError as exc:
                        license_failures.append(f"{name}@{version}: {exc}")

                digest = checksums.get((name, version))
                if digest:
                    entry["hashes"] = [{"alg": "SHA-256", "content": digest}]

            if pid == root_id:
                root_component = entry
            else:
                components.append(entry)

        edges = []
        for node in meta["resolve"]["nodes"]:
            deps = sorted({ids[dep] for dep in node["dependencies"]})
            edges.append({"ref": ids[node["id"]], "dependsOn": deps})
        edges.sort(key=lambda e: e["ref"])

        bom = {
            "bomFormat": "CycloneDX",
            "specVersion": "1.5",
            "version": 1,
            "metadata": {
                "component": root_component,
                "properties": [
                    {"name": "peer:target", "value": triple},
                    {"name": "peer:lockSHA256", "value": sha256_bytes(lock_bytes)},
                    {"name": "peer:quickjs", "value": "disabled"},
                ],
            },
            "components": components,
            "dependencies": edges,
        }
        (out_dir / f"sbom-{label}.cdx.json").write_bytes(encode_deterministic(bom))
        target_counts[label] = len(components)

    if license_failures:
        uniq = sorted(set(license_failures))
        raise ValueError("SPDX license audit failed:\n  " + "\n  ".join(uniq))

    gate = {
        "status": "PASS",
        "lockSHA256": sha256_bytes(lock_bytes),
        "lockPackageCount": len(lock_packages),
        "quickjsHits": 0,
        "electronHits": 0,
        "targetComponentCounts": target_counts,
        "uniqueExternalCrates": len(selected_licenses),
        "selectedLicenseSummary": dict(sorted(license_histogram.items())),
        "allowlist": sorted(ALLOWED_LICENSES),
        "twoFaceAudit": two_face_audit,
    }
    (out_dir / "license-gate.json").write_bytes(encode_deterministic(gate))
    return gate


def main() -> int:
    for stream in (sys.stdout, sys.stderr):
        if hasattr(stream, "reconfigure"):
            stream.reconfigure(encoding="utf-8")

    parser = argparse.ArgumentParser(description="SBOM & SPDX license audit for apps/desktop-nsh")
    parser.add_argument(
        "positional_out",
        nargs="?",
        default=None,
        help="Optional output directory (positional compatibility)",
    )
    parser.add_argument("--out", default=None, help="Output directory for CycloneDX 1.5 SBOMs")
    parser.add_argument("--manifest", default=None, help="Path to apps/desktop-nsh/Cargo.toml")
    args = parser.parse_args()

    nsh_dir = Path(__file__).resolve().parents[1]
    manifest = Path(args.manifest) if args.manifest else nsh_dir / "Cargo.toml"
    out_dir = Path(args.out or args.positional_out or (nsh_dir / "artifacts" / "sbom"))

    gate = audit_workspace(manifest, out_dir)
    print(json.dumps(gate, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
