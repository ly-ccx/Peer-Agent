"""CI binary, not a signed application package."""
import os
import subprocess
import time
from pathlib import Path

start = time.monotonic()
subprocess.run(['cargo', 'build', '--release', '--locked'], check=True)
binary = Path('target/release/peer-nsh' + ('.exe' if os.name == 'nt' else ''))
print(f'NSH release bytes={binary.stat().st_size} seconds={time.monotonic() - start:.2f}')
