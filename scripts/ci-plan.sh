#!/usr/bin/env bash
# Which CI profile an event gets, and which jobs ci-ok may accept as skipped.
#
#   ci-plan.sh profile <event>          prints the profile: always full
#   ci-plan.sh skippable <profile> <code>
#                                       prints the jobs that may be skipped,
#                                       space-separated (possibly nothing)
#
# EVERY EVENT THAT RUNS RUNS THE FULL PIPELINE (owner, 2026-12-10): a pull
# request, every layer of a stack, the merge queue, a push to main, a manual
# dispatch, a workflow_call, and any event this script has never heard of.
# There is no quick profile: a pull request runs every job. A new trigger
# therefore costs time, never coverage.
#
# A DRAFT IS HELD BACK unless it carries the label `run-pipeline:true`: the
# run-pipeline job in ci.yml decides that, every other job reads its answer,
# and ci-ok fails. This plan never sees a held-back draft, so one that gains
# the label or becomes ready runs the full suite from its first run.
#
# Anything else -- an unknown subcommand, a missing argument, a profile or a
# code answer that is not one of the expected words -- exits non-zero, so
# ci-ok fails rather than guess.
set -euo pipefail

FULL_ONLY="test test-arm64 cli cli-windows-x86_64 cli-windows-arm64 guest-smoke"
CODE_ONLY="test test-arm64 guest-smoke"

usage() { echo "usage: ci-plan.sh profile <event> | skippable <profile> <code>" >&2; exit 2; }

case "${1:-}" in
  profile)
    [ $# -eq 2 ] && [ -n "$2" ] || usage
    echo full ;;
  skippable)
    [ $# -eq 3 ] || usage
    case "$2" in full) ;; *) echo "invalid profile: '$2'" >&2; exit 1 ;; esac
    case "$3" in true|false) ;; *) echo "invalid code answer: '$3'" >&2; exit 1 ;; esac
    # No profile skips a job: the only skip left is a change to documentation
    # alone, which is content and not an event.
    skip=
    [ "$3" = false ] && skip="$CODE_ONLY"
    echo "$skip" ;;
  *) usage ;;
esac
