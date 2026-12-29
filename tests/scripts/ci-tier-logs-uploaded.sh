#!/usr/bin/env bash
#
# ci-tier-logs-uploaded.sh -- EVERY CI JOB THAT RUNS A TIER KEEPS ITS LOG,
# AND EVERY ARTIFACT UPLOAD WAITS FOR THE ARTIFACT SERVICE THROUGH CORE.
#
# Each tier writes its whole run to tmp/logs/<tier>.log and prints one line
# naming it. On a CI runner that log goes away with the runner unless it is
# uploaded under `if: always()`, so a failed run loses the reason it failed.
#
# Every upload goes through rust-fs-core's `upload-artifact` action (#680):
# the direct action retries HTTP errors but not a refused connection, so a
# passing job could go red while the artifact service was briefly unreachable.
# A direct `actions/upload-artifact` step anywhere under .github/workflows is
# refused, and every job here that runs a tier must keep its logs through the
# core action.
#
# The check is proven to refuse before it is trusted: a missing upload, an
# on-success upload, an expression success() upload, a wrong path, and a
# direct actions/upload-artifact upload are each refused.
#
#   bash tests/scripts/ci-tier-logs-uploaded.sh
set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
WORKFLOW="$REPO/.github/workflows/ci.yml"
fails=0
ok()   { echo "ok $*"; }
fail() { echo "not ok $*" >&2; fails=$(( fails + 1 )); }

command -v python3 >/dev/null \
    || { echo "not ok python3 is required (the ci-gate lint needs it too)" >&2; exit 1; }
python3 -c 'import yaml' 2>/dev/null \
    || { echo "not ok python3's yaml module is required (pip install pyyaml)" >&2; exit 1; }

work="$(mktemp -d "${TMPDIR:-/tmp}/tier-logs-check.XXXXXX")"
trap 'rm -rf "$work"' EXIT

# check WORKFLOW -> prints one problem per line and exits 1 if any, 0 if none.
check() {
    python3 - "$1" <<'PY'
import re, sys, yaml

CORE = "antimatter-studios/rust-fs-core/.github/actions/upload-artifact@"
DIRECT = "actions/upload-artifact@"
doc = yaml.safe_load(open(sys.argv[1])) or {}
jobs = doc.get("jobs") or {}
runs_a_tier = re.compile(
    r"(^|[\s;&|])(chore\s+test(:[a-z]+)?|(?:bash\s+)?\S*/scripts/tier\.sh\b)", re.M
)

problems = []

# No direct upload action may appear anywhere in a workflow.
for name, job in jobs.items():
    for step in (job or {}).get("steps") or []:
        uses = str(step.get("uses", ""))
        if uses.startswith(DIRECT):
            problems.append(f"{name}: direct {uses} (must use {CORE}...)")

# Every local job that runs a tier keeps tmp/logs through the core action.
for name, job in jobs.items():
    steps = (job or {}).get("steps") or []
    if not any(runs_a_tier.search(str(s.get("run", ""))) for s in steps):
        continue
    kept = False
    for s in steps:
        uses = str(s.get("uses", ""))
        if not uses.startswith(CORE):
            continue
        cond = str(s.get("if", "")).replace("${{", "").replace("}}", "").strip()
        path = str((s.get("with") or {}).get("path", ""))
        always = cond == "always()" or bool(re.fullmatch(
            r"always\(\)\s*&&\s*steps\.[A-Za-z0-9_-]+\.outcome\s*!=\s*'skipped'", cond
        ))
        paths = [p.rstrip("/") for p in path.split()]
        if always and any(p == "tmp/logs" or p.startswith("tmp/logs/") for p in paths):
            kept = True
    if not kept:
        problems.append(f"{name}: runs a tier and does not upload tmp/logs/ under always() through {CORE}")

for problem in problems:
    print(problem)
sys.exit(1 if problems else 0)
PY
}

# --- The real workflows. ----------------------------------------------------
tier_jobs="$(python3 - "$WORKFLOW" <<'PY'
import re, sys, yaml
jobs = (yaml.safe_load(open(sys.argv[1])) or {}).get("jobs") or {}
pat = re.compile(r"(^|[\s;&|])(chore\s+test(:[a-z]+)?|(?:bash\s+)?\S*/scripts/tier\.sh\b)", re.M)
print(sum(1 for j in jobs.values()
          if any(pat.search(str(s.get("run", ""))) for s in (j or {}).get("steps") or [])))
PY
)"
if [ "${tier_jobs:-0}" -ge 4 ]; then
    ok "ci.yml has $tier_jobs jobs that run a tier"
else
    fail "ci.yml has at least four jobs that run a tier (found ${tier_jobs:-0}) -- the scan finds nothing to check"
fi

if out="$(check "$WORKFLOW")"; then
    ok "every job that runs a tier keeps tmp/logs through core's upload action"
else
    fail "ci.yml upload violations: $(echo "$out" | tr '\n' '; ')"
fi

for wf in "$REPO"/.github/workflows/*.yml; do
    [ "$wf" = "$WORKFLOW" ] && continue
    if out="$(check "$wf")"; then
        ok "$(basename "$wf") uses only core's upload action"
    else
        fail "$(basename "$wf") upload violations: $(echo "$out" | tr '\n' '; ')"
    fi
done

# --- The check refuses what it exists to refuse. ----------------------------
write() {
    cat > "$work/$1.yml" <<EOF
on: pull_request
jobs:
  test:
    runs-on: ubuntu-24.04
    steps:
      - run: chore test
$2
EOF
}

write none ''
write on-success '      - uses: antimatter-studios/rust-fs-core/.github/actions/upload-artifact@latest
        with:
          path: tmp/logs/'
write expression '      - uses: antimatter-studios/rust-fs-core/.github/actions/upload-artifact@latest
        if: ${{ success() }}
        with:
          path: tmp/logs/'
write wrong-path '      - uses: antimatter-studios/rust-fs-core/.github/actions/upload-artifact@latest
        if: always()
        with:
          path: fixtures.tar.gz'
write direct '      - uses: actions/upload-artifact@v4
        if: always()
        with:
          path: tmp/logs/'
write good '      - uses: antimatter-studios/rust-fs-core/.github/actions/upload-artifact@latest
        if: ${{ always() }}
        with:
          name: logs-${{ github.job }}
          path: tmp/logs/'
write good-conditional '      - uses: antimatter-studios/rust-fs-core/.github/actions/upload-artifact@latest
        if: always() && steps.tier.outcome != '\''skipped'\''
        with:
          name: tier-logs-cli
          path: tmp/logs/*.log
          if-no-files-found: error'

for shape in none on-success expression wrong-path direct; do
    if check "$work/$shape.yml" >/dev/null; then
        fail "a job whose upload is '$shape' is refused"
    else
        ok "a job whose upload is '$shape' is refused"
    fi
done
for shape in good good-conditional; do
    if check "$work/$shape.yml" >/dev/null; then
        ok "a job uploading tmp/logs/ through core's action as '$shape' is accepted"
    else
        fail "a job uploading tmp/logs/ through core's action as '$shape' is accepted"
    fi
done

if [ "$fails" -gt 0 ]; then
    echo "FAIL  $fails tier-log upload violation(s)" >&2
    exit 1
fi
echo "PASS  every CI job that runs a tier keeps its log through core's upload action"
