"""Inventory the native host's workspace sources, compile-time assets and binary."""
import argparse
import hashlib
import json
import subprocess
from pathlib import Path

root = Path(__file__).resolve().parents[2]
parser = argparse.ArgumentParser()
parser.add_argument('--output', type=Path, required=True)
args = parser.parse_args()
metadata = json.loads(subprocess.check_output(
    ['cargo', 'metadata', '--locked', '--no-deps', '--format-version', '1'], cwd=root))
packages = {p['name']: p for p in metadata['packages']}
pending = ['peer-cli']
closure = {}
while pending:
    name = pending.pop()
    if name in closure:
        continue
    package = packages[name]
    directory = Path(package['manifest_path']).parent.relative_to(root)
    dependencies = sorted({dep['name'] for dep in package['dependencies']
                           if dep['kind'] != 'dev' and dep['name'] in packages})
    closure[name] = {'path': str(directory), 'dependencies': dependencies}
    pending.extend(dependencies)

paths = set()
for item in closure.values():
    directory = root / item['path']
    paths.add(directory / 'Cargo.toml')
    paths.update(p for p in (directory / 'src').rglob('*') if p.is_file())
paths.update((root / 'packages/protocol/contracts/native-cli').glob('*.json'))
sources = []
digest = hashlib.sha256()
for path in sorted(paths):
    relative = str(path.relative_to(root))
    body = path.read_bytes()
    digest.update(relative.encode() + b'\0' + body)
    sources.append({'path': relative, 'bytes': len(body), 'lines': len(body.splitlines())})
binary = Path(metadata['target_directory']) / 'release' / 'peer-native'
if not binary.exists():
    binary = binary.with_suffix('.exe')
result = {
    'version': 2,
    'sourceCommit': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=root, text=True).strip(),
    'entry': 'crates/peer-cli/src/main.rs', 'packages': closure, 'sources': sources,
    'sourceGraphHash': digest.hexdigest(),
    'releaseBinarySha256': hashlib.sha256(binary.read_bytes()).hexdigest() if binary.is_file() else None,
    'limitations': ['Static workspace dependency closure. Target-specific code may not be linked.'],
}
args.output.parent.mkdir(parents=True, exist_ok=True)
args.output.write_text(json.dumps(result, indent=2) + '\n')
print(json.dumps({'packages': len(closure), 'sourceFiles': len(sources), 'sourceGraphHash': digest.hexdigest()}))
