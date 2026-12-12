"""Generate deterministic CycloneDX inventories and check reviewed notices (Python 3.11+)."""

import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tomllib
from urllib.parse import quote
from prepare import SOURCES

TARGETS = {
    "M": ("macos-arm64", "aarch64-apple-darwin"),
    "L": ("linux-x64", "x86_64-unknown-linux-gnu"),
    "W": ("windows-x64", "x86_64-pc-windows-msvc"),
}
ALLOWED = set(
    "MIT Apache-2.0 BSD-2-Clause BSD-3-Clause ISC Zlib Unicode-3.0 Unicode-DFS-2016 MPL-2.0 CDLA-Permissive-2.0 BSL-1.0 CC0-1.0".split()
)
SDK = "Microsoft.Web.WebView2 static loader@1.0.3800.47"
LOADER = "89c6b872783b8f6c3cedbff618adb42082d455c615453ae10cfc753f1e8f25d8"
APPENDIX = "887ebb2d47b2b8a17352f642232e6a85784ff8e6452fc44fe6531e516d6e150e"


def select(expr):
    """Closed SPDX subset. Unknown leaves, strong copyleft and unknown exceptions fail."""
    tokens = iter(
        expr.replace("/", " OR ").replace("(", " ( ").replace(")", " ) ").split()
    )
    token = next(tokens, None)

    def take():
        nonlocal token
        old, token = token, next(tokens, None)
        return old

    def atom():
        value = take()
        if value == "(":
            selected = either()
            if take() != ")":
                raise ValueError(expr)
            return selected
        if value not in ALLOWED | {"0BSD", "Unlicense"}:
            raise ValueError(expr)
        if token == "WITH":
            take()
            if (value, take()) != ("Apache-2.0", "LLVM-exception"):
                raise ValueError(expr)
            # The additional permission does not replace the base license.
            return "Apache-2.0 WITH LLVM-exception"
        return value if value in ALLOWED else None

    def both():
        left = atom()
        while token == "AND":
            take()
            right = atom()
            left = f"{left} AND {right}" if left and right else None
        return left

    def either():
        left = both()
        while token == "OR":
            take()
            right = both()
            left = left or right
        return left

    selected = either()
    if token or not selected:
        raise ValueError(expr)
    return selected


def digest(data):
    return hashlib.sha256(data).hexdigest()


def encode(obj):
    return (json.dumps(obj, indent=2, sort_keys=True) + "\n").encode()


