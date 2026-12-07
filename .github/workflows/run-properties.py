"""Run the Rust property binaries serially and time only their hot execution."""

import argparse
import hashlib
import json
import os
import re
import subprocess
import sys
import tempfile
import time
from datetime import datetime, timezone


PACKAGES = ("peer-store", "peer-runtime", "peer-project-agent")
TEST_TARGETS = {
    "property_agent_invariants",
    "property_runtime_invariants",
    "property_store_invariants",
    "property_nightly_large",
}


def build_binaries(env):
    command = ["cargo", "test", "--locked"]
    for package in PACKAGES:
        command.extend(["-p", package])
    command.extend([
        "--lib", "--test", "property_*", "--no-run",
        "--message-format=json-render-diagnostics",
    ])
    build = subprocess.run(command, env=env, check=True,
                           stdout=subprocess.PIPE, text=True)
    binaries = {}
    for line in build.stdout.splitlines():
        item = json.loads(line)
        if item.get("reason") == "compiler-artifact" and item.get("executable") and item["profile"]["test"]:
            binaries[item["target"]["name"]] = item["executable"]
    expected = {package.replace("-", "_") for package in PACKAGES} | TEST_TARGETS
    if set(binaries) != expected:
        sys.exit(f"Expected {sorted(expected)} property targets, found {sorted(binaries)}")
    return [binaries[name] for name in sorted(binaries)]


def run_binary(binary, options, env):
    command = [binary, *options, "--test-threads=1"]
    passed = 0
    with subprocess.Popen(command, env=env, stdout=subprocess.PIPE, text=True) as process:
        for line in process.stdout:
            print(line, end="", flush=True)
            summary = re.match(r"^test result: ok\. (\d+) passed;", line)
            if summary:
                passed += int(summary[1])
        if process.wait():
            raise subprocess.CalledProcessError(process.returncode, command)
    return passed


def run_rust(tier, repeat, env):
    binaries = build_binaries(env)
    filters = {
        "fixed": [["property_"]],
        "logic": [["property_", "--skip", "property_io_", "--skip", "property_nightly_"]],
        "storage": [["property_io_"], ["property_nightly_", "--ignored"]],
    }[tier]
    # The Windows fixed run spent ~21s in the remaining real-disk and logic
    # properties alone on rc.51. Shared win32 agents later measured 65s while
    # the tests themselves passed, so the ceiling stays above that sample.
    budget = 90 if sys.platform == "win32" else 30
    if tier == "fixed":
        print(f"Rust L0 platform={sys.platform} budget={budget}s", flush=True)
    for _ in range(repeat):
        start = time.monotonic()
        totals = [0] * len(filters)
        for binary in binaries:
            for index, options in enumerate(filters):
                began = time.monotonic()
                totals[index] += run_binary(binary, options, env)
                print(f"{os.path.basename(binary)} {' '.join(options)}: "
                      f"{time.monotonic() - began:.3f}s", flush=True)
        elapsed = time.monotonic() - start
        if not all(totals):
            sys.exit(f"No tests passed for one or more {tier} filters: {totals}")
        print(f"Property binaries {elapsed:.3f}s", flush=True)
        if tier == "fixed" and elapsed >= budget:
            sys.exit(f"Rust L0 exceeded {budget} seconds on {sys.platform}")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("tier", choices=("fixed", "logic", "storage", "desktop"))
    parser.add_argument("--repeat", type=int, default=1)
    args = parser.parse_args()
    if args.repeat < 1:
        parser.error("--repeat must be positive")

    env = os.environ.copy()
    sha = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
    if args.tier == "fixed":
        seed = env.get("PROPTEST_RNG_SEED", "5147")
        cases = env.get("PROPTEST_CASES", "64")
        if (seed, cases) != ("5147", "64"):
            sys.exit("The fixed tier requires seed 5147 and 64 cases")
    else:
        day = datetime.now(timezone.utc).date().isoformat()
        material = f"{day}:{sha}:{args.tier}"
        # fast-check needs a signed 32-bit seed. Use the same derivation for Rust.
        seed = str(int(hashlib.sha256(material.encode()).hexdigest()[:8], 16) & 0x7FFFFFFF)
        cases = "1024" if args.tier == "storage" else "4096"
        print(f"Daily seed input {material}", flush=True)
    print(f"{args.tier} SHA={sha} seed={seed} cases={cases}", flush=True)
    if args.tier == "desktop":
        env.update(FC_SEED=seed, FC_RUNS=cases)
        subprocess.run(["pnpm", "--filter", "@peer-agent/desktop", "test:property"], env=env, check=True)
        return
    env.update(CARGO_BUILD_JOBS="4", PROPTEST_RNG_SEED=seed, PROPTEST_CASES=cases)
    with tempfile.TemporaryDirectory(prefix="peer-properties-") as home:
        env["PEER_AGENT_HOME"] = home
        run_rust(args.tier, args.repeat, env)


if __name__ == "__main__":
    main()
