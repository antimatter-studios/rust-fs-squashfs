#!/usr/bin/env bash
set -euo pipefail

repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"

# Check the workflow wiring as well as the helper. Accept a workflow directory
# so the guard can also be run against the original inline install steps.
python3 - "${1:-$repo/.github/workflows}" <<'PY'
from pathlib import Path
import sys
import yaml

workflows = Path(sys.argv[1])
helper = "scripts/ci-ensure-build-essential.sh"
affected = {
    "ci.yml": ("unit", "test", "test-arm64", "cli", "semver"),
    "guest-suite.yml": ("suite-in-vm",),
    "fuzz.yml": ("fuzz",),
    "release.yml": ("test", "publish"),
}
errors = []
for filename, expected_jobs in affected.items():
    workflow = yaml.load((workflows / filename).read_text(), Loader=yaml.BaseLoader)
    for job in expected_jobs:
        steps = workflow.get("jobs", {}).get(job, {}).get("steps", [])
        toolchain = [step for step in steps
                     if step.get("name") == "C toolchain for the gated runner"]
        if len(toolchain) != 1 or toolchain[0].get("run", "").strip() != f"bash {helper}":
            errors.append(f"{filename}:{job}: C toolchain step must call {helper}")
        elif "if" in toolchain[0]:
            errors.append(f"{filename}:{job}: unexpected condition on the C toolchain step")

if errors:
    sys.exit("\n".join(errors))
PY

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
export PATH="$work:$PATH" CALLS="$work/calls"

cat >"$work/dpkg-query" <<'STUB'
#!/usr/bin/env bash
set -eu
[[ "$#" == 3 && "$1" == -W && "$2" == '-f=${db:Status-Status}' ]] || exit 99
echo "query $3" >>"$CALLS"
case "$3" in
    build-essential)
        printf '%s' "$PACKAGE_STATUS"
        exit "${QUERY_RESULT:-0}"
        ;;
    gcc|g++|make|libc6-dev)
        [[ "${TOOLCHAIN_PARTS:-}" == installed && "$3" != "${MISSING_PART:-}" ]] || exit 1
        printf installed
        ;;
    *) exit 99 ;;
esac
STUB
cat >"$work/sudo" <<'STUB'
#!/usr/bin/env bash
set -eu
printf '%s\n' "$*" >>"$CALLS"
if [[ "$*" == 'apt-get update' ]]; then
    exit "${UPDATE_RESULT:-0}"
fi
exit "${INSTALL_RESULT:-0}"
STUB
chmod +x "$work"/{dpkg-query,sudo}

run() {
    : >"$CALLS"
    env RUNNER_OS=Linux RUNNER_ENVIRONMENT=self-hosted PACKAGE_STATUS=installed \
        "$@" bash "$repo/scripts/ci-ensure-build-essential.sh"
}

run RUNNER_ENVIRONMENT=github-hosted
[[ "$(cat "$CALLS")" == "query build-essential" ]]
run RUNNER_ENVIRONMENT=github-hosted PACKAGE_STATUS= QUERY_RESULT=1 TOOLCHAIN_PARTS=installed
[[ "$(cat "$CALLS")" == $'query build-essential\nquery gcc\nquery g++\nquery make\nquery libc6-dev' ]] || {
    echo 'FAIL: a complete hosted toolchain without the metapackage should not run apt' >&2
    cat "$CALLS" >&2
    exit 1
}
run PACKAGE_STATUS= QUERY_RESULT=1 TOOLCHAIN_PARTS=installed MISSING_PART=libc6-dev
[[ "$(cat "$CALLS")" == $'query build-essential\nquery gcc\nquery g++\nquery make\nquery libc6-dev\napt-get update\napt-get install -y build-essential' ]]
run RUNNER_ENVIRONMENT=github-hosted PACKAGE_STATUS= QUERY_RESULT=1
[[ "$(cat "$CALLS")" == $'query build-essential\nquery gcc\napt-get update\napt-get install -y build-essential' ]]
run
[[ "$(cat "$CALLS")" == "query build-essential" ]]
run PACKAGE_STATUS= QUERY_RESULT=1
[[ "$(cat "$CALLS")" == $'query build-essential\nquery gcc\napt-get update\napt-get install -y build-essential' ]]
run PACKAGE_STATUS=unpacked
[[ "$(cat "$CALLS")" == $'query build-essential\nquery gcc\napt-get update\napt-get install -y build-essential' ]]

status=0
run PACKAGE_STATUS=unpacked UPDATE_RESULT=42 || status=$?
[[ "$status" == 42 && "$(cat "$CALLS")" == $'query build-essential\nquery gcc\napt-get update' ]]
status=0
run PACKAGE_STATUS=unpacked INSTALL_RESULT=43 || status=$?
[[ "$status" == 43 ]]

echo "ci-ensure-build-essential: 9 workflow steps and 9 helper cases passed"
