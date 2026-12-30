#!/usr/bin/env bash
#
# test-jq-kept-copy.sh -- the Windows CLI jobs use rust-fs-core's shared
# install-jq action and keep no jq helper of their own (rust-fs-core#660).
#
# The shared action resolves the newest jq release at run time, checks it
# against that release's sha256sum.txt, and falls back to a verified kept
# copy when the release storage is down. Its own test,
# tests/scripts/test-install-jq.sh in rust-fs-core, holds that behaviour; this
# guard holds the consumer side:
#
#   - both Windows CLI jobs use the shared install-jq action at @latest, once;
#   - no job in ci.yml downloads jq by itself or runs a local helper;
#   - the repository keeps no scripts/install-jq-windows.sh copy.
#
# The check is proven on samples before it is trusted.
#
#   bash tests/scripts/test-jq-kept-copy.sh
set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
python3 -c 'import yaml' \
    || { echo "FAIL  python3 with its yaml module is required (scripts/tools.sh)" >&2; exit 1; }

python3 - "$REPO" <<'PY'
import pathlib, re, sys, tempfile, yaml

root = pathlib.Path(sys.argv[1])
ACTION = "antimatter-studios/rust-fs-core/.github/actions/install-jq@"
JOBS = ("cli-windows-x86_64", "cli-windows-arm64")
DOWNLOAD = re.compile(
    r"(?i)(?:jqlang/jq|"
    r"(?:curl|wget|invoke-webrequest|start-bitstransfer|choco(?:latey)?\s+install)[^\n]*\bjq\b)")

def strings(node):
    if isinstance(node, str):
        yield node
    elif isinstance(node, dict):
        for value in node.values():
            yield from strings(value)
    elif isinstance(node, list):
        for value in node:
            yield from strings(value)

def downloads_jq(step):
    return bool(DOWNLOAD.search("\n".join(strings(step))))

def problems(ci, where):
    bad = []
    jobs = ci.get("jobs") or {}
    for name in JOBS:
        job = jobs.get(name)
        if not job:
            bad.append(f"{name} is missing")
            continue
        uses = [str(s.get("uses", "")) for s in job.get("steps") or []
                if isinstance(s, dict)]
        if [u for u in uses if u.startswith(ACTION)] != [ACTION + "latest"]:
            bad.append(f"{name} does not use the shared install-jq@latest action once")
    for name, job in jobs.items():
        for i, step in enumerate(job.get("steps") or [], 1):
            if not isinstance(step, dict):
                continue
            if "scripts/install-jq-windows.sh" in "\n".join(strings(step)):
                bad.append(f"{name} step {i} runs a local jq helper")
            if downloads_jq(step):
                bad.append(f"{name} step {i} downloads jq by itself")
    if (where / "scripts/install-jq-windows.sh").exists():
        bad.append("a local jq helper scripts/install-jq-windows.sh remains")
    return bad

# Controls: the check accepts the shared action, and refuses each way a job
# can still install jq itself or keep a local copy.
empty = pathlib.Path("/nonexistent-rust-fs-squashfs-root")

def sample(step=lambda name: {"uses": ACTION + "latest"}):
    return {"jobs": {name: {"steps": [step(name), {"run": "jq --version"}]}
                     for name in JOBS}}

def refused(ci, word):
    got = problems(ci, empty)
    if not got or not any(word in p for p in got):
        raise SystemExit(f"FAIL  control: expected {word!r}, got {got}")

if problems(sample(), empty):
    raise SystemExit(f"FAIL  control: the shared action was refused: {problems(sample(), empty)}")
refused({"jobs": {k: v for k, v in sample()["jobs"].items() if k != JOBS[0]}},
        "cli-windows-x86_64 is missing")
refused(sample(lambda name: {"run": "true"} if name.endswith("arm64")
               else {"uses": ACTION + "latest"}),
        "cli-windows-arm64 does not use the shared install-jq@latest action once")
refused(sample(lambda name: {"uses": ACTION + "v0.8.0"}),
        "does not use the shared install-jq@latest action once")
duplicated = sample()
duplicated["jobs"][JOBS[0]]["steps"].append({"uses": ACTION + "latest"})
refused(duplicated, "does not use the shared install-jq@latest action once")
refused({"jobs": {**sample()["jobs"], "other": {"steps": [
    {"run": "curl -fLO https://github.com/jqlang/jq/releases/latest/download/jq-windows-amd64.exe"}]}}},
        "other step 1 downloads jq by itself")
refused({"jobs": {**sample()["jobs"], "other": {"steps": [
    {"run": "Invoke-WebRequest -Uri $url -OutFile jq.exe"}]}}},
        "other step 1 downloads jq by itself")
refused({"jobs": {**sample()["jobs"], "other": {"steps": [
    {"run": "scripts/install-jq-windows.sh tmp/kept-jq"}]}}},
        "other step 1 runs a local jq helper")
with tempfile.TemporaryDirectory() as tmp:
    (pathlib.Path(tmp) / "scripts").mkdir()
    (pathlib.Path(tmp) / "scripts/install-jq-windows.sh").write_text("#!/bin/sh\n")
    got = problems(sample(), pathlib.Path(tmp))
    if not any("a local jq helper" in p for p in got):
        raise SystemExit(f"FAIL  control: a local jq helper was accepted: {got}")

ci = yaml.safe_load((root / ".github/workflows/ci.yml").read_text())
bad = problems(ci, root)
if bad:
    for b in bad:
        print("FAIL  " + b, file=sys.stderr)
    sys.exit(1)
PY
rc=$?
[ "$rc" -eq 0 ] && echo "PASS  the Windows CLI jobs use the shared install-jq action"
exit "$rc"
