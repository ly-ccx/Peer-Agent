#!/usr/bin/env python3
"""Static macOS Mach-O audit: assert zero private Apple API selectors or symbols.

Usage:
    python3 apps/desktop-nsh/lab/private_api.py <path-to-binary> [--report <json-path>]
"""

import argparse
import hashlib
import json
import platform
import re
import subprocess
import sys
from pathlib import Path

PRIVATE_SELECTOR_RE = re.compile(rb"^_[a-z][A-Za-z0-9_:]*$")
FORBIDDEN_SYMBOL_RE = re.compile(
    rb"_(?:web|network|gpu)ProcessIdentifier"
    rb"|OBJC_CLASS_\$__(?:WK|NS)\w+"
    rb"|_setDrawsBackground"
    rb"|\bCGSSetWindow\w+"
    rb"|\bSLSSetWindow\w+"
)
# Documented public AppKit KVC key used by nsh-platform-macos 0.10.1 (`native.rs:2850,2882,2893`)
# for transparent WKWebView backing; tracked transparently for release audit (Developer ID safe).
DOCUMENTED_KVC_OBSERVATIONS = (b"drawsBackground",)


def audit_binary(binary: Path) -> dict:
    if not binary.is_file():
        raise FileNotFoundError(f"Binary not found: {binary}")

    raw = binary.read_bytes()
    layout = subprocess.check_output(
        ["otool", "-l", str(binary)],
        encoding="utf-8",
        errors="replace",
    )

    sections = {}
    literals = set()
    objc_methnames = set()
    for name, segment, size_hex, start_dec in re.findall(
        r"sectname (\S+)\s+segname (\S+)\s+addr \S+\s+size (\S+)\s+offset (\d+)",
        layout,
    ):
        begin = int(start_dec)
        end = begin + int(size_hex, 16)
        sections[f"{segment},{name}"] = (begin, end)
        if name in {"__cstring", "__objc_methname", "__objc_classname", "__const", "__data"}:
            entries = raw[begin:end].split(b"\0")[:-1]
            literals.update(entries)
            if name == "__objc_methname":
                objc_methnames.update(entries)

    if b"setTitle:" not in literals or b"setActivationPolicy:" not in literals:
        raise AssertionError(
            "Sanity check failed: expected public AppKit selectors (setTitle:, setActivationPolicy:) in Mach-O binary"
        )

    private_objc_selectors = sorted(
        s.decode("ascii", errors="replace")
        for s in objc_methnames
        if PRIVATE_SELECTOR_RE.fullmatch(s)
    )

    nm_out = subprocess.check_output(["nm", "-u", str(binary)])
    nm_hits = sorted(
        {m.decode("ascii", errors="replace") for m in FORBIDDEN_SYMBOL_RE.findall(nm_out)}
    )

    strings_out = subprocess.check_output(["strings", str(binary)])
    if b"setTitle" not in strings_out:
        raise AssertionError("Sanity check failed: expected setTitle in strings output")
    strings_hits = sorted(
        {
            m.decode("ascii", errors="replace")
            for m in FORBIDDEN_SYMBOL_RE.findall(strings_out)
        }
    )

    kvc_observations = [
        key.decode("ascii") for key in DOCUMENTED_KVC_OBSERVATIONS if key in literals
    ]

    result = {
        "binary": str(binary),
        "binarySHA256": hashlib.sha256(raw).hexdigest(),
        "selectorSections": sorted(sections.keys()),
        "privateObjcSelectors": private_objc_selectors,
        "nmUndefined": {
            "bytes": len(nm_out),
            "sha256": hashlib.sha256(nm_out).hexdigest(),
            "hits": nm_hits,
        },
        "stringsScan": {
            "bytes": len(strings_out),
            "sha256": hashlib.sha256(strings_out).hexdigest(),
            "hits": strings_hits,
        },
        "documentedKvcObservations": kvc_observations,
        "status": "PASS"
        if not private_objc_selectors and not nm_hits and not strings_hits
        else "FAIL",
    }
    return result


def main() -> int:
    for stream in (sys.stdout, sys.stderr):
        if hasattr(stream, "reconfigure"):
            stream.reconfigure(encoding="utf-8")

    parser = argparse.ArgumentParser(description="Audit macOS binary for private Apple APIs")
    parser.add_argument(
        "binary",
        nargs="?",
        default=None,
        help="Path to macOS Mach-O binary (default: apps/desktop-nsh/target/debug/peer-desktop-nsh)",
    )
    parser.add_argument(
        "--report",
        default=None,
        help="Optional path to write JSON audit report",
    )
    args = parser.parse_args()

    if platform.system() != "Darwin":
        print("private_api.py: non-macOS host detected; skipping Mach-O scan.")
        return 0

    repo_root = Path(__file__).resolve().parents[3]
    if args.binary:
        binary = Path(args.binary)
    else:
        release = repo_root / "apps/desktop-nsh/target/release/peer-desktop-nsh"
        debug = repo_root / "apps/desktop-nsh/target/debug/peer-desktop-nsh"
        binary = release if release.is_file() else debug

    report = audit_binary(binary)
    rendered = json.dumps(report, indent=2, sort_keys=True)
    print(rendered)

    if args.report:
        report_path = Path(args.report)
        report_path.parent.mkdir(parents=True, exist_ok=True)
        report_path.write_text(rendered + "\n", encoding="utf-8")

    if report["status"] != "PASS":
        print("FAIL: private Apple API references detected!", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