def main(out, update):
    out.mkdir(exist_ok=True, parents=True)
    lock = Path("Cargo.lock").read_bytes().replace(b"\r\n", b"\n")
    checks = {
        (p["name"], p["version"]): p["checksum"]
        for p in tomllib.loads(lock.decode())["package"]
        if "checksum" in p
    }
    notices = Path("THIRD_PARTY_NOTICES.md")
    previous = notices.read_text(encoding="utf8")
    marker = "## License texts and attributions"
    appendix = previous.split(marker, 1)[1]
    if digest(appendix.encode()) != APPENDIX:
        raise ValueError("review and pin changes to the license appendix")
    refs = json.loads(Path("lab/attributions.json").read_text())
    uses = {SDK: {"UW"}}
    selected = {}
    counts = {}
    for code, (name, target) in TARGETS.items():
        cmd = [
            "cargo",
            "metadata",
            "--format-version",
            "1",
            "--locked",
            "--filter-platform",
            target,
        ]
        meta = json.loads(subprocess.check_output(cmd))
        ids = {}
        components = []
        for p in sorted(meta["packages"], key=lambda p: (p["name"], p["version"])):
            crate, version = p["name"], p["version"]
            key = crate + "@" + version
            ref = "pkg:cargo/" + crate + "@" + quote(version)
            ids[p["id"]] = ref
            if crate == "peer-nsh":
                root = {
                    "type": "application",
                    "name": crate,
                    "version": version,
                    "bom-ref": ref,
                }
                continue
            if crate == "two-face":
                raise ValueError(key)
            lic = p["license"] or ""
            selected[key] = select(lic)
            if crate != "peer-nsh-syntax":
                if key not in refs or refs[key][1] != lic:
                    raise ValueError(("unreviewed notice", key, lic, refs.get(key)))
                uses.setdefault(key, set()).add("U" + code)
            component = {
                "type": "library",
                "name": crate,
                "version": version,
                "bom-ref": ref,
                "licenses": [{"expression": selected[key]}],
                "properties": [{"name": "peer:declaredLicense", "value": lic}],
            }
            if p["source"]:
                component["purl"] = ref
                component["hashes"] = [
                    {"alg": "SHA-256", "content": checks[crate, version]}
                ]
            elif crate in SOURCES:
                component["properties"].append(
                    {"name": "peer:upstreamArchiveSHA256", "value": SOURCES[crate]}
                )
                component["properties"].append(
                    {
                        "name": "peer:patchScriptSHA256",
                        "value": digest(Path("lab/prepare.py").read_text().encode()),
                    }
                )
            elif crate != "peer-nsh-syntax":
                raise ValueError(key)
            if crate == "webview2-com-sys":
                loader = (
                    Path(p["manifest_path"]).parent / "x64/WebView2LoaderStatic.lib"
                )
                if digest(loader.read_bytes()) != LOADER:
                    raise ValueError("Microsoft SDK loader changed")
                components.append(
                    {
                        "type": "library",
                        "name": SDK.split("@")[0],
                        "version": SDK.split("@")[1],
                        "bom-ref": SDK,
                        "licenses": [
                            {
                                "license": {
                                    "name": "Microsoft WebView2 SDK license (L373, L374)"
                                }
                            }
                        ],
                        "hashes": [{"alg": "SHA-256", "content": LOADER}],
                    }
                )
            components.append(component)
        edges = []
        for n in meta["resolve"]["nodes"]:
            deps = {ids[i] for i in n["dependencies"]}
            if ids[n["id"]].startswith("pkg:cargo/webview2-com-sys@"):
                deps.add(SDK)
                edges.append({"ref": SDK, "dependsOn": []})
            edges.append({"ref": ids[n["id"]], "dependsOn": sorted(deps)})
        declared = {c["bom-ref"] for c in components} | {root["bom-ref"]}
        if (
            len(declared) != len(components) + 1
            or {e["ref"] for e in edges} != declared
        ):
            raise ValueError("missing or duplicate component in dependency graph")
        if any(d not in declared for edge in edges for d in edge["dependsOn"]):
            raise ValueError("dangling component reference")
        bom = {
            "bomFormat": "CycloneDX",
            "specVersion": "1.5",
            "version": 1,
            "metadata": {
                "component": root,
                "properties": [{"name": "peer:target", "value": target}],
            },
            "components": components,
            "dependencies": sorted(edges, key=lambda e: e["ref"]),
        }
        counts[name] = len(components)
        (out / f"sbom-{name}.cdx.json").write_bytes(encode(bom))

    head = previous.split("## Component index")[0].split("The mac crate")[0]
    head += f"""The mac crate uses its Apache alternative. The syntax loader is first-party.
Upstream NSH source archive hashes and local edits are in lab/prepare.py.
The source lock SHA-256 is `{digest(lock)}`.

| Platform | System and distribution boundary |
|---|---|
| macOS | AppKit, WebKit and system fonts remain on the OS. The objc2 MIT attribution is L002, Mads Marquart and contributors. |
| Windows | Edge WebView2 Runtime and VC runtime are external. The linked SDK 1.0.3800.47 x64 static loader has SHA-256 `{LOADER}`, with separate terms L373 and L374. |
| Linux | GTK4, Pango and WebKitGTK are dynamically resolved system packages. No system library redistribution is covered. |

MPL-2.0, if present, requires file-level review and source availability for covered files.
The allowlist covers Rust packages. SDK hashes and attached notices are checked independently.
This inventory makes no installation or distribution approval.

## Component index

| Component | Version | Targets | Declared license | Text |
|---|---|---|---|---|
"""
    for key, (companion, lic, labels) in sorted(
        refs.items(), key=lambda pair: pair[0].split("@")
    ):
        targets = sorted(set(companion.split()) | uses.get(key, set()))
        if not targets:
            continue
        for label in labels.split(", "):
            if "### " + label + "\n" not in appendix:
                raise ValueError(key)
        crate, version = key.rsplit("@", 1)
        head += f"| {crate} | {version} | {' '.join(targets)} | {lic} | {labels} |\n"
    expected = head + "\n" + marker + appendix
    if update:
        notices.write_bytes(expected.encode())
    if notices.read_text(encoding="utf8") != expected:
        raise ValueError(
            "stale notices, run lab/sbom_audit.py OUTPUT --write after reviewing attribution changes"
        )
    gate = {
        "status": "PASS",
        "components": counts,
        "selected": selected,
        "allowlist": sorted(ALLOWED),
        "externalSdk": {SDK: LOADER},
        "noticesSHA256": digest(expected.encode()),
        "lockSHA256": digest(lock),
    }
    (out / "license-gate.json").write_bytes(encode(gate))
    print(counts)


if __name__ == "__main__":
    for evil in [
        "GPL-3.0-only",
        "MIT OR AGPL-3.0-only",
        "MIT AND LGPL-2.1",
        "FSL",
        "Foo",
        "MIT WITH custom",
        "MIT OR",
        "0BSD",
        "Unlicense",
    ]:
        try:
            select(evil)
        except ValueError:
            continue
        raise ValueError("policy fail-open: " + evil)
    main(Path(sys.argv[1]), "--write" in sys.argv)
