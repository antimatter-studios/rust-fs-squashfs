#!/usr/bin/env bash
# A draft pull request runs CI only when it carries `run-pipeline:true`, and
# its `ci-ok` fails rather than skips when it does not (#325).
#
# One job, `run-pipeline`, decides once whether a run does the work, and every
# other job reads its answer. This reads ci.yml as data, runs that job's
# decide step for every kind of event, and runs ci-ok's own step on the
# results a held-back draft leaves behind. A skipped required check reads to
# GitHub as passing, so ci-ok has to run, and fail, on such a draft.
#
#   bash tests/scripts/test-run-pipeline-gate.sh
set -uo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../.." || exit 1

python3 - .github/workflows/ci.yml <<'PY' || exit 1
import json, os, subprocess, sys, tempfile, yaml

LABEL = "run-pipeline:true"
RUN = "needs.run-pipeline.outputs.run == 'true'"
READS = {
    "EVENT": "${{ github.event_name }}",
    "DRAFT": "${{ github.event.pull_request.draft }}",
    "LABELLED": "${{ contains(github.event.pull_request.labels.*.name, '%s') }}" % LABEL,
}

doc = yaml.safe_load(open(sys.argv[1]))
on, jobs = doc.get("on", doc.get(True)), doc["jobs"]
problems = []


def check(ok, problem):
    if not ok:
        problems.append(problem)
    return ok


def needs_of(job):
    needs = job.get("needs") or []
    return [needs] if isinstance(needs, str) else needs


def bash(script, **env):
    return subprocess.run(["bash", "-e", "-c", script], env={**os.environ, **env},
                          capture_output=True, text=True)


# --- 1. The events that must start, or re-decide, a run. -------------------
types = (on.get("pull_request") or {}).get("types") or []
for event in ("opened", "synchronize", "reopened", "ready_for_review",
              "converted_to_draft", "labeled", "unlabeled"):
    check(event in types, f"pull_request.types lacks `{event}`")
for event in ("merge_group", "push", "workflow_dispatch", "workflow_call"):
    check(event in on, f"ci.yml no longer runs on {event}")

# --- 2. The decision, run for every kind of event. -------------------------
gate = jobs.get("run-pipeline")
if check(gate is not None, "no `run-pipeline` job decides whether a run does the work"):
    check("if" not in gate and not needs_of(gate),
          "run-pipeline must run on every event, with no `if:` and no `needs:`")
    check(gate.get("runs-on") == "ubuntu-latest",
          "run-pipeline must run on a hosted runner: a held-back draft takes none of ours")
    check((gate.get("outputs") or {}).get("run") == "${{ steps.decide.outputs.run }}",
          "run-pipeline does not publish its decide step's answer")
    step = next((s for s in gate.get("steps", []) if s.get("id") == "decide"), None)
    if check(step is not None, "run-pipeline has no `decide` step"):
        for name, value in READS.items():
            check((step.get("env") or {}).get(name) == value,
                  f"the decide step's {name} is not {value}")
        for event, draft, labelled, want in (
            ("pull_request", "true", "false", "false"),
            ("pull_request", "true", "true", "true"),
            ("pull_request", "false", "false", "true"),
            ("pull_request", "false", "true", "true"),
            ("merge_group", "", "false", "true"),
            ("push", "", "false", "true"),
            ("workflow_dispatch", "", "false", "true"),
        ):
            with tempfile.TemporaryDirectory() as tmp:
                out = os.path.join(tmp, "output")
                open(out, "w").close()
                ran = bash(step["run"], EVENT=event, DRAFT=draft, LABELLED=labelled,
                           GITHUB_OUTPUT=out, GITHUB_STEP_SUMMARY=os.path.join(tmp, "summary"))
                got = open(out).read().split()
            check(ran.returncode == 0 and got == [f"run={want}"],
                  f"the decision for {event} draft={draft or '-'} labelled={labelled} "
                  f"is {got} (status {ran.returncode}), not run={want}")

# --- 3. Every other job reads the decision, and nothing else about drafts. -
for name, job in jobs.items():
    if name in ("run-pipeline", "ci-ok"):
        continue
    condition = str(job.get("if", ""))
    check("run-pipeline" in needs_of(job)
          and (condition == RUN or condition.startswith(f"({RUN}) && ")),
          f"{name} does not need run-pipeline and carry `if: {RUN}`")
    check("github.event" not in condition, f"{name} decides about the event itself")

# --- 4. ci-ok runs on every event, and fails when the pipeline did not. ----
ci_ok = jobs["ci-ok"]
check(ci_ok.get("if") == "always()",
      "ci-ok does not carry exactly `if: always()`, so a draft's required check can be skipped")
check(set(needs_of(ci_ok)) == set(jobs) - {"ci-ok"}, "ci-ok does not need every other job")
check("|| 'ubuntu-latest'" in str(ci_ok.get("runs-on")),
      "ci-ok has no hosted runner to fall back on when its gate was held back")
judge = next(s for s in ci_ok["steps"] if "NEEDS" in (s.get("env") or {}))
check(judge["env"].get("RUN") == "${{ needs.run-pipeline.outputs.run }}",
      "ci-ok does not read run-pipeline's answer")
names = needs_of(ci_ok)
passed = {n: {"result": "success"} for n in names}
held = {n: {"result": "success" if n == "run-pipeline" else "skipped"} for n in names}


def verdict(run, results, code, profile):
    return bash(judge["run"], RUN=run, CODE=code, PROFILE=profile, NEEDS=json.dumps(results))


for run in ("false", "", "maybe"):
    for results, code, profile in ((held, "", ""), (passed, "true", "full")):
        ran = verdict(run, results, code, profile)
        said = ran.stdout + ran.stderr
        check(ran.returncode != 0 and "draft" in said and LABEL in said,
              f"ci-ok with run-pipeline={run!r} exits {ran.returncode} and does not fail "
              f"naming the draft and {LABEL}")
check(verdict("true", passed, "true", "full").returncode == 0,
      "ci-ok fails a run whose every job succeeded")
for name in names:
    if name != "ci-ok-gate":  # it only picks ci-ok's runner
        for state in ("failure", "cancelled", "skipped"):
            check(verdict("true", {**passed, name: {"result": state}}, "true", "full").returncode,
                  f"ci-ok passes although {name} ended as {state}")

for problem in dict.fromkeys(problems):
    print(f"FAIL  {problem}", file=sys.stderr)
sys.exit(bool(problems))
PY

echo "test-run-pipeline-gate: all checks passed"
