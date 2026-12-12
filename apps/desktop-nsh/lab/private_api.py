"""Check undefined imports, literals and all Objective-C selector names."""

import json
import hashlib
import re
import subprocess
import sys
from pathlib import Path

binary = Path("target/release/peer-nsh")
root = Path(sys.argv[1])
output = {}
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
        hits.update(re.findall(rb"(?m)^_[a-z][A-Za-z0-9:]*$", data))
    output[" ".join(cmd)] = {
        "bytes": len(data),
        "hits": sorted(s.decode() for s in hits),
        "sha256": hashlib.sha256(data).hexdigest(),
    }
output["binarySHA256"] = hashlib.sha256(binary.read_bytes()).hexdigest()
print(output)
report = root / "webview-security.json"
doc = json.loads(report.read_text()) if report.exists() else {}
doc["staticAudit"] = output
report.write_text(json.dumps(doc, indent=2) + "\n")
assert all(not r["hits"] for r in output.values() if isinstance(r, dict))
