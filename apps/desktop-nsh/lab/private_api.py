"""Check undefined imports, literals and all Objective-C selector names."""

import json
import hashlib
import re
import subprocess
import sys
from pathlib import Path

binary = Path(sys.argv[2] if len(sys.argv)>2 else "target/release/peer-nsh")
root = Path(sys.argv[1])
raw = binary.read_bytes()
# strings also emits arbitrary printable runs in non-string binary data.
# Check real C literals, including short names that strings omits. Record
# section/offset evidence for every extra candidate instead of allowlisting.
layout = subprocess.check_output(["otool", "-l", str(binary)], text=True)
sections = {}
literals = set()
for name, segment, size, start in re.findall(
    r"sectname (\S+)\s+segname (\S+)\s+addr \S+\s+size (\S+)\s+offset (\d+)", layout
):
    begin = int(start)
    end = begin + int(size, 16)
    sections[segment + "," + name] = (begin, end)
    if name in {"__cstring", "__objc_methname", "__objc_classname", "__const", "__data"}:
        literals.update(raw[begin:end].split(b"\0")[:-1])
assert b"setTitle:" in literals and b"setActivationPolicy:" in literals
private = {v for v in literals if re.fullmatch(rb"_[a-z][A-Za-z0-9_:]*", v)}
output = {"selectorSections": list(sections), "extraStrings": []}
for cmd in (["nm", "-u"], ["strings"]):
    data = subprocess.check_output([*cmd, str(binary)])
    hits = set(
        re.findall(
            rb"_(?:web|network|gpu)ProcessIdentifier|OBJC_CLASS_\$_(?:WK|NS)\w+|\bdrawsBackground\b",
            data,
        )
    )
    if cmd[0] == "strings":
        assert b"setTitle" in data
        hits.update(private)
        for candidate in sorted(set(re.findall(rb"(?m)^_[a-z][A-Za-z0-9:]*$", data)) - private):
            for match in re.finditer(re.escape(candidate), raw):
                offset = match.start()
                section = next((s for s, (a, b) in sections.items() if a <= offset < b), "outside sections")
                output["extraStrings"].append(dict(
                    name=candidate.decode(), offset=offset, section=section,
                    nulTerminated=raw[match.end():match.end()+1] == b"\0",
                    contextHex=raw[max(0, offset-4):match.end()+4].hex(),
                ))
    output[" ".join(cmd)] = {
        "bytes": len(data),
        "hits": sorted(s.decode() for s in hits),
        "sha256": hashlib.sha256(data).hexdigest(),
    }
output["binarySHA256"] = hashlib.sha256(raw).hexdigest()
print(output)
report = root / "webview-security.json"
doc = json.loads(report.read_text()) if report.exists() else {}
doc["staticAudit"] = output
report.write_text(json.dumps(doc, indent=2) + "\n")
assert all(not r["hits"] for r in output.values() if isinstance(r, dict))
