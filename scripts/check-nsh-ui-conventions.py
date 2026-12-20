#!/usr/bin/env python3
"""Repository-root entry point delegating to apps/desktop-nsh/lab/check-nsh-ui-conventions.py."""

import subprocess
import sys
from pathlib import Path

TARGET = Path(__file__).resolve().parents[1] / "apps/desktop-nsh/lab/check-nsh-ui-conventions.py"
raise SystemExit(subprocess.call([sys.executable, str(TARGET), *sys.argv[1:]]))
