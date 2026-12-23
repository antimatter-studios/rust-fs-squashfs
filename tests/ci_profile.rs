//! The debug run that lets the PR gate see an overflow guards itself.
//!
//! `overflow-checks` is on in debug and off in release, so a defect
//! whose only symptom is an arithmetic overflow panic cannot be
//! observed by a release-only test run. `release.yml` runs a debug suite
//! too -- its `chore test` starts with `task: test:unit` -- and that is
//! NOT the same fact as the pull-request gate being able to see the
//! defect: `release.yml` triggers on a version tag, after the change
//! has already merged. A wrapping bug merges green here and surfaces
//! only when someone else cuts the next release, detached from the
//! change and the person who could have caught it.
//!
//! So `ci.yml` -- the workflow that actually gates a merge -- needs its
//! own debug run, and this file is what keeps it there. Every event that
//! runs runs the same pipeline, a ready pull request included: the only
//! thing that skips a tier is the change's path answer, so a path-gated
//! debug or oracle path still has to gate, on every one of them.
//! It checks `ci.yml` specifically and is not satisfied by `release.yml` having
//! one; see `a_checking_debug_run_that_is_not_in_ci_yml_does_not_satisfy_this_guard`
//! for that distinction pinned as a test rather than left as a comment
//! someone could stop believing.
//!
//! # The run lives in `chores.yml`, one indirection away
//!
//! Every CI job runs chore tasks, so a green local `chore test` is the
//! same evidence as a green CI run. The debug run is therefore not
//! spelled in `ci.yml` at all: the `unit` job calls rust-fs-core's shared
//! `driver-job.yml` and names `test:unit` in the call's `tiers:`, and it is
//! `chores.yml`'s `test:unit` task that carries
//! `EXPECT_OVERFLOW_CHECKS=1` and the `cargo test` (through
//! `scripts/test.sh`, which runs `cargo test --features cli,ffi "$@"`). The guard FOLLOWS
//! THAT INDIRECTION rather than accepting the task's name: a `chore
//! <task>` line in a gating step is resolved in `chores.yml`, through any
//! `task:` items, and the commands found there are held to the same rules
//! as a command written in the step. A job that calls the shared workflow
//! has no step to read, so its call's `tiers:` are resolved the same way;
//! one call is one job, and its tiers are the commands whose results gate.
//! See [`chore_checking_debug_runs`]
//! for the ways a task stops gating (chore may skip it as up to date, or
//! discard its failure).
//!
//! The same indirection carries the rest of the gate: which jobs run on
//! which architecture, where the fixtures come from (the
//! fs-linux-test-harness VM, under KVM, on the x86_64 `fixtures` job --
//! GitHub's arm64 runners have no KVM), and that `ci-ok` waits on every
//! job. Those are pinned by
//! `the_pr_gate_builds_fixtures_once_in_the_harness_vm_and_tests_both_architectures_through_chore`.
//!
//! # The other half: does the debug run actually ask anything
//!
//! A workflow or task file quoting a debug command inside the comment
//! explaining it means a scan
//! that ignored comments would keep passing after the step itself was
//! deleted. And a debug step that compiles but never checks anything is
//! costing a compile for nothing, so the scan also requires the
//! `EXPECT_OVERFLOW_CHECKS` handshake that arms
//! `overflow_checks::the_build_the_gate_asked_to_check_does_check` in
//! `src/lib.rs` -- the runtime half that actually performs an overflow
//! and fails if the build let it through. This file proves the step is
//! present and asked to check; it cannot prove the build can see the
//! overflow, which is what the runtime test is for. Neither is
//! redundant with the other: delete the step and the runtime test never
//! runs at all; keep the step but drop the variable and the runtime
//! test runs, finds nothing to check, and passes doing nothing.

use saphyr::{LoadableYamlNode, Yaml};
use std::path::{Path, PathBuf};

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Read a file the guard depends on, or fail.
///
/// Panics rather than returning `None` on purpose: a version of this
/// that skipped when the file was missing would reproduce the exact
/// blindness the guard exists to prevent.
fn read_or_panic(path: &Path) -> String {
    let text = read_raw_or_panic(path);
    if path.extension().is_some_and(|ext| ext == "yml")
        && path
            .parent()
            .is_some_and(|dir| dir.ends_with(".github/workflows"))
    {
        as_ready(&text)
    } else {
        text
    }
}

fn read_raw_or_panic(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| {
        panic!(
            "cannot read {}: {e}. This guard must fail rather than skip: a \
             version of it that returned early here would be the same \
             blindness it exists to prevent.",
            path.display()
        )
    })
}

/// A workflow as it runs for a ready pull request, a merge group, a push or
/// a dispatch: the run-pipeline gate (see `PIPELINE_RUN`) is true on all of them, so
/// the guards here read the workflow without it, as
/// scripts/check-ready-ci-gate.sh hands it to rust-fs-core's ci-gate.
/// `pull_request_workflows_hold_back_drafts` reads the raw file and holds
/// the gate itself.
fn as_ready(text: &str) -> String {
    let bare = format!("    if: {PIPELINE_RUN}");
    let always = format!("    if: ({PIPELINE_RUN}) && always()");
    let wrapped = format!("    if: ({PIPELINE_RUN}) && (");
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let body = line.trim_end_matches('\n');
        let end = &line[body.len()..];
        if body == bare {
            continue;
        } else if body == always {
            out.push_str("    if: always()");
        } else if let Some(rest) = body
            .strip_prefix(&wrapped)
            .and_then(|rest| rest.strip_suffix(')'))
        {
            out.push_str("    if: ");
            out.push_str(rest);
        } else {
            out.push_str(body);
        }
        out.push_str(end);
    }
    out
}

/// Every `cargo test` invocation in a workflow that would be compiled
/// with overflow checks on AND asked to check for one.
///
/// Three things disqualify a line:
///
/// - it is a YAML comment. Load-bearing here, not defensive: `ci.yml`
///   quotes the debug command verbatim in the comment above the step
///   that runs it;
/// - it is an inline trailing comment on an otherwise-`--release` line;
/// - it passes `--release`, or names a profile explicitly.
///
/// And the run must carry `EXPECT_OVERFLOW_CHECKS=1` -- a debug step
/// that never asks the build anything buys nothing over deleting it.
///
/// `scripts/test.sh` IS `cargo test`, and is read as one. It picks a
/// scratch directory and then runs `cargo test --features cli,ffi "$@"` (inside the
/// harness's `vm.sh session` when the harness is there), so every argument
/// it is given -- `--release`, `-r` -- is cargo's, and the rules above
/// apply to it word for word. `chores.yml` runs the suite through it.
/// That the script still does that is pinned by
/// `scripts_test_sh_is_still_cargo_test_with_its_arguments`: if it
/// stopped passing its arguments through, reading it as `cargo test`
/// would be a lie this guard tells.
fn checking_debug_runs(script: &str) -> Vec<String> {
    script
        .lines()
        .filter_map(|raw| {
            let line = raw.trim_start();
            if line.starts_with('#') {
                return None;
            }
            let command = line.split(" #").next().unwrap_or(line).trim();
            let as_cargo = command.replace(TEST_WRAPPER, "cargo test");
            if !as_cargo.contains("cargo test") {
                return None;
            }
            if as_cargo.contains("--release")
                || as_cargo.contains("--profile")
                || selects_release_by_short_flag(&as_cargo)
            {
                return None;
            }
            if !as_cargo.contains("EXPECT_OVERFLOW_CHECKS=1") {
                return None;
            }
            Some(command.to_string())
        })
        .collect()
}

/// The repository's `cargo test` wrapper. See [`checking_debug_runs`].
const TEST_WRAPPER: &str = "scripts/test.sh";

/// Whether `command` runs `cargo test` with the release profile selected
/// by its short flag (#158).
///
/// `cargo test -r` is `cargo test --release`, and the string check above
/// does not see it. Nor is it one spelling: clap merges short flags, so
/// `-qr` and `-rq` carry it as well, anywhere before `--`. A cluster ends
/// at a short option that takes a value -- `-p`, `-j`, `-F` or `-Z` --
/// whose value is the rest of the word or, when the word ends there, the
/// next one: `-j4 -r` is release, `-pr` names a package `r`. Everything
/// after `--` belongs to the test harness, where `-r` is not cargo's.
fn selects_release_by_short_flag(command: &str) -> bool {
    shell_commands(command).iter().any(|command| {
        let words: Vec<&str> = command.iter().map(String::as_str).collect();
        (0..words.len()).any(|at| {
            // `cargo` by name or by path, then any `+toolchain`, then `test`.
            let is_cargo = words[at] == "cargo" || words[at].ends_with("/cargo");
            let mut next = at + 1;
            while is_cargo && words.get(next).is_some_and(|w| w.starts_with('+')) {
                next += 1;
            }
            is_cargo && words.get(next) == Some(&"test") && release_in(&words[next + 1..])
        })
    })
}

/// `command` split into the commands the shell's control operators --
/// `&&`, `||`, `;`, `|` and `&` -- separate, each as its words, with
/// quotes and backslashes removed as the shell removes them.
///
/// Operators need no spaces: `true&&cargo test -r` is a `cargo test` run,
/// and in `cargo test --lib&&rm -rf build` the `-rf` is `rm`'s. An `&` or
/// `|` straight after `>` or `<` is part of a redirection (`2>&1`, `>|`).
/// Inside quotes, or after a backslash, nothing is an operator or a word
/// break, and what the quotes held is the word: `--features 'a;b' -r` is
/// one command, and `'-r'` is `-r`.
fn shell_commands(command: &str) -> Vec<Vec<String>> {
    let mut commands = vec![Vec::new()];
    let mut word: Option<String> = None;
    let mut chars = command.chars().peekable();
    let mut previous = None;
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                let word = word.get_or_insert_with(String::new);
                word.extend(chars.by_ref().take_while(|&q| q != '\''));
            }
            '"' => {
                let word = word.get_or_insert_with(String::new);
                while let Some(q) = chars.next() {
                    match q {
                        '"' => break,
                        '\\' if matches!(chars.peek(), Some('"' | '\\' | '$' | '`')) => {
                            word.extend(chars.next());
                        }
                        _ => word.push(q),
                    }
                }
            }
            '\\' => word.get_or_insert_with(String::new).extend(chars.next()),
            ';' | '&' | '|' if !matches!(previous, Some('>' | '<')) => {
                if c != ';' && chars.peek() == Some(&c) {
                    chars.next();
                }
                commands.last_mut().unwrap().extend(word.take());
                commands.push(Vec::new());
            }
            c if c.is_whitespace() => commands.last_mut().unwrap().extend(word.take()),
            c => word.get_or_insert_with(String::new).push(c),
        }
        previous = Some(c);
    }
    commands.last_mut().unwrap().extend(word.take());
    commands
}

/// Whether `cargo test`'s `arguments`, up to the end of its own command,
/// carry `-r`. See [`selects_release_by_short_flag`].
///
/// `arguments` are one command's words ([`shell_commands`]), so in
/// `cargo test --lib && rm -rf build` the `r` in `-rf` is not among them.
fn release_in(arguments: &[&str]) -> bool {
    const LONG_OPTIONS_TAKING_A_VALUE: [&str; 15] = [
        "--package",
        "--exclude",
        "--features",
        "--target",
        "--target-dir",
        "--manifest-path",
        "--profile",
        "--test",
        "--bin",
        "--example",
        "--bench",
        "--jobs",
        "--message-format",
        "--color",
        "--config",
    ];
    let mut next_is_a_value = false;
    for &argument in arguments {
        if std::mem::take(&mut next_is_a_value) {
            continue;
        }
        if argument == "--" {
            return false;
        }
        if argument.starts_with("--") {
            next_is_a_value =
                !argument.contains('=') && LONG_OPTIONS_TAKING_A_VALUE.contains(&argument);
        } else if let Some(cluster) = argument.strip_prefix('-') {
            for (at, flag) in cluster.char_indices() {
                match flag {
                    'r' => return true,
                    'p' | 'j' | 'F' | 'Z' => {
                        next_is_a_value = at + 1 == cluster.len();
                        break;
                    }
                    _ => {}
                }
            }
        }
    }
    false
}

/// A workflow, structured just far enough to answer one question:
/// does this step's result actually gate a pull request?
///
/// The line-based scan above finds the command. It cannot see the
/// step's sibling keys, so `if: false` and `continue-on-error: true`
/// left every guard test green while the gate stopped gating -- a step
/// that runs and whose result nothing reads, which is this project's
/// own named defect, committed inside the guard written to prevent it.
///
/// The conditions are ENUMERATED rather than patched one defeat at a
/// time, because twice on this shape the defeat lived in what the scan
/// does not look at rather than in what it compares. A `run:` step
/// gates a pull request only if the step carries no `if:` and no
/// `continue-on-error:`, its job carries neither either, and the
/// workflow still triggers on `pull_request`.
///
/// `if:` and `continue-on-error:` are rejected on the KEY'S PRESENCE,
/// not by evaluating it. `if: false`, `if: ${{ false }}` and an `if:`
/// on an expression that happens to be false are distinct spellings,
/// and four spellings of one manifest key had already defeated a
/// matcher on a sibling repository -- enumerating them is the losing
/// game. Over-strict is the safe direction: a step that genuinely
/// needs a condition can be split out, whereas a guard that
/// interprets conditions acquires a new defeat whenever the syntax
/// grows.
///
/// A step's other keys -- `name:`, `env:`, `uses:`/`with:` -- say
/// nothing about whether the result is read, so they are ACCEPTED. An
/// `env:` mapping in particular must not disqualify a step: that would
/// be over-strictness in the one direction that costs something, since
/// the handshake this guard looks for is itself an environment
/// variable and a maintainer may reasonably move it into a mapping.
///
/// # WHY THIS IS PARSED AND NO LONGER SCANNED
///
/// The version this replaces hand-rolled the YAML, and it was correct
/// only in the sense that it had been patched five times. Each patch
/// was a helper taught one more piece of ordinary grammar:
///
/// ```text
///   without_comment        a trailing `#`, so a commented-out trigger
///                          stopped counting as a trigger
///   key_of                 quotes, so `"if": false` stopped being a
///                          different key from `if: false`
///   opens_a_block_scalar   `|-`, `|+`, `>`, `>-`, `>+`, `|2`, `>2-`,
///                          so a block's contents were read at all
///   indent_of              the block structure itself
///   triggers: Vec<String>  whole names, so `pull_request_review` and
///                          `pull_request` stopped being the same
/// ```
///
/// Every one of those is a rule a YAML parser already has. And the
/// cost of learning them by hand is recorded in this file, twice over:
/// `key_of`'s own comment noted that the identical quote-normalisation
/// had already been added to `profiles_disabling_overflow_checks` a
/// few dozen lines above, after a quoted `"overflow-checks" = false`
/// defeated that scan -- the lesson did not travel between two parsers
/// in one file. Learning it a sixth time was the alternative to this.
///
/// The properties those helpers defended are not dropped with them.
/// Each is now asserted in `mod gating` against the parser instead:
/// every block scalar style is read whole, a quoted key is the same
/// key, a commented-out trigger is not a trigger, and a `#` inside a
/// quoted shell value is content rather than a comment.
///
/// `saphyr` is a dev-dependency, so nothing here reaches a consumer of
/// the crate.
#[derive(Debug)]
struct Step {
    keys: Vec<String>,
    run: String,
}

#[derive(Debug)]
struct Job {
    name: String,
    keys: Vec<String>,
    steps: Vec<Step>,
}

/// A reusable-workflow call, as far as this guard reads one.
#[derive(Debug)]
struct Call {
    /// The `uses:` value, so a test can hold the workflow and its ref.
    workflow: String,
    /// The `job:` input: which of the shared workflow's jobs to run.
    job: String,
    /// The `runner:` input: the caller's gate must supply it.
    runner: String,
    /// The caller's chore tasks, in order. A call with no `tiers:` takes the
    /// shared workflow's own default for that job, which is in
    /// [`default_tiers`]; the `test` shapes have none and refuse an empty
    /// list, so they resolve to no commands rather than to a guess.
    tiers: Vec<String>,
    /// The `fixtures:` input, or `None` when the call leaves it at `true`.
    /// `false` is a caller that makes each image in the job that reads it, so
    /// there is no artifact to download and no `fixtures` job to name.
    fixtures: Option<String>,
    /// The `guest-smoke-command:` input, empty when the call names none and
    /// the shared workflow runs its own `guest-smoke` chore tier.
    guest_smoke_command: String,
}

/// The tier names `driver-job.yml` runs when a call names none, by the
/// `job:` it selects. Empty where the workflow refuses an empty list.
fn default_tiers(job: &str) -> Vec<String> {
    let tiers: &[&str] = match job {
        "unit" => &["test:unit"],
        "lint" => &["lint"],
        "fixtures" => &["fixtures"],
        "guest-smoke" => &["guest-smoke"],
        "cli" => &["cli:install", "test:cli"],
        "semver" => &["check:semver"],
        _ => &[],
    };
    tiers.iter().map(|tier| (*tier).to_string()).collect()
}

/// The shared workflow a job calls, or `None` when it runs its own steps.
///
/// Recognised by the path and nothing else: a `uses:` of some other
/// reusable workflow is not this pilot, and a guard that followed it would
/// be asserting the shape of a file it does not read.
fn call_of(job: &Yaml) -> Option<Call> {
    let uses = field(job, "uses").and_then(Yaml::as_str)?;
    if !uses.contains("/.github/workflows/driver-job.yml@") {
        return None;
    }
    let with = field(job, "with");
    let input = |name: &str| {
        with.and_then(|with| field(with, name))
            .and_then(Yaml::as_str)
            .unwrap_or_default()
    };
    let selected = input("job").to_string();
    let named = input("tiers");
    let tiers = if named.trim().is_empty() {
        default_tiers(&selected)
    } else {
        named.split_whitespace().map(str::to_string).collect()
    };
    Some(Call {
        workflow: uses.to_string(),
        job: selected,
        runner: input("runner").to_string(),
        tiers,
        fixtures: with
            .and_then(|with| field(with, "fixtures"))
            .map(|fixtures| {
                fixtures
                    .as_bool()
                    .unwrap_or_else(|| panic!("a call's `fixtures:` must be a boolean"))
                    .to_string()
            }),
        guest_smoke_command: input("guest-smoke-command").to_string(),
    })
}

#[derive(Debug)]
struct Workflow {
    /// The trigger NAMES, parsed. Not the `on:` block's text: a
    /// substring search over that text answered `true` for
    /// `pull_request_review:` and for `pull_request` sitting inside a
    /// comment, so the guard reported pull-request coverage that was
    /// not there. Neither spelling needs an adversarial author.
    triggers: Vec<String>,
    jobs: Vec<Job>,
    aggregate_needs: Vec<String>,
    aggregate_gates: bool,
}

/// The value of `name` in a YAML mapping, or `None`.
///
/// By name rather than by constructing a key, because `saphyr`'s `Yaml`
/// borrows the source text and building one to hand to `get` is more
/// ceremony than the lookup is worth here.
fn field<'a, 'b>(node: &'a Yaml<'b>, name: &str) -> Option<&'a Yaml<'b>> {
    node.as_mapping()?
        .iter()
        .find(|(key, _)| key.as_str() == Some(name))
        .map(|(_, value)| value)
}

/// The keys of a YAML mapping, as plain strings.
///
/// The parser has already resolved the quoting, so `"if"`, `'if'` and
/// `if` all arrive here as `if`. That is the whole of what `key_of`
/// did: there is no un-quoting step left to forget.
fn keys_of(node: &Yaml) -> Vec<String> {
    node.as_mapping()
        .map(|mapping| {
            mapping
                .iter()
                .filter_map(|(key, _)| key.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// Structure a workflow far enough to answer the questions above.
///
/// Panics on a workflow it cannot parse, deliberately. A guard that
/// returned an empty `Workflow` for a file it did not understand would
/// report "no debug run gates this" -- a failure, so that direction is
/// safe -- but one that returned early with a PASS would be the
/// blindness this module exists to prevent. Failing on the parse error
/// names the real problem instead of a consequence of it.
fn parse_workflow(text: &str) -> Workflow {
    parse_workflow_for_event(text, "pull_request")
}

fn parse_workflow_for_event(text: &str, event: &str) -> Workflow {
    let documents = Yaml::load_from_str(text).unwrap_or_else(|e| {
        panic!(
            "workflow is not valid YAML: {e}. This guard reads the workflow \
             rather than scanning its text, so a file it cannot parse is a \
             failure and never a pass."
        )
    });
    let Some(document) = documents.first() else {
        return Workflow {
            triggers: Vec::new(),
            jobs: Vec::new(),
            aggregate_needs: Vec::new(),
            aggregate_gates: false,
        };
    };

    // `on:` takes three legal shapes: a mapping of trigger names, a
    // sequence of them, or a single scalar. All three are names.
    //
    // Note that `on` survives as the string key `on` and is not folded
    // into the boolean `true` -- saphyr implements the YAML 1.2 core
    // schema, where only `true`/`false` are booleans. The YAML 1.1
    // reading that would break every GitHub workflow ever written does
    // not apply.
    let triggers = match field(document, "on") {
        Some(on) if on.as_mapping().is_some() => keys_of(on),
        Some(on) if on.as_sequence().is_some() => on
            .as_sequence()
            .into_iter()
            .flatten()
            .filter_map(|item| item.as_str().map(str::to_string))
            .collect(),
        Some(on) => on.as_str().map(str::to_string).into_iter().collect(),
        None => Vec::new(),
    };

    let mut jobs = Vec::new();
    let mut aggregate_needs = Vec::new();
    let mut aggregate_gates = false;
    if let Some(mapping) = field(document, "jobs").and_then(Yaml::as_mapping) {
        for (name, body) in mapping.iter() {
            if name.as_str() == Some("ci-ok") {
                aggregate_needs = needs_of(body);
                aggregate_gates = field(body, "if").and_then(Yaml::as_str) == Some("always()")
                    && field(body, "continue-on-error").is_none();
            }
            let mut steps: Vec<Step> = field(body, "steps")
                .and_then(Yaml::as_sequence)
                .into_iter()
                .flatten()
                .map(|step| Step {
                    keys: keys_of(step),
                    // A `run:` block of any style -- `|`, `|-`, `|+`,
                    // `>`, `>-`, `>+`, `|2`, `>2-` -- arrives as one
                    // string with the block folded per its own rules,
                    // so a command inside a shell loop is seen whole
                    // rather than as fragments, and no style is
                    // mistaken for the command itself. That is what
                    // `opens_a_block_scalar` enumerated by hand.
                    run: field(step, "run")
                        .and_then(Yaml::as_str)
                        .unwrap_or_default()
                        .to_string(),
                })
                .collect();
            let call = call_of(body);
            // A CALL'S TIERS ARE ITS COMMANDS. The called workflow has no
            // step in this file for the guard to read, and the `tiers:` the
            // call names are exactly the chore tasks whose results decide
            // the job, so they are walked as if the job had written
            // `chore <tier>` for each. Without this, moving a job to the
            // shared workflow would quietly drop it out of every guard that
            // follows a step into chores.yml -- including the overflow
            // handshake.
            if let Some(call) = &call {
                // A CALL THAT NAMES A COMMAND RUNS IT INSTEAD OF ITS TIERS.
                // With `guest-smoke-command` set the shared workflow skips
                // the tier step and runs the command, so the job's command
                // is that one and the `guest-smoke` tier -- a chore task
                // chores.yml does not have -- is never reached.
                if call.guest_smoke_command.trim().is_empty() {
                    for tier in &call.tiers {
                        steps.push(Step {
                            keys: Vec::new(),
                            run: format!("chore {tier}"),
                        });
                    }
                } else {
                    steps.push(Step {
                        keys: Vec::new(),
                        run: call.guest_smoke_command.clone(),
                    });
                }
            }
            jobs.push(Job {
                name: name.as_str().unwrap_or_default().to_string(),
                keys: gating_keys_of(body, event),
                steps,
            });
        }
    }

    Workflow {
        triggers,
        jobs,
        aggregate_needs,
        aggregate_gates,
    }
}

/// Does this workflow still run on a pull request at all?
///
/// The assumption the `ci.yml`-only scope rests on, and a fact about
/// the file rather than a given: if the triggers stop including
/// `pull_request`, the step gates nothing however it looks.
///
/// MATCHED WHOLE, against parsed trigger names. A substring search
/// over the `on:` block's text answered `true` for
/// `pull_request_review:` -- which fires on review events, not on a
/// pull request opening or being pushed to, so it gates nothing -- and
/// for `pull_request` inside a comment, including the comment that
/// says it was switched off.
///
/// # `pull_request_target` is NOT accepted, and that is a change
///
/// This guard used to accept it, on the reasoning that it also runs on
/// pull requests and can be a required check. That was rust-fs-ext4#149. It runs
/// against the BASE repository with a write token and the repository's
/// secrets, and checks out the base ref by default, so a workflow
/// triggered only that way may never build the contributor's code at
/// all -- and accepting it as proof the merge is gated is permissive
/// in the worst direction for twelve library crates that take pull
/// requests from forks.
///
/// The alternative considered was to accept it conditionally, on
/// finding a checkout that names the pull request head. Both designs
/// refuse when they do not recognise the checkout, so both fail safe;
/// what settled it is that `pull_request_target` appears in ZERO of
/// the twelve repositories' workflows. The conditional branch would
/// guard a configuration that exists nowhere, and "we do not use this
/// trigger, and a test says so" is the better standing statement.
///
/// Note the narrowness of what this refuses: a workflow carrying BOTH
/// `pull_request:` and `pull_request_target:` -- the ordinary way to
/// reach secrets without giving up the gate -- is satisfied by the
/// former and never reaches this question.
fn runs_on_pull_request(wf: &Workflow) -> bool {
    wf.triggers.iter().any(|t| t == "pull_request")
}

/// The branch names a `pull_request:` trigger is restricted to, if any
/// (#132).
///
/// `on: pull_request: branches: [main]` means a pull request based on
/// anything else runs **no** CI — and still collects its review-bot
/// ticks, so it reads as verified. This repository stacks pull requests
/// routinely, which is exactly the case that got nothing: one check
/// against another PR's three on the same day.
fn pull_request_branch_filter(document: &Yaml) -> Vec<String> {
    let Some(on) = field(document, "on").or_else(|| field(document, "true")) else {
        return Vec::new();
    };
    let Some(pr) = field(on, "pull_request") else {
        return Vec::new();
    };
    let Some(branches) = field(pr, "branches") else {
        return Vec::new();
    };
    branches
        .as_sequence()
        .map(|seq| {
            seq.iter()
                .filter_map(|b| b.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// Why `workflow` gates no pull request at all, or `None` if it does.
///
/// The real-file assertions ask this FIRST. Without it, a workflow whose
/// `on:` block moved was reported as having no debug `cargo test` in a
/// step that gates a pull request, which sends the reader to a step that
/// is fine (#155). This names the triggers that were found instead, and
/// says why `pull_request_target` alone does not count.
fn not_a_pull_request_gate(workflow: &str) -> Option<String> {
    let wf = parse_workflow(workflow);
    if runs_on_pull_request(&wf) {
        return None;
    }
    let mut why = format!(
        "the workflow does not trigger on `pull_request` at all (its triggers: {:?}), so \
         none of its steps gates a pull request however they are written. The steps are \
         not the problem; the `on:` block is.",
        wf.triggers
    );
    if wf.triggers.iter().any(|t| t == "pull_request_target") {
        why.push_str(
            " `pull_request_target` alone is refused on purpose: it runs against the base \
             repository and may never build the contributor's code. See \
             `runs_on_pull_request`; carry `pull_request:` beside it.",
        );
    }
    Some(why)
}

/// Keys whose presence on a step or job means its result does not gate.
const NON_GATING_KEYS: [&str; 2] = ["if", "continue-on-error"];

const CODE_CONDITION: &str = "needs.changes.outputs.code == 'true'";
const FULL_CODE_CONDITION: &str =
    "needs.changes.outputs.code == 'true' && needs.changes.outputs.profile == 'full'";

/// Model a code change in the selected event. `scripts/ci-plan.sh` answers
/// `full` for every event that runs -- a pull request, every layer of a
/// stack, the merge queue, a push, a dispatch -- so the profile half of the
/// full-code condition is always satisfied and both spellings gate on the
/// change's path answer alone. A condition the guard does not read, and
/// failure suppression, remain non-gating.
fn gating_keys_of(job: &Yaml, _event: &str) -> Vec<String> {
    let keys = keys_of(job);
    let condition = field(job, "if").and_then(Yaml::as_str);
    let path_gated = (condition == Some(CODE_CONDITION) || condition == Some(FULL_CODE_CONDITION))
        && needs_of(job).iter().any(|n| n == "changes")
        && !keys.iter().any(|k| k == "continue-on-error");
    keys.into_iter()
        .filter(|k| !(path_gated && k == "if"))
        .collect()
}

fn carries_a_non_gating_key(keys: &[String]) -> bool {
    keys.iter().any(|k| NON_GATING_KEYS.contains(&k.as_str()))
}

/// Walk a workflow's steps and collect what `select` finds in each
/// `run:`.
///
/// `gating` restricts the walk to steps whose result the pull-request
/// gate actually reads: the workflow must still trigger on a pull
/// request, and neither the job nor the step may carry a key from
/// [`NON_GATING_KEYS`].
///
/// One walk, shared by both halves of the guard. BOTH HALVES ARE
/// STEP-AWARE, and that is deliberate. On the sibling `rust-fs-btrfs`
/// copy of this guard the headline assertion was left line-based while
/// only the handshake one was step-aware, so under `if: false` the
/// headline PASSED and its own failure message would have claimed the
/// pull-request gate could see an overflow when the step it names does
/// not run. Sharing the walk is what stops the two drifting apart
/// again, rather than fixing them separately twice.
fn scan_steps(workflow: &str, gating: bool, select: &dyn Fn(&str) -> Vec<String>) -> Vec<String> {
    scan_steps_for_event(workflow, "pull_request", gating, select)
}

fn scan_steps_for_event(
    workflow: &str,
    event: &str,
    gating: bool,
    select: &dyn Fn(&str) -> Vec<String>,
) -> Vec<String> {
    let wf = parse_workflow_for_event(workflow, event);
    if gating && event != "pull_request" && !profile_planner_is_wired(workflow) {
        return Vec::new();
    }
    if gating && !wf.triggers.iter().any(|trigger| trigger == event) {
        return Vec::new();
    }
    let mut out = Vec::new();
    for job in &wf.jobs {
        if gating
            && event != "pull_request"
            && (!wf.aggregate_gates || !wf.aggregate_needs.contains(&job.name))
        {
            continue;
        }
        if gating && carries_a_non_gating_key(&job.keys) {
            continue;
        }
        for step in &job.steps {
            if gating && carries_a_non_gating_key(&step.keys) {
                continue;
            }
            out.extend(select(&step.run));
        }
    }
    out
}

/// A task in `chores.yml`, structured just far enough to answer the
/// same question [`Step`] answers: does running it gate on its commands?
#[derive(Debug)]
struct ChoreTask {
    keys: Vec<String>,
    cmds: Vec<ChoreCmd>,
}

/// One item of a task's `cmds:`. Taskfile v3 spells it as a bare string,
/// or a mapping carrying `cmd:` (a shell command) or `task:` (another
/// task's name) beside keys such as `ignore_error:`.
#[derive(Debug)]
enum ChoreCmd {
    Shell {
        keys: Vec<String>,
        command: String,
    },
    Task {
        keys: Vec<String>,
        name: String,
    },
    /// `defer:` and anything else chore grows. Never counted: what the
    /// guard cannot read, it cannot say gates.
    Other,
}

/// Parse `chores.yml`'s `tasks:` into [`ChoreTask`]s, by name.
///
/// Panics on text it cannot parse, for the reason [`parse_workflow`]
/// does: a resolver that returned no tasks would turn every `chore`
/// line into a panic naming the wrong cause, and one that returned early
/// with a pass would be blind.
fn parse_chores(text: &str) -> std::collections::BTreeMap<String, ChoreTask> {
    let documents = Yaml::load_from_str(text).unwrap_or_else(|e| {
        panic!(
            "chores.yml is not valid YAML: {e}. The guard follows `chore <task>` into it, so \
             a file it cannot parse is a failure and never a pass."
        )
    });
    let mut tasks = std::collections::BTreeMap::new();
    let Some(mapping) = documents
        .first()
        .and_then(|document| field(document, "tasks"))
        .and_then(Yaml::as_mapping)
    else {
        return tasks;
    };
    for (name, body) in mapping.iter() {
        let Some(name) = name.as_str() else { continue };
        let cmds = field(body, "cmds")
            .and_then(Yaml::as_sequence)
            .into_iter()
            .flatten()
            .map(|item| {
                if let Some(command) = item.as_str() {
                    return ChoreCmd::Shell {
                        keys: Vec::new(),
                        command: command.to_string(),
                    };
                }
                let keys = keys_of(item);
                if let Some(name) = field(item, "task").and_then(Yaml::as_str) {
                    ChoreCmd::Task {
                        keys,
                        name: name.to_string(),
                    }
                } else if let Some(command) = field(item, "cmd").and_then(Yaml::as_str) {
                    ChoreCmd::Shell {
                        keys,
                        command: command.to_string(),
                    }
                } else {
                    ChoreCmd::Other
                }
            })
            .collect();
        tasks.insert(
            name.to_string(),
            ChoreTask {
                keys: keys_of(body),
                cmds,
            },
        );
    }
    tasks
}

/// Keys whose presence on a chore TASK means running it may not run its
/// commands, or may not fail when they do.
///
/// `sources:`, `generates:` and `status:` are how a task tells chore it
/// is up to date, and an up-to-date task is SKIPPED: its commands do not
/// run and the step is green. That is exactly `if:` one file away. The
/// rest are the task-level spellings of `if:` and `continue-on-error:`
/// themselves. Presence, not value, as with [`NON_GATING_KEYS`], and for
/// the same reason: a guard that evaluated a fingerprint or a platform
/// list would acquire a new defeat whenever chore's syntax grows.
const NON_GATING_TASK_KEYS: [&str; 6] = [
    "sources",
    "generates",
    "status",
    "ignore_error",
    "platforms",
    "if",
];

/// Keys whose presence on one `cmds:` item means its failure is not the
/// task's failure, or that it may not run.
const NON_GATING_CMD_KEYS: [&str; 3] = ["ignore_error", "platforms", "if"];

fn carries_any(keys: &[String], forbidden: &[&str]) -> bool {
    keys.iter().any(|k| forbidden.contains(&k.as_str()))
}

/// The task names a step's `run:` hands to chore, in order.
///
/// A command -- as [`shell_commands`] splits a line -- whose first word
/// is `chore` (after any `NAME=value` assignments) names its task in the
/// first word after it that is not a flag, so `chore test:unit --force`
/// is `test:unit`. Comment lines and trailing comments are not commands,
/// as in [`checking_debug_runs`].
///
/// `! chore x` is NOT an invocation of `x` for this purpose: the `!`
/// inverts it, so the step is green exactly when the task fails.
/// Is this word the chore executable?
///
/// `chore`, a path ending in `/chore`, and `{{.CHORE_EXE}}` -- the
/// Taskfile template variable for the running binary, which is how
/// `chores.yml` calls one task from inside another task's shell block.
///
/// THE TEMPLATE SPELLING IS NOT A CURIOSITY. `chore test` reaches every
/// tier in this repository through `"{{.CHORE_EXE}}" test:native`, so a
/// resolver that only knew the literal `chore` stopped at the `test`
/// task and saw nothing it runs -- which is every oracle tier, and the
/// debug run too on any workflow that spells its step `chore test`.
fn is_chore(word: &str) -> bool {
    word == "chore" || word.ends_with("/chore") || word == "{{.CHORE_EXE}}"
}

fn chore_invocations(script: &str) -> Vec<String> {
    let mut found = Vec::new();
    for raw in script.lines() {
        let line = raw.trim_start();
        if line.starts_with('#') {
            continue;
        }
        let line = line.split(" #").next().unwrap_or(line);
        for words in shell_commands(line) {
            let mut words = words
                .iter()
                .map(String::as_str)
                .skip_while(|w| (w.contains('=') && !w.starts_with('-')) || *w == "exec");
            let Some(program) = words.next() else {
                continue;
            };
            if !is_chore(program) {
                continue;
            }
            if let Some(task) = words.find(|w| !w.starts_with('-')) {
                found.push(task.to_string());
            }
        }
    }
    found
}

/// The checking debug runs chore performs, and cannot skip or discard,
/// when asked to run `task` -- following `task:` items down.
///
/// A task gates on its commands only if neither it nor any task on the
/// path to it carries a key from [`NON_GATING_TASK_KEYS`], and a command
/// counts only if its own item carries no key from
/// [`NON_GATING_CMD_KEYS`]. Each command is then held to
/// [`checking_debug_runs`], exactly as a command in a workflow step is.
///
/// A task naming itself, directly or through others, does not loop: the
/// repeated edge contributes nothing, which can only under-count.
///
/// # A TASK THAT DOES NOT EXIST IS A PANIC
///
/// Not an empty result. `chore test:unti` fails the CI step, so the
/// guard would report "no debug run gates" and send the reader looking
/// for a missing handshake; naming the task that is not there names the
/// real cause.
fn chore_checking_debug_runs(
    tasks: &std::collections::BTreeMap<String, ChoreTask>,
    task: &str,
    path: &mut Vec<String>,
) -> Vec<String> {
    chore_gating_commands(tasks, task, path)
        .into_iter()
        .flat_map(|(trail, command)| {
            checking_debug_runs(&command)
                .into_iter()
                .map(move |run| format!("chore {trail}: {run}"))
        })
        .collect()
}

/// Every shell command running `task` would run, as `(trail, command)`.
///
/// The rules about what counts live here and nowhere else, so the guards
/// built on it cannot drift apart on them: a task carrying a key from
/// [`NON_GATING_TASK_KEYS`] contributes nothing, nor does a `cmds:` item
/// carrying one from [`NON_GATING_CMD_KEYS`]; a task naming itself,
/// directly or through others, contributes the repeated edge once, which
/// can only under-count; and a task that does not exist is a panic
/// naming it rather than an empty result that would send the reader
/// looking for the wrong cause.
///
/// `trail` is the chain of task names that reached the command, so a
/// failure can say which task to edit rather than only which command is
/// missing.
fn chore_gating_commands(
    tasks: &std::collections::BTreeMap<String, ChoreTask>,
    task: &str,
    path: &mut Vec<String>,
) -> Vec<(String, String)> {
    if path.iter().any(|on_path| on_path == task) {
        return Vec::new();
    }
    let Some(body) = tasks.get(task) else {
        let mut via = path.join(" -> ");
        if via.is_empty() {
            via.push_str("a workflow step");
        }
        panic!(
            "`chore {task}` (from {via}) names no task in chores.yml. Its tasks: {:?}",
            tasks.keys().collect::<Vec<_>>()
        );
    };
    if carries_any(&body.keys, &NON_GATING_TASK_KEYS) {
        return Vec::new();
    }
    path.push(task.to_string());
    let mut out = Vec::new();
    for cmd in &body.cmds {
        match cmd {
            ChoreCmd::Shell { keys, command } if !carries_any(keys, &NON_GATING_CMD_KEYS) => {
                out.push((path.join(" -> "), command.clone()));
                // AND A TASK MAY CALL ANOTHER FROM INSIDE A SHELL
                // BLOCK, not only through a `task:` item. `chores.yml`'s
                // `test` picks between `test:native` and `test:vm` with
                // a shell `if`, which no `task:` item can express -- so
                // a walker that only followed `task:` stopped at `test`
                // and saw none of the tiers it runs.
                for called in chore_invocations(command) {
                    out.extend(chore_gating_commands(tasks, &called, path));
                }
            }
            ChoreCmd::Task { keys, name } if !carries_any(keys, &NON_GATING_CMD_KEYS) => {
                out.extend(chore_gating_commands(tasks, name, path));
            }
            _ => {}
        }
    }
    path.pop();
    out
}

/// The checking debug runs of steps that ACTUALLY GATE a pull request,
/// following each `chore <task>` into `chores`, the text of chores.yml.
///
/// This is the function the guard below asks, and the whole of the
/// difference: [`checking_debug_runs`] finds the command, this asks
/// whether anything reads its result. Adding `if: false` to the
/// guarded step in `ci.yml`, or `continue-on-error: true`, left all
/// the guard's tests green while the gate stopped gating. See #142.
///
/// The chores text is a PARAMETER, not read here, so the rules can be
/// proved against small fixtures; the real guard hands it the
/// repository's own `chores.yml`.
fn gating_checking_debug_runs_via_chore(workflow: &str, chores: &str) -> Vec<String> {
    checking_debug_runs_via_chore_for_event(workflow, chores, "pull_request")
}

fn checking_debug_runs_via_chore_for_event(
    workflow: &str,
    chores: &str,
    event: &str,
) -> Vec<String> {
    let tasks = parse_chores(chores);
    scan_steps_for_event(workflow, event, true, &|run| {
        let mut found = checking_debug_runs(run);
        for task in chore_invocations(run) {
            found.extend(chore_checking_debug_runs(&tasks, &task, &mut Vec::new()));
        }
        found
    })
}

/// [`gating_checking_debug_runs_via_chore`] with no chore tasks at all,
/// for the workflow-only fixtures in `mod gating`. A `chore` line in the
/// workflow panics here, as naming a task that does not exist.
fn gating_checking_debug_runs(workflow: &str) -> Vec<String> {
    gating_checking_debug_runs_via_chore(workflow, "tasks: {}\n")
}

fn workflow_path(name: &str) -> PathBuf {
    manifest_dir().join(".github").join("workflows").join(name)
}

/// The guard. Reads `ci.yml` -- the workflow that gates a pull request
/// -- and refuses if nothing there compiles the overflow checks and
/// asks the build to prove it, whether a step spells the run itself or
/// runs a `chores.yml` task that does.
///
/// `ci.yml` specifically, not `release.yml`. `release.yml` runs the
/// same debug task through `chore test`; it does not run on a pull
/// request, so its presence says nothing about whether a merge was
/// gated by it.
#[test]
fn the_pr_gate_still_tests_in_a_profile_that_can_see_an_overflow() {
    let path = workflow_path("ci.yml");
    let workflow = read_or_panic(&path);
    let chores = read_or_panic(&manifest_dir().join("chores.yml"));

    if let Some(why) = not_a_pull_request_gate(&workflow) {
        panic!("{}: {why}", path.display());
    }
    let debug_runs = gating_checking_debug_runs_via_chore(&workflow, &chores);
    assert!(
        !debug_runs.is_empty(),
        "no `cargo test` reached from {} -- in a step, or in the chores.yml task a \
         `chore <task>` step runs -- runs without `--release` while setting \
         EXPECT_OVERFLOW_CHECKS=1 IN A STEP WHOSE RESULT GATES A PULL REQUEST, so a \
         defect whose only symptom is an arithmetic overflow panic can merge without \
         the PR gate ever seeing it. The run belongs in chores.yml's `test:unit`, run \
         by ci.yml's `unit` job; a task carrying sources/generates/status (chore may \
         skip it) or a cmd carrying ignore_error does not count. release.yml running \
         it does not help: it triggers on a version tag, after the change has merged.",
        path.display()
    );
}

/// The parsed first document of `text`, read from `path`, or a panic
/// naming the file.
fn load_document<'t>(text: &'t str, path: &Path) -> Yaml<'t> {
    Yaml::load_from_str(text)
        .unwrap_or_else(|e| panic!("{} is not valid YAML: {e}", path.display()))
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("{} is empty", path.display()))
}

fn job<'a, 't>(document: &'a Yaml<'t>, name: &str, path: &Path) -> &'a Yaml<'t> {
    field(document, "jobs")
        .and_then(|jobs| field(jobs, name))
        .unwrap_or_else(|| panic!("{} has no jobs.{name}", path.display()))
}

fn steps_of<'a, 't>(job: &'a Yaml<'t>, name: &str) -> &'a [Yaml<'t>] {
    field(job, "steps")
        .and_then(Yaml::as_sequence)
        .map(Vec::as_slice)
        .unwrap_or_else(|| panic!("jobs.{name} has no steps"))
}

fn run_of<'a>(step: &'a Yaml) -> &'a str {
    field(step, "run").and_then(Yaml::as_str).unwrap_or("")
}

/// A job's `needs:`, which GitHub accepts as one name or a list of them.
fn needs_of(job: &Yaml) -> Vec<String> {
    match field(job, "needs") {
        Some(needs) if needs.as_sequence().is_some() => needs
            .as_sequence()
            .into_iter()
            .flatten()
            .filter_map(|n| n.as_str().map(str::to_string))
            .collect(),
        Some(needs) => needs.as_str().map(str::to_string).into_iter().collect(),
        None => Vec::new(),
    }
}

/// Whether `step` is an `actions/<action>` step whose `with.name` is `artifact`.
fn is_artifact_step(step: &Yaml, action: &str, artifact: &str) -> bool {
    field(step, "uses")
        .and_then(Yaml::as_str)
        .is_some_and(|uses| uses.starts_with(&format!("actions/{action}@")))
        && field(step, "with")
            .and_then(|with| field(with, "name"))
            .and_then(Yaml::as_str)
            == Some(artifact)
}

/// Every step of `job` carries no non-gating key, and neither does the
/// job: the structure below is only the gate if all of it runs and all
/// of its failures count.
fn assert_unconditional(job: &Yaml, name: &str, workflow: &str) {
    assert!(
        !carries_a_non_gating_key(&keys_of(job)),
        "{workflow} jobs.{name} must not be conditional or allowed to fail"
    );
    assert_steps_unconditional(job, name, workflow);
}

/// A job that CALLS the shared workflow has no steps of its own, so the
/// step rule cannot be asked of it. What still applies is that the call is
/// not conditional and its failure is not discarded: a call that may not
/// run, or whose result nothing reads, gates nothing however sound the
/// workflow it names. The run-pipeline gate is stripped by
/// [`read_or_panic`] before this runs, which is what leaves the call
/// unconditional on every event but a held-back draft.
fn assert_call_unconditional(job: &Yaml, name: &str, workflow: &str) {
    assert!(
        !carries_a_non_gating_key(&keys_of(job)),
        "{workflow} jobs.{name} must not be conditional or allowed to fail"
    );
    assert!(
        field(job, "steps").is_none() && field(job, "runs-on").is_none(),
        "{workflow} jobs.{name} calls a shared workflow, so it must carry neither \
         `steps:` nor `runs-on:` of its own"
    );
}

/// A CALL that is one of the path-gated jobs: gating every event a code
/// change reaches, which is what [`assert_path_gated_job`] holds of a job
/// that writes its steps here.
///
/// The step rule has no steps to read, so it is the call itself that must
/// not be conditional beyond that: a call that may not run in the merge queue
/// gates nothing however sound the workflow it names.
fn assert_call_for_path_gated_job(job: &Yaml, name: &str, workflow: &str) {
    assert!(
        !keys_of(job).iter().any(|k| k == "continue-on-error"),
        "{workflow} jobs.{name} must not be allowed to fail"
    );
    assert_eq!(
        field(job, "if").and_then(Yaml::as_str),
        Some(FULL_CODE_CONDITION),
        "{workflow} jobs.{name} must run for every code change"
    );
    assert!(needs_of(job).iter().any(|n| n == "changes"));
    for event in ["pull_request", "merge_group", "workflow_dispatch"] {
        assert!(
            !carries_a_non_gating_key(&gating_keys_of(job, event)),
            "{workflow} jobs.{name} must gate {event}"
        );
    }
    assert!(
        field(job, "steps").is_none() && field(job, "runs-on").is_none(),
        "{workflow} jobs.{name} calls a shared workflow, so it must carry neither \
         `steps:` nor `runs-on:` of its own"
    );
}

/// The shape of one converted job's call, as [`assert_shared_call`] holds it.
///
/// A struct rather than a parameter list: eight bare arguments to one call
/// are eight chances to pass the runner's gate where a tier goes, and clippy
/// refuses them anyway.
struct CallShape<'a> {
    /// The caller's job name.
    name: &'a str,
    /// Which of the shared workflow's jobs it selects.
    job: &'a str,
    /// The caller's gate that picks the runner.
    gate: &'a str,
    /// The runner class that gate must ask for.
    class: &'a str,
    /// The caller's chore tasks, in order.
    tiers: &'a [&'a str],
    /// Whether the caller has a `fixtures` job whose artifact the others read.
    fixtures: bool,
    /// The caller's `guest-smoke-command`, when the job has one.
    smoke: Option<&'a str>,
    /// Whether this is one of the full-profile jobs.
    full: bool,
}

/// A job that CALLS the shared workflow, with every input this repository's
/// job needs asserted.
///
/// A MISSING REQUIRED INPUT IS A HARD FAILURE AT RUN TIME rather than a
/// skipped job, and an input left at another driver's default runs a tier or
/// downloads an artifact that nothing here produces. So each of them is named
/// here, one call at a time.
///
/// `full` is the shape of the job, not of the called workflow: a call that
/// is one of the path-gated jobs runs on every event that changes code, and
/// a call conditional on neither runs on every event at all.
fn assert_shared_call(document: &Yaml, shape: &CallShape) {
    let CallShape {
        name,
        job,
        gate,
        class,
        tiers,
        fixtures,
        smoke,
        full,
    } = *shape;
    let body = field(document, "jobs")
        .and_then(|jobs| field(jobs, name))
        .unwrap_or_else(|| panic!("ci.yml has no jobs.{name}"));
    if full {
        assert_call_for_path_gated_job(body, name, "ci.yml");
    } else {
        assert_call_unconditional(body, name, "ci.yml");
    }
    let call =
        call_of(body).unwrap_or_else(|| panic!("jobs.{name} must call the shared driver workflow"));
    assert_eq!(
        call.job, job,
        "jobs.{name} must select the shared workflow's `{job}` job"
    );
    assert_eq!(
        call.runner,
        format!("${{{{ needs.{gate}.outputs.runner }}}}"),
        "jobs.{name} must take its runner from {gate}: the gate stays here, because \
         ci-ok has to see its result"
    );
    assert_gate_picks(document, gate, class);
    let (shared, reference) = call
        .workflow
        .rsplit_once('@')
        .unwrap_or_else(|| panic!("jobs.{name}'s `uses:` names no ref: {}", call.workflow));
    assert_eq!(
        shared, "antimatter-studios/rust-fs-core/.github/workflows/driver-job.yml",
        "jobs.{name} must call the one shared driver workflow"
    );
    assert!(
        reference == "latest"
            || as_version(reference).is_some()
            || (reference.len() == 40 && reference.bytes().all(|b| b.is_ascii_hexdigit())),
        "jobs.{name} calls the shared workflow at {reference:?}. Name `latest`, a release \
         tag or a commit: a branch would change what CI runs without a commit in this \
         repository recording it, and rust-fs-core's own guard shows the commit form."
    );
    assert_eq!(
        call.tiers,
        tiers.iter().map(|t| (*t).to_string()).collect::<Vec<_>>(),
        "jobs.{name} must run exactly the tiers it ran before the call: {tiers:?}"
    );
    if fixtures {
        assert_ne!(
            call.fixtures.as_deref(),
            Some("false"),
            "jobs.{name} does not make its images where it reads them, so the call must \
             not say `fixtures: false`: that would skip the artifact its job reads"
        );
    } else {
        assert_eq!(
            call.fixtures.as_deref(),
            Some("false"),
            "jobs.{name} must name `fixtures: false`: this repository makes each image \
             in the job that reads it, so the shared workflow's download would fail on an \
             artifact nothing uploads, before the first tier"
        );
    }
    assert_eq!(
        call.guest_smoke_command,
        smoke.unwrap_or_default(),
        "jobs.{name} must name the caller's `guest-smoke-command` (or none): the \
         shared workflow runs its own `guest-smoke` tier when the call names none, and \
         this repository has no such chore task"
    );
}

/// The heavy jobs -- the tiers that need a tool, a fixture or a VM -- run
/// for any change that is not documentation alone, on EVERY event a ready
/// pull request included: the merge queue is too late to be the first run
/// that sees a defect.
fn assert_path_gated_job(job: &Yaml, name: &str, workflow: &str) {
    let keys = keys_of(job);
    assert!(
        !keys.iter().any(|k| k == "continue-on-error"),
        "{workflow} jobs.{name} must not be allowed to fail"
    );
    assert_eq!(
        field(job, "if").and_then(Yaml::as_str),
        Some(FULL_CODE_CONDITION),
        "{workflow} jobs.{name} must run for every code change"
    );
    assert!(needs_of(job).iter().any(|n| n == "changes"));
    for event in ["pull_request", "merge_group", "workflow_dispatch"] {
        assert!(
            !carries_a_non_gating_key(&gating_keys_of(job, event)),
            "{workflow} jobs.{name} must gate {event}"
        );
    }
    assert_steps_unconditional(job, name, workflow);
}

/// A gate job's single `pick` step asks for the given runner class.
fn assert_gate_picks(document: &Yaml, gate: &str, class: &str) {
    let job = field(document, "jobs")
        .and_then(|jobs| field(jobs, gate))
        .unwrap_or_else(|| panic!("ci.yml has no jobs.{gate}"));
    let picks = steps_of(job, gate).iter().map(run_of).collect::<Vec<_>>();
    assert_eq!(
        picks,
        vec![format!("runner-gate pick {class}")],
        "jobs.{gate} must run exactly `runner-gate pick {class}`"
    );
}

fn assert_steps_unconditional(job: &Yaml, name: &str, workflow: &str) {
    for (at, step) in steps_of(job, name).iter().enumerate() {
        let keys = keys_of(step);
        // A STEP THAT RUNS NO COMMAND CANNOT GATE, AND MAY BE
        // CONDITIONAL (#264).
        //
        // The rule is right about `run:` steps: a conditional command is
        // a command that may not run, and the gate is the commands. It
        // was wrong about the others. `actions/upload-artifact` has no
        // `run:` — it cannot pass, cannot mask a failure and cannot make
        // a red job green — and without `if: always()` GitHub skips it
        // whenever an earlier step failed, which is the only time it is
        // worth having. The blanket ban therefore made the quiet suite's
        // logs unkeepable on exactly the runs that need them.
        //
        // `continue-on-error:` is still refused everywhere: on a `uses:`
        // step it says an upload that failed does not matter, which is a
        // different claim and not one this workflow makes.
        let commands = !run_of(step).is_empty();
        // THE MEMORY REPORT IS THE ONE OTHER COMMAND THAT MUST RUN WHEN THE
        // OTHERS DID NOT (#855). It is not a test command and it gates
        // nothing: it reads the job's own peak after the tier it follows,
        // and a failed job is the reading worth having, which is why it
        // carries `if: always()`. The rest of the `run:` steps keep the
        // rule unchanged.
        let memory_report = run_of(step).contains("scripts/job-memory.sh report");
        let offending: Vec<&str> = keys
            .iter()
            .map(String::as_str)
            .filter(|k| match *k {
                // The one condition a command step may carry: the install of
                // what a hosted image has and a self-hosted one lacks. It
                // decides where the step runs, never whether the gate holds.
                "if" => {
                    commands
                        && !memory_report
                        && field(step, "if").and_then(Yaml::as_str)
                            != Some("runner.environment == 'self-hosted'")
                }
                "continue-on-error" => true,
                _ => false,
            })
            .collect();
        assert!(
            offending.is_empty(),
            "{workflow} jobs.{name} step {at} ({:?}) carries {offending:?}: a step that \
             runs a command must not be conditional or allowed to fail",
            field(step, "name")
                .and_then(Yaml::as_str)
                .unwrap_or(run_of(step))
        );
    }
}

/// Whether some step of `steps` runs `chore <task>`.
fn runs_chore(steps: &[Yaml], task: &str) -> bool {
    steps
        .iter()
        .any(|step| chore_invocations(run_of(step)).iter().any(|t| t == task))
}

/// THE PULL-REQUEST GATE'S SHAPE, now that every job runs chore tasks.
///
/// - `fixtures` builds the kernel-made images ONCE, in the
///   fs-linux-test-harness VM under KVM, on an x86_64 runner, and uploads
///   them. They are disk images, the same for every architecture.
/// - `test` runs on BOTH native architectures -- aarch64 matters on its
///   own: `c_char` is unsigned there, and Apple Silicon hosts link this crate
///   -- and downloads those images rather than building them, because
///   GitHub's arm64 runners have no KVM. So no step of it may start a VM.
/// - `unit` runs the tier that needs no tool and no fixture, which is
///   where the overflow handshake lives (the guard above), and `chore
///   lint`: clippy and rust-fs-core's ci-gate need no fixture and no VM,
///   so it runs here once per run rather than in every job.
/// - `ci-ok` is the one required check. It runs `if: always()` and must
///   need EVERY other job: a job it does not wait on can fail, or be
///   skipped, under a green required check. The set is computed from the
///   parsed jobs, so adding a job and forgetting ci-ok fails here.
///
/// And the tasks those jobs run must still be what they say:
/// `chore test` is unit, the tool and fixture checks, the whole suite in
/// release, and the script tests; `chore lint` is clippy with warnings
/// denied, and rust-fs-core's ci-gate (`bash ../rust-fs-core/scripts/ci-gate.sh`),
/// which holds `.github-guard`.
/// A pull request gets CI whatever it is based on (#132).
#[test]
fn ci_runs_on_a_pull_request_against_any_base() {
    let path = workflow_path("ci.yml");
    let text = read_or_panic(&path);
    let document = load_document(&text, &path);
    let filter = pull_request_branch_filter(&document);
    assert!(
        filter.is_empty(),
        "ci.yml runs on pull requests only against {filter:?}. A pull request based on \
         anything else — a stacked one, which this repository uses routinely — runs no \
         CI at all, and still collects its review-bot ticks, so it reads as verified."
    );
}

#[test]
fn the_pr_gate_builds_fixtures_once_in_the_harness_vm_and_tests_both_architectures_through_chore() {
    let path = workflow_path("ci.yml");
    let text = read_or_panic(&path);
    let document = load_document(&text, &path);

    // jobs.test — x86_64, where GitHub gives us KVM, so the oracles and
    // the kernel tests can run at all.
    let test = job(&document, "test", &path);
    assert_path_gated_job(test, "test", "ci.yml");
    // The runner comes from the job's gate, which must ask for x86_64 with KVM.
    assert_eq!(
        field(test, "runs-on").and_then(Yaml::as_str),
        Some("${{ needs.test-gate.outputs.runner }}"),
        "jobs.test must take its runner from test-gate"
    );
    assert_gate_picks(&document, "test-gate", "linux-x64-kvm");
    // NO `fixtures` JOB, AND THAT IS THIS REPOSITORY'S SHAPE RATHER THAN AN
    // OMISSION. The sibling drivers generate a matrix of images with their
    // mkfs before the suite runs, so their test job depends on that
    // artifact. Here the only committed fixture is
    // test-disks/squashfs-basic.sqfs, and every other image is built by the
    // test that reads it, inside the guest, from a tree it staged itself.
    //
    // Asserted rather than left silent, so that adding a `needs: fixtures`
    // to copy a sibling fails here and has to be justified: a dependency on
    // a job that produces nothing is a dependency that only slows the gate.
    assert!(
        needs_of(test)
            .iter()
            .all(|n| n == "run-pipeline" || n == "changes" || n == "test-gate"),
        "jobs.test needs {:?}, but this repository generates no fixtures: the one \
         committed image is test-disks/squashfs-basic.sqfs and the rest are built \
         in the guest by the tests that read them",
        needs_of(test)
    );
    let steps = steps_of(test, "test");
    for task in ["tools", "test"] {
        assert!(
            runs_chore(steps, task),
            "jobs.test does not run `chore {task}`"
        );
    }
    assert!(
        steps
            .iter()
            .any(|step| run_of(step).contains("ci-setup-linux.sh")),
        "jobs.test must set the VM host up with the harness's ci-setup-linux.sh: every \
         oracle tool call and every kernel mount happens in that VM"
    );
    // AND IT DOWNLOADS NO `fixtures` ARTIFACT, for the same reason it needs
    // no `fixtures` job: nothing here produces one. The inverse is asserted
    // so that a step copied from a sibling fails rather than silently
    // waiting on an artifact that will never be uploaded.
    assert!(
        !steps
            .iter()
            .any(|step| is_artifact_step(step, "download-artifact", "fixtures")),
        "jobs.test downloads a `fixtures` artifact, but no job in this repository \
         uploads one: the images are built in the guest by the tests that read them"
    );
    // NOTHING INSTALLS THE ORACLE TOOLS ON THE RUNNER, and the job proves
    // it rather than claiming it.
    assert!(
        steps
            .iter()
            .all(|step| !run_of(step).contains("squashfs-tools")),
        "jobs.test must not install squashfs-tools on the runner: the tools live in the VM"
    );
    // SPLIT ON PURPOSE, like every other tool name in this file: written
    // whole it would be a literal oracle-tool name inside a test source,
    // which tests/test_contract.rs scans for and would report as a test
    // reaching for a tool on the host.
    let checker = ["unsquash", "fs"].concat();
    assert!(
        steps
            .iter()
            .any(|step| run_of(step).contains(&checker) && run_of(step).contains("::error::")),
        "jobs.test must make any oracle tool on the runner UNUSABLE before the tests \
         run, so that a green run is evidence every call went to the guest rather than \
         a claim that it did"
    );

    // jobs.test-arm64 — the architecture the driver ships on, on a runner
    // with no KVM: the tiers that need no VM.
    //
    // NOT A CALL, and `fixtures: false` is not the reason (see ci.yml):
    // the shared `test-arm64` shape is the shared `test` job, whose refs
    // check fails a call whose `core-ref`/`harness-ref` are not refs of the
    // sibling checkout, and `chore siblings` keeps none.
    let arm = job(&document, "test-arm64", &path);
    assert_path_gated_job(arm, "test-arm64", "ci.yml");
    assert_eq!(
        field(arm, "runs-on").and_then(Yaml::as_str),
        Some("${{ needs.test-arm64-gate.outputs.runner }}"),
        "jobs.test-arm64 must take its runner from test-arm64-gate"
    );
    assert_gate_picks(&document, "test-arm64-gate", "linux-arm64");
    let arm_steps = steps_of(arm, "test-arm64");
    // NOT `chore lint`: clippy is not architecture-specific only by
    // accident, and the run it protects is the unit job's, above.
    for task in ["test:unit", "test:images"] {
        assert!(
            runs_chore(arm_steps, task),
            "jobs.test-arm64 does not run `chore {task}`"
        );
    }
    for step in arm_steps {
        let run = run_of(step);
        assert!(
            !run.contains("qemu-system-") && !run.contains("ci-setup-linux.sh"),
            "GitHub's arm64 runners have no KVM, so jobs.test-arm64 must not start a VM: \
             {run:?}"
        );
    }

    // jobs.guest-smoke — ONE CALL with `guest-smoke-command`: the guest
    // boots, and this repository's guest tooling answers. The whole suite
    // built and run INSIDE the guest is NOT in CI: `chore test:vm` runs every
    // test the jobs above run, so it repeated them, and a macOS developer
    // runs it themselves. What CI keeps is the thin check that the in-guest
    // path itself still works.
    //
    // guest-suite.yml held that whole in-guest suite weekly; it is gone, and
    // asserted gone, because a workflow that leaves CI silently is a workflow
    // that comes back as a second copy of the suite.
    assert!(
        field(&document, "jobs")
            .and_then(|jobs| field(jobs, "suite-in-vm"))
            .is_none(),
        "jobs.suite-in-vm is not a job in ci.yml: the in-guest suite runs no test \
         the jobs above do not"
    );
    assert!(
        !workflow_path("guest-suite.yml").exists(),
        "guest-suite.yml is gone: the whole suite in the guest is a macOS \
         developer's own run (`chore test:vm`), and jobs.guest-smoke is what CI \
         keeps of the in-guest path"
    );
    // `scripts/guest-smoke.sh` is a command no chore task names, so the call
    // must name it: with none, the shared workflow runs `chore guest-smoke`,
    // a task chores.yml does not have. The script writes its own
    // tmp/logs/guest-smoke.log and prints one verdict, so it is not wrapped
    // in a second budget.
    assert_shared_call(
        &document,
        &CallShape {
            name: "guest-smoke",
            job: "guest-smoke",
            gate: "guest-smoke-gate",
            class: "linux-x64-kvm",
            tiers: &["guest-smoke"],
            fixtures: true,
            smoke: Some("bash scripts/guest-smoke.sh"),
            full: true,
        },
    );
    // THE CALLED WORKFLOW CANNOT SEE A CALLER'S `env:`. GitHub gives a
    // called workflow its own `env:` and none of the caller's, so the
    // harness profile that sizes the guest is this file's
    // `FLTH_RESOURCE_PROFILE` for the jobs here and the harness's own
    // default inside the call. That default is `low` on GitHub Actions
    // (the harness's scripts/lib/common.sh picks it from `GITHUB_ACTIONS`),
    // which is what this file states, so the guest the call boots is the
    // guest this job booted. Set this to anything else for the jobs that
    // stay, and the call's guest would silently be a different size.
    assert_eq!(
        field(&document, "env")
            .and_then(|env| field(env, "FLTH_RESOURCE_PROFILE"))
            .and_then(Yaml::as_str),
        Some("low"),
        "ci.yml's `FLTH_RESOURCE_PROFILE` must stay `low`: rust-fs-core's \
         driver-job.yml runs a called job with its own env and none of the caller's, \
         and the harness's default on GitHub Actions is `low`, which is the same guest"
    );

    // THERE IS NO jobs.fixtures, AND THAT IS ASSERTED RATHER THAN ASSUMED.
    //
    // The sibling drivers build a matrix of images with their mkfs in a
    // dedicated job and pass it on as an artifact. This crate's only
    // committed image is test-disks/squashfs-basic.sqfs; every other image
    // is built inside the guest by the test that reads it, from a tree that
    // test staged itself.
    //
    // Checked in the negative because the failure it prevents is a job
    // copied across from a sibling: one that runs `chore fixtures` — a task
    // that does not exist here — or uploads an artifact nothing downloads,
    // and costs a VM boot per run to produce nothing.
    assert!(
        field(&document, "jobs")
            .and_then(|jobs| field(jobs, "fixtures"))
            .is_none(),
        "ci.yml has a jobs.fixtures, but this repository generates no fixtures and has \
         no `chore fixtures` task: the images are built in the guest by the tests that \
         read them"
    );

    // jobs.unit -- ONE CALL to rust-fs-core's shared driver workflow. The
    // job has no steps of its own; what it runs is the `tiers:` it names,
    // resolved in chores.yml like a step's `chore <task>` would be. The
    // guards above (the overflow handshake) and below (the aggregate) read
    // the call, not a copy of the job.
    //
    // The three tiers are the ones this job always ran: the debug suite
    // (whose EXPECT_OVERFLOW_CHECKS handshake holds the overflow gate),
    // `chore lint` (fmt, clippy and core's ci-gate) and the shell tests.
    // `test:unit` is the shared workflow's own default, and naming all three
    // keeps them in one job, which is the one place every event runs them
    // on x86_64.
    assert_shared_call(
        &document,
        &CallShape {
            name: "unit",
            job: "unit",
            gate: "unit-gate",
            class: "linux-x64",
            tiers: &["test:unit", "lint", "test:scripts"],
            fixtures: true,
            smoke: None,
            full: false,
        },
    );

    // jobs.semver -- ONE CALL with `job: semver`: `chore check:semver` on
    // the toolchain rust-toolchain.toml pins, refusing a break the version in
    // Cargo.toml does not declare. The call names no tiers, so the shared
    // shape's own `check:semver` default runs, and nothing here downloads a
    // fixture, installs a tool or starts a VM.
    assert_shared_call(
        &document,
        &CallShape {
            name: "semver",
            job: "semver",
            gate: "semver-gate",
            class: "linux-x64",
            tiers: &["check:semver"],
            fixtures: true,
            smoke: None,
            full: false,
        },
    );

    // jobs.ci-ok
    let ci_ok = job(&document, "ci-ok", &path);
    assert_eq!(
        field(ci_ok, "if").and_then(Yaml::as_str),
        Some("always()"),
        "jobs.ci-ok must run `if: always()`, or a failed job skips it and a skipped \
         required check can read as passing"
    );
    let mut others: Vec<String> = field(&document, "jobs")
        .map(keys_of)
        .unwrap_or_default()
        .into_iter()
        .filter(|name| name != "ci-ok")
        .collect();
    let mut needed = needs_of(ci_ok);
    others.sort();
    needed.sort();
    assert_eq!(
        needed, others,
        "jobs.ci-ok must need exactly every other job in ci.yml: a job it does not wait \
         on can fail under a green required check"
    );

    // chores.yml
    let chores_path = manifest_dir().join("chores.yml");
    let tasks = parse_chores(&read_or_panic(&chores_path));
    let task = |name: &str| {
        tasks
            .get(name)
            .unwrap_or_else(|| panic!("chores.yml has no `{name}` task"))
    };
    // `test` chooses between the native run and the in-guest one; the
    // native side is what the gate on a Linux runner executes.
    let dispatcher = task("test");
    assert!(
        !carries_any(&dispatcher.keys, &NON_GATING_TASK_KEYS),
        "chores.yml `test` must never be skipped as up to date or allowed to fail"
    );
    assert!(
        dispatcher.cmds.iter().any(|cmd| matches!(
            cmd,
            ChoreCmd::Shell { command, .. } if command.contains("test:vm")
        )),
        "chores.yml `test` must fall to `test:vm` on a host that is not Linux, so the \
         Linux tests always run on Linux"
    );
    let test_task = task("test:native");
    assert!(
        !carries_any(&test_task.keys, &NON_GATING_TASK_KEYS),
        "chores.yml `test` must never be skipped as up to date or allowed to fail"
    );
    let commands: Vec<&str> = test_task
        .cmds
        .iter()
        .filter_map(|cmd| match cmd {
            ChoreCmd::Shell { keys, command } if !carries_any(keys, &NON_GATING_CMD_KEYS) => {
                Some(command.as_str())
            }
            _ => None,
        })
        .collect();
    let subtasks: Vec<&str> = test_task
        .cmds
        .iter()
        .filter_map(|cmd| match cmd {
            ChoreCmd::Task { keys, name } if !carries_any(keys, &NON_GATING_CMD_KEYS) => {
                Some(name.as_str())
            }
            _ => None,
        })
        .collect();
    for subtask in [
        "test:unit",
        "test:images",
        "test:oracle",
        "test:kernel",
        "test:scripts",
    ] {
        assert!(
            subtasks.contains(&subtask),
            "chores.yml `test:native` must run `task: {subtask}`; it runs {subtasks:?}"
        );
    }
    // ONE PRE-FLIGHT CHECK, NOT TWO. The sibling drivers also require
    // `build-fixtures.sh --check` here, so that a missing generated image
    // fails once rather than in every test that opens one. This crate
    // generates none — see the note about jobs.fixtures above — so the only
    // thing to check before the tiers run is the host's own tools.
    let check = "scripts/tools.sh --check";
    assert!(
        commands.iter().any(|c| c.trim() == check),
        "chores.yml `test:native` must run `{check}` first, so a missing tool fails \
         once, naming the task that provides it; it runs {commands:?}"
    );
    // THE RELEASE PASS RUNS THE REST, AND `rest` IS WHAT MAKES IT THE
    // REST. The images, oracle and kernel tiers already ran above in
    // test-opt from the same executable, so `all` ran every one of them
    // again and proved nothing new. `rest` is the unit selection in that
    // profile: the one part of the suite whose own tier is the debug
    // build. A bare `cargo test` would also select the GSI suite, whose
    // ~2 GiB fixture no machine here can be expected to have.
    assert!(
        commands.iter().any(|c| {
            let as_cargo = c.replace(TEST_WRAPPER, "cargo test");
            as_cargo.contains("cargo test")
                && as_cargo.contains("--profile test-opt")
                && as_cargo.contains("test-targets.sh rest")
        }),
        "chores.yml `test:native` must run the rest in the test-opt profile, \
         selected with `scripts/test-targets.sh rest`; it runs {commands:?}"
    );
    assert!(
        task("lint").cmds.iter().any(|cmd| matches!(
            cmd,
            ChoreCmd::Shell { keys, command }
                if !carries_any(keys, &NON_GATING_CMD_KEYS)
                    && command.trim()
                        == "cargo clippy --locked --all-targets --features cli,ffi -- -D warnings"
        )),
        "chores.yml `lint` must run `cargo clippy --locked --all-targets --features cli,ffi -- -D \
         warnings`: without the feature the command-line tools are not linted at all"
    );
    // THE AGGREGATE GATE'S OTHER HALF RUNS HERE OR NOWHERE. This test holds
    // ci-ok's `needs:` above; core's ci-gate is the only thing that
    // also holds `.github-guard` to requiring `ci-ok` alone. CI calls no
    // chore task but `lint` that could carry it, and the harness migration
    // (#118) dropped the workflow step that used to run it, so for a while
    // `.github-guard` could drop `ci-ok` and every job here stayed green.
    assert!(
        !carries_any(&task("lint").keys, &NON_GATING_TASK_KEYS),
        "chores.yml `lint` must never be skipped as up to date or allowed to fail"
    );
    assert!(
        task("lint").cmds.iter().any(|cmd| matches!(
            cmd,
            ChoreCmd::Shell { keys, command }
                if !carries_any(keys, &NON_GATING_CMD_KEYS)
                    && command.trim() == "bash scripts/check-ready-ci-gate.sh"
        )),
        "chores.yml `lint` must run `bash scripts/check-ready-ci-gate.sh` (rust-fs-core's ci-gate on the ready workflow): it is the only check that \
         `.github-guard` requires `ci-ok` and nothing else, and CI runs it through `lint` \
         or not at all"
    );
}

/// THE RELEASE RE-TESTS BY CALLING THE BRANCH GATE.
///
/// What stood in `release.yml` was a copy of the gate: the package install,
/// the chore install, the toolchain, the cache, the VM host setup, `chore
/// siblings`, `chore tools`, `chore lint`, `chore test` and the tier logs.
/// Two copies of one gate drift, and this was the copy nobody ran on an
/// ordinary change -- a tag is the first time it runs, which is the worst
/// time to find out it differs.
///
/// On a tag the tree has already passed `ci.yml` on main, so `gate` calls it
/// at the tag's commit and the re-test is the one definition. The tag check
/// stays, as its own small job, because a tag that disagrees with the
/// manifest would publish a version nobody asked for. Nothing ships -- the
/// crates.io upload, the command-line tarballs -- unless the gate passed.
///
/// A TAG STARTS `ci.yml` ONCE, and that run is the call: `ci.yml` carries
/// `workflow_call:` and no `push: tags:`, so no second run of the same jobs
/// starts on the same commit, under a run nothing reads.
///
/// None of the scripts the harness replaced may come back: the native sudo
/// generator, the in-repo VM builder and e2fsck runner, and the in-repo VM
/// wrapper are deleted, and a step naming one fails on a tag, after the
/// version is committed to.
#[test]
fn the_release_gate_calls_ci_yml_instead_of_a_copy_of_it() {
    let path = workflow_path("release.yml");
    let text = read_or_panic(&path);
    let document = load_document(&text, &path);

    let gate = job(&document, "gate", &path);
    assert_eq!(
        field(gate, "uses").and_then(Yaml::as_str),
        Some("./.github/workflows/ci.yml"),
        "release jobs.gate must call ci.yml: the tag's tree has already been \
         through it on main, and a second copy of the gate is a second \
         definition of it"
    );
    assert!(
        field(gate, "steps").is_none(),
        "release jobs.gate has steps of its own: a job that calls a workflow \
         runs none"
    );
    assert!(
        needs_of(gate).iter().any(|n| n == "verify-tag"),
        "release jobs.gate must need jobs.verify-tag: a tag that disagrees \
         with the manifest stops before the re-test, not after it"
    );

    // A JOB THAT CANNOT BE CALLED IS A TAG-ONLY SYNTAX ERROR. Without
    // `workflow_call:` the call above fails on the first tag pushed, and a
    // tag is the first place this workflow runs.
    let ci_path = workflow_path("ci.yml");
    let ci_text = read_or_panic(&ci_path);
    let ci = load_document(&ci_text, &ci_path);
    assert!(
        parse_workflow(&ci_text)
            .triggers
            .iter()
            .any(|t| t == "workflow_call"),
        "ci.yml does not declare `workflow_call:`, so release.yml cannot call it"
    );

    // AND A TAG DOES NOT TRIGGER IT TWICE. A `push: tags:` trigger here
    // would start the same jobs a second time, on the same commit, beside
    // the release's call.
    let on = field(&ci, "on").unwrap_or_else(|| panic!("ci.yml has no `on:` block"));
    assert!(
        field(on, "push")
            .and_then(|push| field(push, "tags"))
            .is_none(),
        "ci.yml triggers on tags itself, so a tag runs the whole gate twice: \
         release.yml's call is the tag's run of this workflow"
    );

    // THE TAG CHECK STAYS, and it is a step rather than prose.
    let verify = job(&document, "verify-tag", &path);
    assert!(
        steps_of(verify, "verify-tag")
            .iter()
            .any(|step| run_of(step).contains("does not match Cargo.toml version")),
        "release jobs.verify-tag no longer compares the tag with the manifest"
    );

    // NOTHING ELSE RE-TESTS, and nothing else sets a guest up. A step
    // outside `gate` is the copy coming back.
    let jobs = field(&document, "jobs")
        .and_then(Yaml::as_mapping)
        .unwrap_or_else(|| panic!("{} has no jobs", path.display()));
    for (name, body) in jobs.iter() {
        let name = name.as_str().unwrap_or("?");
        for step in field(body, "steps")
            .and_then(Yaml::as_sequence)
            .into_iter()
            .flatten()
        {
            let run = run_of(step);
            if name == "gate" {
                continue;
            }
            assert!(
                !chore_invocations(run)
                    .iter()
                    .any(|t| t == "test" || t == "fixtures"),
                "release jobs.{name} runs `chore test` or `chore fixtures`: \
                 the re-test is jobs.gate's call to ci.yml: {run:?}"
            );
            assert!(
                !run.contains("ci-setup-linux.sh"),
                "release jobs.{name} sets the harness guest up itself, which \
                 only the called gate does now: {run:?}"
            );
            // None of what the harness replaced may come back: the
            // 60-line squashfs-tools source build that stood in this
            // workflow and in ci.yml, and the `--ignored` opt-in that
            // was how the oracles were selected before they became a
            // tier of their own.
            for deleted in [
                "squashfs-tools-1.9.1",
                "--enable-fuse",
                "-- --ignored",
                "scripts/vm.sh",
            ] {
                assert!(
                    !run.contains(deleted),
                    "release.yml jobs.{name} runs `{deleted}`, which is deleted: {run:?}"
                );
            }
        }
    }

    // And the chore install went with the copy: the called gate installs
    // chore for the run, with the env ci.yml declares.
    assert!(
        !text.contains("Install chore"),
        "release.yml installs chore of its own again: `gate` calls ci.yml, \
         which installs it for the run"
    );

    // Every job that waits on the re-test waits on it under its new name --
    // the crates.io upload, the runner gate it picks from, and the call to
    // core's release-cli workflow that packages the command-line tarballs.
    for shipping in ["publish", "publish-gate", "cli"] {
        assert!(
            needs_of(job(&document, shipping, &path))
                .iter()
                .any(|n| n == "gate"),
            "release jobs.{shipping} must need jobs.gate: nothing ships untested"
        );
    }
}

/// THE DISTINCTION THIS REPOSITORY NEEDS THAT A PORTED COPY WOULD MISS.
///
/// A workflow carrying a checking debug run under a name other than
/// `ci.yml` -- `release.yml`, in this repository's own case -- must not
/// satisfy the guard. `release.yml` used to carry one: its `chore test`
/// ran `task: test:unit`, handshake and all, unconditionally. That is
/// exactly the near miss worth pinning, because it does not make
/// `ci.yml`'s own absence of one acceptable: `release.yml` triggers on a
/// version tag, too late to gate a merge. Its `gate` job calls `ci.yml`
/// now, so the copy is gone and the near miss is a synthetic shape here
/// rather than the workflow itself.
#[test]
fn a_checking_debug_run_that_is_not_in_ci_yml_does_not_satisfy_this_guard() {
    let release_yml_shape = "\
jobs:
  release:
    steps:
      - run: EXPECT_OVERFLOW_CHECKS=1 cargo test --locked --all-targets
";
    // This function only ever reads ci.yml in the real guard above; this
    // test pins that the PARSER itself would still count such a line if
    // handed the wrong file, so the guard's safety is coming from WHICH
    // FILE it opens -- a fact worth being explicit about, since a future
    // edit that widened the scan to every workflow would silently stop
    // catching this repository's actual defect.
    assert_eq!(
        checking_debug_runs(release_yml_shape),
        vec!["- run: EXPECT_OVERFLOW_CHECKS=1 cargo test --locked --all-targets".to_string()],
        "the parser itself would count this line -- the guard's correctness \
         depends on scanning ci.yml and ci.yml alone, not on the parser \
         refusing this shape"
    );

    // And release.yml's actual shape: the same run, one `chore test` away,
    // in a workflow that triggers on a tag. The resolver finds the run --
    // so the chore indirection is not what refuses it -- and the gating
    // walk refuses it for the trigger alone.
    let release_yml_via_chore = "\
on:
  push:
    tags: ['v*.*.*']
jobs:
  test:
    steps:
      - run: chore test
";
    let chores = "\
tasks:
  test:
    cmds:
      - task: test:unit
      - scripts/test.sh --locked --release
  test:unit:
    cmds:
      - 'EXPECT_OVERFLOW_CHECKS=1 scripts/test.sh --locked --lib'
";
    let tasks = parse_chores(chores);
    assert_eq!(
        chore_checking_debug_runs(&tasks, "test", &mut Vec::new()).len(),
        1,
        "the resolver itself would find the run behind `chore test`"
    );
    assert!(
        gating_checking_debug_runs_via_chore(release_yml_via_chore, chores).is_empty(),
        "a workflow that runs on a tag gates no merge, however its task resolves"
    );
    assert_eq!(
        gating_checking_debug_runs_via_chore(
            &release_yml_via_chore.replace("  push:\n    tags: ['v*.*.*']\n", "  pull_request:\n"),
            chores
        )
        .len(),
        1,
        "control: the same steps on pull_request do gate"
    );
}

/// Whether the step's result is READ, which the line-based parser
/// above cannot see. Six conditions, each with its own test, plus a
/// control asserting the unmodified shape IS counted so the others
/// cannot pass for the wrong reason.
mod gating {
    use super::gating_checking_debug_runs as gating;

    /// The shape that does gate. Every test below is this with one
    /// thing changed, so a failure here means the fixture is wrong
    /// rather than the property.
    const GATING: &str = "\
on:
  pull_request:
    branches: [main]
jobs:
  test:
    steps:
      - run: EXPECT_OVERFLOW_CHECKS=1 cargo test --locked --lib
";

    const STEP: &str = "      - run: EXPECT_OVERFLOW_CHECKS=1 cargo test --locked --lib\n";

    /// THE MESSAGE NAMES THE CAUSE (#155). A workflow that stopped
    /// triggering on pull requests is reported as that, with the triggers
    /// it has, and not as a missing debug step. The control is the gating
    /// shape, which has nothing to explain.
    #[test]
    fn a_workflow_off_pull_requests_is_reported_by_its_trigger() {
        assert_eq!(super::not_a_pull_request_gate(GATING), None, "control");
        for (trigger, names_target) in [
            ("pull_request_target", true),
            ("pull_request_review", false),
            ("push", false),
        ] {
            let yaml = GATING.replace("  pull_request:\n", &format!("  {trigger}:\n"));
            assert_ne!(yaml, GATING, "the mutation must actually apply");
            let why = super::not_a_pull_request_gate(&yaml)
                .unwrap_or_else(|| panic!("{trigger}: no reason given"));
            assert!(
                why.contains(&format!("{trigger:?}")) && why.contains("`on:` block"),
                "{trigger}: the message must name the trigger found and the on: block: {why}"
            );
            assert_eq!(
                why.contains("refused on purpose"),
                names_target,
                "{trigger}: only pull_request_target gets the refusal explained: {why}"
            );
        }
    }

    #[test]
    fn the_control_shape_gates() {
        assert_eq!(
            gating(GATING).len(),
            1,
            "the control must be counted, or every test below passes for the wrong reason"
        );
    }

    #[test]
    fn a_step_carrying_if_does_not_gate() {
        for condition in [
            "if: false",
            "if: ${{ false }}",
            "if: github.event_name == 'push'",
            "if: ${{ env.SOMETHING == 'yes' }}",
        ] {
            let yaml = GATING.replace(STEP, &format!("{STEP}        {condition}\n"));
            assert_ne!(yaml, GATING, "the mutation must actually apply");
            assert!(
                gating(&yaml).is_empty(),
                "a step carrying `{condition}` may or may not run, so it cannot be what \
                 makes the gate able to see an overflow. Rejected on the key's presence \
                 rather than by evaluating it -- the spellings are open-ended."
            );
        }
    }

    #[test]
    fn a_step_carrying_continue_on_error_does_not_gate() {
        let yaml = GATING.replace(STEP, &format!("{STEP}        continue-on-error: true\n"));
        assert_ne!(yaml, GATING, "the mutation must actually apply");
        assert!(
            gating(&yaml).is_empty(),
            "the step runs and its failure is discarded, which is this project's own \
             named defect: a step that runs and whose result nothing reads"
        );
    }

    #[test]
    fn a_job_carrying_if_does_not_gate() {
        let yaml = GATING.replace("  test:\n", "  test:\n    if: false\n");
        assert_ne!(yaml, GATING, "the mutation must actually apply");
        assert!(
            gating(&yaml).is_empty(),
            "the same reasoning one level up: a job that may not run cannot gate"
        );
    }

    #[test]
    fn a_job_carrying_continue_on_error_does_not_gate() {
        let yaml = GATING.replace("  test:\n", "  test:\n    continue-on-error: true\n");
        assert_ne!(yaml, GATING, "the mutation must actually apply");
        assert!(
            gating(&yaml).is_empty(),
            "a job whose failure is discarded cannot gate, however sound its steps"
        );
    }

    /// The assumption the `ci.yml`-only scope rests on, which is a
    /// fact about the file rather than a given.
    #[test]
    fn a_workflow_that_no_longer_runs_on_pull_request_does_not_gate() {
        let yaml = GATING.replace(
            "  pull_request:\n    branches: [main]\n",
            "  push:\n    branches: [main]\n",
        );
        assert_ne!(yaml, GATING, "the mutation must actually apply");
        assert!(
            gating(&yaml).is_empty(),
            "scoping the scan to ci.yml assumes ci.yml is what runs on a pull request; \
             if its triggers stop including pull_request, the step gates nothing no \
             matter how it looks"
        );
    }

    /// `pull_request_target` ALONE IS NOT A PULL-REQUEST GATE, and
    /// `runs_on_pull_request` does not count it: it compares each
    /// parsed trigger name against `pull_request` and nothing else.
    ///
    /// Such a workflow runs in the base repository's context and checks
    /// out the base ref by default, so it may never build the
    /// contributor's code (#149). Replacing `pull_request:` with
    /// `pull_request_target:` is a defeat of the gate, and this test is
    /// what kills that mutation.
    #[test]
    fn a_pull_request_target_trigger_alone_does_not_gate() {
        let yaml = GATING.replace("  pull_request:\n", "  pull_request_target:\n");
        assert_ne!(yaml, GATING, "the mutation must actually apply");
        assert!(
            gating(&yaml).is_empty(),
            "pull_request_target runs against the BASE repository with a write token and \
             the repository's secrets, and checks out the base ref by default, so a \
             workflow triggered only that way may never build the contributor's code. \
             It is not proof that the merge is gated. See rust-fs-ext4#149."
        );
    }

    /// THE CONTROL THAT STOPS THE REFUSAL OVER-CORRECTING.
    ///
    /// Carrying both triggers is the ordinary way to reach secrets
    /// without giving up the gate, and such a workflow IS gated -- by
    /// its `pull_request:` key, which the refusal above must not
    /// disturb. Without this test, narrowing the comparison to
    /// `t == "pull_request" && !any(t == "pull_request_target")` would
    /// pass every other assertion in this file while refusing a
    /// perfectly gated workflow. Contributed by the branch this change
    /// supersedes; it is the arm that branch added and the reason to
    /// keep it whatever the parser looks like.
    #[test]
    fn a_workflow_carrying_both_triggers_still_gates() {
        let yaml = GATING.replace(
            "  pull_request:\n",
            "  pull_request:\n  pull_request_target:\n",
        );
        assert_ne!(yaml, GATING, "the mutation must actually apply");
        assert_eq!(
            gating(&yaml).len(),
            1,
            "the workflow still triggers on pull_request, so it still gates; refusing it \
             would be the over-correction"
        );
    }

    /// A `#` inside a quoted shell value is content, not a comment.
    ///
    /// This is what `without_comment` defended, and it is the reason
    /// that helper existed: a hand-rolled scanner has to decide where
    /// a comment starts, and its own doc conceded the rule was "crude
    /// next to real YAML". The parser decides it by the grammar --
    /// inside a quoted scalar a `#` is simply a character -- so the
    /// property is asserted here rather than left to a heuristic.
    #[test]
    fn a_hash_inside_a_quoted_value_is_content_not_a_comment() {
        let yaml = GATING.replace(
            "      - run: EXPECT_OVERFLOW_CHECKS=1 cargo test --locked --lib\n",
            "      - run: echo '#1'; EXPECT_OVERFLOW_CHECKS=1 cargo test --locked --lib\n",
        );
        assert_ne!(yaml, GATING, "the mutation must actually apply");
        assert_eq!(
            gating(&yaml).len(),
            1,
            "the `#` is inside a quoted shell string, so the command after it is still \
             the command; treating it as a comment would refuse a correct workflow"
        );
    }

    /// A workflow the parser cannot read is a failure, never a pass.
    ///
    /// The direction matters: swallowing the error and returning an
    /// empty structure would report "no debug run gates this", which is
    /// also a failure and therefore safe -- but returning early with a
    /// pass would be the blindness this module exists to refuse.
    #[test]
    #[should_panic(expected = "not valid YAML")]
    fn a_workflow_that_does_not_parse_is_a_failure() {
        super::parse_workflow("jobs:\n  test:\n   - broken: [unclosed\n");
    }

    /// THE OTHER DIRECTION, which is the one that costs something.
    ///
    /// A step's `env:` mapping says nothing about whether its result
    /// is read, so it must NOT disqualify the step. Over-strictness
    /// here would be self-defeating: the handshake this guard looks
    /// for is itself an environment variable, and a maintainer moving
    /// it into a mapping would turn the guard red on a workflow that
    /// gates perfectly well. Pinned so a later tightening of the
    /// non-gating key list cannot quietly swallow it.
    #[test]
    fn a_step_carrying_an_env_mapping_still_gates() {
        let yaml = GATING.replace(
            STEP,
            "      - env:\n          CARGO_TERM_COLOR: always\n        run: EXPECT_OVERFLOW_CHECKS=1 cargo test --locked --lib\n",
        );
        assert_ne!(yaml, GATING, "the mutation must actually apply");
        assert_eq!(
            gating(&yaml).len(),
            1,
            "an `env:` mapping is not a condition and does not discard a result, so the \
             step still gates. Rejecting it would be over-strict in the one direction \
             that breaks a working workflow."
        );
    }

    /// A TRAILING COMMENT ON THE JOB LINE MUST NOT LOSE THE JOB.
    ///
    /// The job header is recognised by its line ending in a colon, and
    /// `  test:  # the gate` does not -- so the job's steps were never
    /// collected and the guard reported that nothing gates. Loud
    /// rather than silent, but wrong, and on a workflow that gates
    /// perfectly well. The over-strict direction is the safe one for a
    /// CONDITION; it is not safe for a comment.
    #[test]
    fn a_job_line_with_a_trailing_comment_still_gates() {
        let yaml = GATING.replace("  test:\n", "  test:  # the pull-request gate\n");
        assert_ne!(yaml, GATING, "the mutation must actually apply");
        assert_eq!(
            gating(&yaml).len(),
            1,
            "a comment after the job's name says nothing about whether its result is read"
        );
    }

    /// A COMMENT IS NOT A TRIGGER. The substring search this replaced
    /// answered `true` for the comment that says the trigger was
    /// switched off, which is the most likely place the word appears
    /// on a workflow that no longer gates.
    #[test]
    fn a_commented_out_pull_request_trigger_does_not_gate() {
        for spelling in [
            "  push:\n    branches: [main]\n  # pull_request disabled for now\n",
            "  push:\n    branches: [main]\n    # was: pull_request\n",
            "  push: # replaces pull_request\n    branches: [main]\n",
        ] {
            let yaml = GATING.replace("  pull_request:\n    branches: [main]\n", spelling);
            assert_ne!(yaml, GATING, "the mutation must actually apply");
            assert!(
                yaml.contains("pull_request"),
                "precondition: the word must still be PRESENT, or this tests nothing -- \
                 the whole point is text that mentions it while not triggering on it"
            );
            assert!(
                gating(&yaml).is_empty(),
                "a workflow whose only mention of pull_request is a comment gates \
                 nothing. Spelling: {spelling:?}"
            );
        }
    }

    /// A DIFFERENT TRIGGER THAT STARTS THE SAME WAY IS A DIFFERENT
    /// TRIGGER. `pull_request_review` fires on review events, not on a
    /// pull request opening or being pushed to, so a step under it
    /// cannot be what gates the pull request.
    ///
    /// This is why the check compares whole trigger names rather than
    /// matching a prefix.
    #[test]
    fn a_similarly_named_trigger_does_not_gate() {
        for trigger in [
            "pull_request_review",
            "pull_request_review_comment",
            "pull_requests",
        ] {
            let yaml = GATING.replace("  pull_request:\n", &format!("  {trigger}:\n"));
            assert_ne!(yaml, GATING, "the mutation must actually apply");
            assert!(
                gating(&yaml).is_empty(),
                "`{trigger}` is not `pull_request`, so it must not be counted as one"
            );
        }
    }

    /// A QUOTED KEY IS THE SAME KEY. `"if": false` is valid YAML and
    /// GitHub Actions honours it exactly as `if: false`, but a raw
    /// text compare against `if` matched neither quoted spelling -- so
    /// a step that does not gate was counted as one that does.
    ///
    /// This file's manifest parser already normalises quotes, after a
    /// quoted `"overflow-checks" = false` defeated that scan. Same
    /// defect one format across.
    #[test]
    fn a_quoted_non_gating_key_still_does_not_gate() {
        for key in [
            "\"if\": false",
            "'if': false",
            "\"continue-on-error\": true",
            "'continue-on-error': true",
        ] {
            let yaml = GATING.replace(STEP, &format!("{STEP}        {key}\n"));
            assert_ne!(yaml, GATING, "the mutation must actually apply");
            assert!(
                gating(&yaml).is_empty(),
                "a step carrying `{key}` does not gate, and the quotes do not change that"
            );
        }
    }

    /// The same, one level up, where the job-level key extraction had
    /// the identical bypass.
    #[test]
    fn a_quoted_non_gating_key_on_the_job_still_does_not_gate() {
        for key in ["\"if\": false", "'continue-on-error': true"] {
            let yaml = GATING.replace("  test:\n", &format!("  test:\n    {key}\n"));
            assert_ne!(yaml, GATING, "the mutation must actually apply");
            assert!(
                gating(&yaml).is_empty(),
                "a job carrying `{key}` does not gate, quoted or not"
            );
        }
    }

    /// EVERY BLOCK-SCALAR SPELLING IS A BLOCK. `|` is not the only
    /// one: YAML's chomping and indentation indicators all open a
    /// block, and treating one as the command itself meant the block's
    /// contents were never read -- so changing `|` to `|-`, which
    /// preserves behaviour, made the guard report that nothing gated.
    #[test]
    fn a_run_block_is_read_whole_in_every_block_scalar_spelling() {
        for indicator in ["|", "|-", "|+", ">", ">-", ">+", "|2", ">2-"] {
            let yaml = format!(
                "on:\n  pull_request:\n    branches: [main]\njobs:\n  test:\n    steps:\n\
                 {}      - name: a block\n        run: {indicator}\n          set -euo pipefail\n\
                 {}          EXPECT_OVERFLOW_CHECKS=1 cargo test --locked --lib\n",
                "", ""
            );
            assert_eq!(
                gating(&yaml).len(),
                1,
                "`run: {indicator}` opens a block, so the command inside it must be seen"
            );
        }
    }

    /// The flow-sequence and single-scalar spellings of `on:`, which
    /// put the triggers on the same line rather than in a block.
    #[test]
    fn the_inline_trigger_spellings_are_read_too() {
        let base = GATING.replace("on:\n  pull_request:\n    branches: [main]\n", "");
        for (spelling, gates) in [
            ("on: [push, pull_request]\n", true),
            ("on: [push]\n", false),
            ("on: pull_request\n", true),
            ("on: push\n", false),
            ("on:\n  - push\n  - pull_request\n", true),
            ("on:\n  - push\n", false),
        ] {
            let yaml = format!("{spelling}{base}");
            assert_eq!(
                !gating(&yaml).is_empty(),
                gates,
                "`{spelling:?}` should {} gate",
                if gates { "" } else { "not" }
            );
        }
    }

    /// A `run: |` block is read whole, so a command inside a shell
    /// loop is visible rather than seen as fragments.
    #[test]
    fn a_run_block_is_read_whole() {
        let yaml = "\
on:
  pull_request:
    branches: [main]
jobs:
  test:
    steps:
      - name: a block
        run: |
          set -euo pipefail
          EXPECT_OVERFLOW_CHECKS=1 cargo test --locked --lib
";
        assert_eq!(
            gating(yaml).len(),
            1,
            "a command inside a `run: |` block must be seen; several steps in this \
             repository's ci.yml are blocks like this one"
        );
    }

    /// The real `ci.yml` gates, read through the same function the
    /// guard uses. Distinct from the guard's own assertion: this one
    /// proves the PARSER copes with the real file's shape -- matrix
    /// strategies, `uses:`/`with:` mappings, comments between steps --
    /// rather than only with the fixtures above.
    #[test]
    fn the_real_ci_yml_still_parses_into_a_gating_step() {
        let workflow = super::read_or_panic(
            &super::manifest_dir()
                .join(".github")
                .join("workflows")
                .join("ci.yml"),
        );
        let chores = super::read_or_panic(&super::manifest_dir().join("chores.yml"));
        assert!(
            !super::gating_checking_debug_runs_via_chore(&workflow, &chores).is_empty(),
            "the real ci.yml must parse into at least one gating step, or the guard is \
             passing on a fixture and failing on the file it exists to read"
        );
    }
}

/// Following `chore <task>` into chores.yml: what resolves, and what a
/// task or a command item carries that stops it gating. Every test is
/// [`WORKFLOW`] and [`CHORES`] with one thing changed.
mod chore {
    use super::gating_checking_debug_runs_via_chore as gating;

    const WORKFLOW: &str = "\
on:
  pull_request:
    branches: [main]
jobs:
  unit:
    steps:
      - name: chore test:unit
        run: chore test:unit
";

    const CHORES: &str = "\
version: '3'
tasks:
  test:unit:
    cmds:
      - 'EXPECT_OVERFLOW_CHECKS=1 cargo test --locked --lib'
  test:
    cmds:
      - task: test:unit
      - cargo test --locked --release
";

    const UNIT_CMDS: &str =
        "    cmds:\n      - 'EXPECT_OVERFLOW_CHECKS=1 cargo test --locked --lib'\n";

    #[test]
    fn a_chore_step_resolving_to_a_checking_debug_run_gates() {
        assert_eq!(
            gating(WORKFLOW, CHORES),
            vec!["chore test:unit: EXPECT_OVERFLOW_CHECKS=1 cargo test --locked --lib".to_string()],
            "the control must be counted, or every test below passes for the wrong reason"
        );
    }

    #[test]
    fn a_chore_step_reaching_the_run_through_a_nested_task_gates() {
        let workflow = WORKFLOW.replace("run: chore test:unit", "run: chore test");
        assert_ne!(workflow, WORKFLOW, "the mutation must actually apply");
        assert_eq!(
            gating(&workflow, CHORES),
            vec![
                "chore test -> test:unit: EXPECT_OVERFLOW_CHECKS=1 cargo test --locked --lib"
                    .to_string()
            ],
            "`task: test:unit` runs the task, so its run is the step's run"
        );
    }

    #[test]
    fn a_chore_step_with_arguments_after_the_task_still_resolves() {
        for line in [
            "chore test:unit --force",
            "chore test:unit -- --nocapture",
            "CARGO_TERM_COLOR=always chore test:unit",
            "set -eu; chore test:unit --force",
            "~/.local/bin/chore test:unit  # the unit tier",
        ] {
            let workflow = WORKFLOW.replace("run: chore test:unit", &format!("run: {line}"));
            assert_ne!(workflow, WORKFLOW, "the mutation must actually apply");
            assert_eq!(
                gating(&workflow, CHORES).len(),
                1,
                "`{line}` runs test:unit"
            );
        }
    }

    /// chore may SKIP a task that carries any of these as up to date, and
    /// an up-to-date skip is a green step. Presence, not value.
    #[test]
    fn a_task_chore_may_skip_as_up_to_date_does_not_gate() {
        for key in [
            "sources: [src/lib.rs]",
            "generates: [target/done]",
            "status: ['true']",
            "sources: []",
        ] {
            let chores = CHORES.replace(UNIT_CMDS, &format!("    {key}\n{UNIT_CMDS}"));
            assert_ne!(chores, CHORES, "the mutation must actually apply");
            assert!(
                gating(WORKFLOW, &chores).is_empty(),
                "a task carrying `{key}` may be skipped as up to date, so its run cannot be \
                 what makes the gate see an overflow"
            );
        }
    }

    /// The same, on a task ON THE PATH rather than the one holding the run.
    #[test]
    fn a_skippable_task_on_the_path_does_not_gate() {
        let workflow = WORKFLOW.replace("run: chore test:unit", "run: chore test");
        let chores = CHORES.replace(
            "  test:\n    cmds:\n",
            "  test:\n    sources: [Cargo.toml]\n    cmds:\n",
        );
        assert_ne!(chores, CHORES, "the mutation must actually apply");
        assert_eq!(gating(&workflow, CHORES).len(), 1, "control");
        assert!(
            gating(&workflow, &chores).is_empty(),
            "if `test` is skipped, the `test:unit` it would have run is skipped too"
        );
    }

    #[test]
    fn a_cmd_carrying_ignore_error_does_not_gate() {
        let chores = CHORES.replace(
            "      - 'EXPECT_OVERFLOW_CHECKS=1 cargo test --locked --lib'\n",
            "      - cmd: 'EXPECT_OVERFLOW_CHECKS=1 cargo test --locked --lib'\n        ignore_error: true\n",
        );
        assert_ne!(chores, CHORES, "the mutation must actually apply");
        assert!(
            gating(WORKFLOW, &chores).is_empty(),
            "a command whose failure chore ignores is a run whose result nothing reads"
        );

        // The control: the same mapping spelling, without the key, gates.
        let control = chores.replace("        ignore_error: true\n", "");
        assert_eq!(
            gating(WORKFLOW, &control).len(),
            1,
            "a `cmd:` mapping is a command"
        );

        // And on the `task:` item that reaches it.
        let workflow = WORKFLOW.replace("run: chore test:unit", "run: chore test");
        let chores = CHORES.replace(
            "      - task: test:unit\n",
            "      - task: test:unit\n        ignore_error: false\n",
        );
        assert_ne!(chores, CHORES, "the mutation must actually apply");
        assert!(
            gating(&workflow, &chores).is_empty(),
            "`ignore_error: false` too: the key's presence, not its value"
        );
    }

    #[test]
    fn a_chore_step_carrying_if_still_does_not_gate() {
        let workflow = WORKFLOW.replace(
            "        run: chore test:unit\n",
            "        run: chore test:unit\n        if: false\n",
        );
        assert_ne!(workflow, WORKFLOW, "the mutation must actually apply");
        assert!(
            gating(&workflow, CHORES).is_empty(),
            "resolving the task happens only for a step that gates"
        );
    }

    #[test]
    fn a_chore_line_that_is_a_comment_or_inverted_does_not_resolve() {
        for run in [
            "run: |\n          # chore test:unit\n          echo nothing",
            "run: '! chore test:unit'",
            "run: echo chore test:unit",
        ] {
            let workflow = WORKFLOW.replace("run: chore test:unit", run);
            assert_ne!(workflow, WORKFLOW, "the mutation must actually apply");
            assert!(
                gating(&workflow, CHORES).is_empty(),
                "`{run}` does not run test:unit and require it to pass"
            );
        }
    }

    #[test]
    #[should_panic(
        expected = "`chore test:unti` (from a workflow step) names no task in chores.yml"
    )]
    fn a_chore_step_naming_a_task_that_does_not_exist_panics() {
        gating(
            &WORKFLOW.replace("chore test:unit", "chore test:unti"),
            CHORES,
        );
    }

    #[test]
    #[should_panic(expected = "`chore test:unti` (from test) names no task in chores.yml")]
    fn a_task_item_naming_a_task_that_does_not_exist_panics() {
        gating(
            &WORKFLOW.replace("run: chore test:unit", "run: chore test"),
            &CHORES.replace("- task: test:unit", "- task: test:unti"),
        );
    }

    /// A cycle is chore's error to report; the guard must just not hang.
    #[test]
    fn a_task_cycle_terminates() {
        let chores = format!(
            "{CHORES}  a:\n    cmds:\n      - task: b\n      - task: test:unit\n  b:\n    cmds:\n      - task: a\n"
        );
        let workflow = WORKFLOW.replace("run: chore test:unit", "run: chore a");
        assert_eq!(gating(&workflow, &chores).len(), 1);
    }

    /// `scripts/test.sh` is read as `cargo test`, which is only true while
    /// it has one line that runs cargo, handing it every argument it was
    /// given. It may run cargo inside the harness's `vm.sh session`, which
    /// runs the command it is given as it is, arguments and status included;
    /// that prefix, spelled exactly so, is the only thing allowed in front of
    /// cargo. The `&` is what lets a signal reach the wrapper while cargo runs,
    /// and tests/scripts/test-term-stops-run.sh holds the wrapper to returning
    /// cargo's status.
    #[test]
    fn scripts_test_sh_is_still_cargo_test_with_its_arguments() {
        const SESSION: &str = "${session[@]+\"${session[@]}\"} ";
        let script = super::read_or_panic(&super::manifest_dir().join(super::TEST_WRAPPER));
        let runs_cargo: Vec<&str> = script
            .lines()
            .map(str::trim)
            .filter(|line| !line.starts_with('#') && line.contains("cargo "))
            .map(|line| line.strip_prefix(SESSION).unwrap_or(line))
            .collect();
        assert_eq!(
            runs_cargo,
            ["cargo test --features cli,ffi \"$@\" &"],
            "{} no longer runs only `cargo test --features cli,ffi \"$@\"`, so \
             checking_debug_runs must stop reading it as `cargo test`",
            super::TEST_WRAPPER
        );
        let chores = CHORES.replace(
            "cargo test --locked --lib",
            "scripts/test.sh --locked --lib",
        );
        assert_eq!(
            gating(WORKFLOW, &chores).len(),
            1,
            "the wrapper in debug gates"
        );
        for release in ["--release --lib", "-r --lib"] {
            let chores = CHORES.replace(
                "cargo test --locked --lib",
                &format!("scripts/test.sh --locked {release}"),
            );
            assert!(
                gating(WORKFLOW, &chores).is_empty(),
                "the wrapper with `{release}` is release"
            );
        }
    }

    fn real(path: &[&str]) -> String {
        let mut full = super::manifest_dir();
        full.extend(path);
        super::read_or_panic(&full)
    }

    /// THE GUARD BITES ON THE REAL FILES, mutated in memory.
    ///
    /// Note what it takes: dropping `test:unit` from the `unit` job's call
    /// tiers is NOT enough on its own, because the `test` job's `chore test`
    /// runs `task: test:unit` as well -- in debug, with the handshake -- so
    /// the full gate still sees an overflow, on both architectures. Only both
    /// gone, or the handshake gone from the task, or the task made
    /// skippable, leaves nothing.
    #[test]
    fn the_real_files_stop_gating_when_the_run_is_removed() {
        let workflow = real(&[".github", "workflows", "ci.yml"]);
        let chores = real(&["chores.yml"]);
        // Grade the mutations against EVERY event that runs, the pull
        // request included: it runs the same pipeline now, so a mutation
        // that would leave the merge queue blind leaves the reviewed pull
        // request blind too, which is the defect this PR removes.
        for event in ["pull_request", "merge_group", "workflow_dispatch"] {
            let gating = |workflow: &str, chores: &str| {
                super::checking_debug_runs_via_chore_for_event(workflow, chores, event)
            };
            assert!(!gating(&workflow, &chores).is_empty(), "control");

            let no_call_tier = workflow.replace(
                "tiers: test:unit lint test:scripts",
                "tiers: lint test:scripts",
            );
            assert_ne!(
                no_call_tier, workflow,
                "the mutation must actually apply: jobs.unit names its tiers in the call"
            );
            // test-arm64 still runs `chore test:unit` as a step, and the
            // mutation is "the unit job's debug run is gone from every job" --
            // which is what the original, single `run: chore test:unit`
            // replacement did.
            let no_unit_step = no_call_tier.replace("run: chore test:unit\n", "run: 'true'\n");
            assert_ne!(
                no_unit_step, no_call_tier,
                "test-arm64's `chore test:unit` must be removed too, or a second copy \
                 reaches the run and the case proves nothing"
            );
            let via_chore_test = gating(&no_unit_step, &chores);
            // NON-EMPTY FIRST. `all` over an empty list is true, so this
            // read as "only `chore test` reaches the run" while in fact
            // NOTHING reached it: the resolver could not follow
            // `"{{.CHORE_EXE}}" test:native`, so `chore test` was a dead end
            // and the assertion passed by vacuity.
            assert!(
                !via_chore_test.is_empty(),
                "the `test` job's `chore test` must still reach the debug run once the \
             unit job's step is gone -- it runs `test:native`, which runs `test:unit`"
            );
            assert!(
                via_chore_test
                    .iter()
                    .all(|run| run.starts_with("chore test -> test:native -> test:unit: ")),
                "without the unit job's step, only `chore test` reaches the run, and only \
             through test:native; got {via_chore_test:?}"
            );
            let neither = no_unit_step.replace("run: chore test\n", "run: 'true'\n");
            assert_ne!(neither, no_unit_step, "the mutation must actually apply");
            assert!(
                gating(&neither, &chores).is_empty(),
                "no step reaches test:unit"
            );

            let no_handshake = chores.replace("EXPECT_OVERFLOW_CHECKS=1 ", "");
            assert_ne!(no_handshake, chores, "the mutation must actually apply");
            assert!(
                gating(&workflow, &no_handshake).is_empty(),
                "test:unit without EXPECT_OVERFLOW_CHECKS=1 asks the build nothing"
            );

            let skippable = chores.replace(
                "  test:unit:\n",
                "  test:unit:\n    sources: ['src/**/*.rs']\n",
            );
            assert_ne!(skippable, chores, "the mutation must actually apply");
            assert!(
                gating(&workflow, &skippable).is_empty(),
                "a test:unit chore may skip as up to date gates nothing"
            );
        }
    }
}

/// The call shape every converted job has, and the ways it can be wrong.
///
/// [`assert_shared_call`] is the one place the shape is held, so each of its
/// refusals is proven here rather than trusted. A comment above a call cannot
/// satisfy it, and a call that selects another of the shared workflow's jobs,
/// drops `fixtures: false`, names a fixture answer this repository does not
/// have, drops the guest-smoke command, or carries steps of its own must
/// fail it.
mod call_shape {
    use super::{as_ready, assert_shared_call, load_document, CallShape};
    use std::path::Path;

    const PATH: &str = "synthetic.yml";

    /// The workflow around one call: a `changes` job the call needs, and the
    /// gate it must take its runner from. Nothing else is read by the shape.
    fn workflow(gate: &str, class: &str, body: &str) -> String {
        format!(
            "\
on: pull_request
jobs:
  changes:
    runs-on: ubuntu-latest
    steps:
      - run: echo changes
  {gate}:
    runs-on: ubuntu-latest
    steps:
      - id: pick
        run: runner-gate pick {class}
{body}"
        )
    }

    /// `jobs.unit`, a quick-profile call that names one tier.
    fn unit(body: &str) -> String {
        workflow("unit-gate", "linux-x64", body)
    }

    const UNIT: &str = concat!(
        "  unit:\n",
        "    uses: antimatter-studios/rust-fs-core/.github/workflows/driver-job.yml@latest\n",
        "    with:\n",
        "      job: unit\n",
        "      runner: ${{ needs.unit-gate.outputs.runner }}\n",
        "      tiers: test:unit\n",
    );

    fn check(text: &str, tiers: &[&str], fixtures: bool, smoke: Option<&str>) {
        let ready = as_ready(text);
        let document = load_document(&ready, Path::new(PATH));
        assert_shared_call(
            &document,
            &CallShape {
                name: "unit",
                job: "unit",
                gate: "unit-gate",
                class: "linux-x64",
                tiers,
                fixtures,
                smoke,
                full: false,
            },
        );
    }

    #[test]
    fn the_shape_holds_for_a_call_that_names_what_this_repository_needs() {
        check(&unit(UNIT), &["test:unit"], true, None);
    }

    /// A CALL WITH STEPS IS NOT A CALL. The steps would run beside the called
    /// workflow rather than inside it, which is the copy this pilot removes.
    #[test]
    #[should_panic(expected = "must carry neither")]
    fn a_call_carrying_steps_of_its_own_is_refused() {
        let body = UNIT.replace(
            "    uses:",
            "    steps:\n      - run: echo beside the call\n    uses:",
        );
        check(&unit(&body), &["test:unit"], true, None);
    }

    /// The `job:` names which of the shared workflow's jobs runs. Another name
    /// runs another job, whatever the tiers below say.
    #[test]
    #[should_panic(expected = "must select the shared workflow's `unit` job")]
    fn a_call_selecting_another_job_is_refused() {
        check(
            &unit(&UNIT.replace("job: unit", "job: lint")),
            &["test:unit"],
            true,
            None,
        );
    }

    /// A DRIVER WITH NO FIXTURES JOB MUST SAY SO. Without `fixtures: false`
    /// the download names an artifact nothing uploads, and the call fails
    /// before its first tier.
    #[test]
    #[should_panic(expected = "must name `fixtures: false`")]
    fn a_call_that_makes_its_images_where_it_reads_them_must_say_so() {
        check(&unit(UNIT), &["test:unit"], false, None);
    }

    /// And A DRIVER WITH ONE MUST NOT: `fixtures: false` skips the artifact
    /// its job reads, and the tier then runs without it.
    #[test]
    #[should_panic(expected = "does not make its images where it reads them")]
    fn a_call_with_fixtures_must_not_refuse_them() {
        check(
            &unit(&UNIT.replace("    with:", "    with:\n      fixtures: false")),
            &["test:unit"],
            true,
            None,
        );
    }

    /// `guest-smoke` IS NOT A CHORE TASK HERE. With no
    /// `guest-smoke-command`, the shared workflow runs its own tier and fails
    /// naming a task chores.yml does not have.
    #[test]
    #[should_panic(expected = "must name the caller's `guest-smoke-command`")]
    fn a_call_for_the_guest_smoke_must_name_its_command() {
        check(
            &unit(UNIT),
            &["test:unit"],
            true,
            Some("bash scripts/guest-smoke.sh"),
        );
    }

    /// THE TIERS ARE THE JOB'S COMMANDS, so a tier moved out of the call is a
    /// command that no longer runs.
    #[test]
    #[should_panic(expected = "must run exactly the tiers it ran before the call")]
    fn a_call_that_drops_a_tier_is_refused() {
        check(&unit(UNIT), &["test:unit", "lint"], true, None);
    }

    /// A FULL-PROFILE CALL IS SKIPPED ON A QUICK PULL REQUEST and gates the
    /// merge queue; a call without that condition runs on both, and one that
    /// runs on neither gates nothing.
    #[test]
    #[should_panic(expected = "must run for every code change")]
    fn a_full_profile_call_without_its_condition_is_refused() {
        let body = concat!(
            "  test-arm64:\n",
            "    uses: antimatter-studios/rust-fs-core/.github/workflows/driver-job.yml@latest\n",
            "    with:\n",
            "      job: test-arm64\n",
            "      runner: ${{ needs.test-arm64-gate.outputs.runner }}\n",
            "      fixtures: false\n",
            "      tiers: test:unit\n",
        );
        let text = workflow("test-arm64-gate", "linux-arm64", body);
        let ready = as_ready(&text);
        let document = load_document(&ready, Path::new(PATH));
        assert_shared_call(
            &document,
            &CallShape {
                name: "test-arm64",
                job: "test-arm64",
                gate: "test-arm64-gate",
                class: "linux-arm64",
                tiers: &["test:unit"],
                fixtures: false,
                smoke: None,
                full: true,
            },
        );
    }
}

/// The call's `tiers:` are the job's commands, followed like a step's
/// `chore <task>`.
///
/// A reusable-workflow call has no step in the caller for the guards to
/// read, so a guard that only walked steps would see a `unit` job that runs
/// nothing -- and would report no overflow handshake, or no kernel tier,
/// for a job that in fact runs both. This proves the call is followed, that
/// an unnamed `tiers:` takes the shared workflow's default where it has
/// one, and that a call that names no tiers where the workflow has no
/// default resolves to no commands rather than to a guess.
mod shared_workflow_call {
    use super::gating_checking_debug_runs_via_chore as gating;

    const CHORES: &str = "\
tasks:
  test:unit:
    cmds:
      - 'EXPECT_OVERFLOW_CHECKS=1 cargo test --locked --lib'
  lint:
    cmds:
      - cargo fmt --check
";

    fn call(job: &str, tiers: &str) -> String {
        let tiers = if tiers.is_empty() {
            String::new()
        } else {
            format!("      tiers: {tiers}\n")
        };
        format!(
            "\
on: [pull_request]
jobs:
  unit:
    uses: antimatter-studios/rust-fs-core/.github/workflows/driver-job.yml@0123456789abcdef0123456789abcdef01234567
    with:
      job: {job}
      runner: r
{tiers}"
        )
    }

    #[test]
    fn a_calls_named_tiers_are_the_jobs_commands() {
        assert_eq!(
            gating(&call("unit", "test:unit lint"), CHORES).len(),
            1,
            "the `test:unit` the call names is the debug run, followed into chores.yml"
        );
        assert!(
            gating(&call("unit", "lint"), CHORES).is_empty(),
            "a call that names only `lint` runs no debug suite, however the workflow \
             it calls is shaped"
        );
    }

    #[test]
    fn a_call_naming_no_tiers_takes_the_jobs_default() {
        assert_eq!(
            gating(&call("unit", ""), CHORES).len(),
            1,
            "the shared workflow's `unit` default is `test:unit`, so a short call \
             still tends the handshake"
        );
        assert!(
            gating(&call("oracle", ""), CHORES).is_empty(),
            "the `test` shapes have no default and refuse an empty list, so a call \
             that names none resolves to no commands: the guard must not invent one"
        );
    }

    #[test]
    fn another_reusable_workflow_is_not_a_call() {
        let workflow = call("unit", "test:unit").replace(
            "antimatter-studios/rust-fs-core/.github/workflows/driver-job.yml",
            "someone/else/.github/workflows/other.yml",
        );
        assert!(
            gating(&workflow, CHORES).is_empty(),
            "a `uses:` of another reusable workflow is not this pilot, and reading its \
             `with:` as tiers would assert the shape of a file this guard does not read"
        );
    }
}

/// The parser is the part of this that can rot, checked against each
/// shape it has to tell apart.
mod parser {
    use super::checking_debug_runs;

    /// The trap this repository's own `ci.yml` contains: the debug
    /// command quoted verbatim in the comment explaining the step.
    /// `-r` IS `--release`, IN EVERY SPELLING CLAP ACCEPTS (#158). Each of
    /// these compiles with overflow checks off and counted as the debug
    /// run; the controls beside them are not release and still count.
    #[test]
    fn the_short_release_flag_does_not_count_in_any_spelling() {
        for line in [
            "EXPECT_OVERFLOW_CHECKS=1 cargo test --locked -r --all-targets",
            "EXPECT_OVERFLOW_CHECKS=1 cargo test --locked -qr --all-targets",
            "EXPECT_OVERFLOW_CHECKS=1 cargo test --locked -rq --all-targets",
            "EXPECT_OVERFLOW_CHECKS=1 cargo test --locked -j4 -r",
            "EXPECT_OVERFLOW_CHECKS=1 cargo test --locked -j 4 -r --lib",
            "EXPECT_OVERFLOW_CHECKS=1 cargo test --locked --features x -r",
            "EXPECT_OVERFLOW_CHECKS=1 /usr/bin/cargo test --locked -r --lib",
            "EXPECT_OVERFLOW_CHECKS=1 cargo +1.95.0 test --locked -r --lib",
            "true&&EXPECT_OVERFLOW_CHECKS=1 cargo test --locked -r --lib",
            "EXPECT_OVERFLOW_CHECKS=1 cargo test --locked --lib 2>&1 -r",
            "EXPECT_OVERFLOW_CHECKS=1 cargo test --locked --features 'a;b' -r",
            "EXPECT_OVERFLOW_CHECKS=1 cargo test --locked --features \"a&&b\" -r",
            "EXPECT_OVERFLOW_CHECKS=1 cargo test --locked --features a\\;b -r",
            "EXPECT_OVERFLOW_CHECKS=1 cargo test --locked '-r'",
            "EXPECT_OVERFLOW_CHECKS=1 cargo test --locked \"-qr\"",
            "EXPECT_OVERFLOW_CHECKS=1 cargo test --locked \\-r",
        ] {
            assert_eq!(
                checking_debug_runs(line),
                Vec::<String>::new(),
                "{line} builds the release profile"
            );
        }
        for line in [
            "EXPECT_OVERFLOW_CHECKS=1 cargo test --locked --all-targets -- -r",
            "EXPECT_OVERFLOW_CHECKS=1 cargo test --locked --features r",
            "EXPECT_OVERFLOW_CHECKS=1 cargo test --locked -F r",
            "EXPECT_OVERFLOW_CHECKS=1 cargo test --locked -pr --lib",
            "EXPECT_OVERFLOW_CHECKS=1 cargo test --locked -j r --lib",
            "EXPECT_OVERFLOW_CHECKS=1 cargo test --locked --lib && rm -rf build",
            "EXPECT_OVERFLOW_CHECKS=1 cargo test --locked --lib; echo -r",
            "EXPECT_OVERFLOW_CHECKS=1 cargo test --locked --lib&&rm -rf build",
            "EXPECT_OVERFLOW_CHECKS=1 cargo test --locked --lib;echo -r",
            "EXPECT_OVERFLOW_CHECKS=1 cargo test --locked --lib|tee -r",
            "EXPECT_OVERFLOW_CHECKS=1 cargo test --locked -- '-r'",
            "EXPECT_OVERFLOW_CHECKS=1 cargo test --locked --lib && echo 'cargo test -r'",
        ] {
            assert_eq!(
                checking_debug_runs(line).len(),
                1,
                "{line}: the r is a value or the harness's, and the run is debug"
            );
        }
    }

    #[test]
    fn a_debug_run_quoted_in_a_comment_does_not_count() {
        let yaml = "\
jobs:
  test:
    steps:
      # Measured on this branch:
      #     EXPECT_OVERFLOW_CHECKS=1 cargo test --locked --lib   ->  EXIT=101
      - run: cargo test --locked --release
";
        assert_eq!(
            checking_debug_runs(yaml),
            Vec::<String>::new(),
            "a debug command quoted inside a comment is documentation, not a run"
        );
    }

    #[test]
    fn a_real_checking_debug_run_counts() {
        let yaml = "\
jobs:
  test:
    steps:
      - run: cargo test --locked --release
      - run: EXPECT_OVERFLOW_CHECKS=1 cargo test --locked --lib
";
        assert_eq!(
            checking_debug_runs(yaml),
            vec!["- run: EXPECT_OVERFLOW_CHECKS=1 cargo test --locked --lib".to_string()],
        );
    }

    /// A debug step present but never asked to check anything buys
    /// nothing over deleting it -- the whole point of the handshake.
    #[test]
    fn a_debug_run_without_the_handshake_does_not_count() {
        let yaml = "      - run: cargo test --locked --lib\n";
        assert_eq!(
            checking_debug_runs(yaml),
            Vec::<String>::new(),
            "the step runs but nothing checks the build it produced"
        );
    }

    /// A handshake on a release run proves nothing: the checks are
    /// legitimately off there.
    #[test]
    fn the_handshake_on_a_release_run_does_not_count() {
        let yaml = "      - run: EXPECT_OVERFLOW_CHECKS=1 cargo test --locked --release\n";
        assert_eq!(checking_debug_runs(yaml), Vec::<String>::new());
    }

    /// An inline trailing comment naming `--release` must not disqualify
    /// a genuine debug run.
    #[test]
    fn a_trailing_comment_naming_release_does_not_disqualify_a_debug_run() {
        let yaml = "      - run: EXPECT_OVERFLOW_CHECKS=1 cargo test --locked --lib  # deliberately not --release\n";
        assert_eq!(
            checking_debug_runs(yaml),
            vec!["- run: EXPECT_OVERFLOW_CHECKS=1 cargo test --locked --lib".to_string()],
        );
    }

    /// A STEP THAT RUNS NO COMMAND MAY BE CONDITIONAL (#264).
    ///
    /// `actions/upload-artifact` has no `run:`. It cannot pass, cannot
    /// mask a failure and cannot make a red job green — and without
    /// `if: always()` GitHub skips it whenever an earlier step failed,
    /// which is the only time keeping the log is worth anything. The
    /// blanket ban made the quiet suite's logs unkeepable on exactly
    /// the runs that need them.
    fn check_job(steps: &str) {
        let text = format!(
            "on:\n  pull_request:\njobs:\n  test:\n    runs-on: ubuntu-latest\n    steps:\n{steps}"
        );
        let document = super::load_document(&text, std::path::Path::new("synthetic.yml"));
        let job = super::job(&document, "test", std::path::Path::new("synthetic.yml"));
        super::assert_unconditional(job, "test", "ci.yml");
    }

    #[test]
    fn a_step_that_runs_nothing_may_carry_a_condition() {
        check_job(
            "      - uses: actions/upload-artifact@v4\n        if: always()\n        with:\n          name: logs\n",
        );
    }

    #[test]
    #[should_panic(expected = "must not be conditional")]
    fn a_step_that_runs_a_command_may_not() {
        check_job("      - run: cargo test --locked --release\n        if: always()\n");
    }

    /// And `continue-on-error:` stays refused whatever the step is: on
    /// an upload it says a failed upload does not matter, which is a
    /// different claim from "run this even after a failure".
    #[test]
    #[should_panic(expected = "continue-on-error")]
    fn a_step_that_runs_nothing_may_still_not_be_allowed_to_fail() {
        check_job("      - uses: actions/upload-artifact@v4\n        continue-on-error: true\n");
    }

    /// A profile named another way still disqualifies the run.
    #[test]
    fn a_profile_flag_disqualifies_a_run_even_with_the_handshake() {
        let yaml = "      - run: EXPECT_OVERFLOW_CHECKS=1 cargo test --locked --profile release-with-debug --lib\n";
        assert_eq!(checking_debug_runs(yaml), Vec::<String>::new());
    }
}

/// The full dotted paths that switch overflow checks off for the
/// profile `cargo test` builds.
///
/// # This compares a whole path, because a key is not a word
///
/// The first version of this scan tracked the `[section]` and compared
/// the key to the literal `"overflow-checks"`. That reads correctly and
/// is defeated by ordinary TOML, because the same setting has several
/// spellings and cargo honours all of them without a warning. Measured
/// on a sibling repository with a runtime `u64::MAX + 1` unit test as
/// the probe -- `cargo test --locked --lib` EXIT=101 means the checks
/// are on, EXIT=0 means they are off, and `cargo metadata --no-deps`
/// was EXIT=0 for every one:
///
/// ```text
///   (nothing)                                          EXIT=101  on
///   [profile.test]  overflow-checks = false            EXIT=0    off
///   [profile.test]  "overflow-checks" = false          EXIT=0    off
///   [profile.test]  'overflow-checks' = false          EXIT=0    off
///   [profile]       test.overflow-checks = false       EXIT=0    off
/// ```
///
/// A bare key, a basic string, a literal string, and a dotted key that
/// puts the profile name on the key side where a section-matching scan
/// never looks. Four of those five defeated the first version, and each
/// leaves the debug step in `ci.yml` present, running, green and blind
/// -- the exact state the guard exists to refuse.
///
/// So the section and the key are joined into one path and normalised
/// per segment, and the comparison is against the whole thing. That
/// covers the spellings above, a quoted *section* (`["profile"."test"]`),
/// and a fully top-level dotted key with no section at all.
///
/// Only `profile.dev` and `profile.test` count. `cargo test` builds the
/// `test` profile, which inherits from `dev`, so either can disable the
/// checks in one line. `profile.release` is deliberately absent: the
/// checks are off there by default, that is what ships, and the release
/// steps exist to test what ships.
fn profiles_disabling_overflow_checks(manifest: &str) -> Vec<String> {
    /// Split a dotted TOML path and strip each segment's quoting, so
    /// that `"profile" . 'test'` and `profile.test` are one path.
    fn normalise(path: &str) -> String {
        path.split('.')
            .map(|segment| {
                segment
                    .trim()
                    .trim_matches(|c| c == '"' || c == '\'')
                    .trim()
            })
            .collect::<Vec<_>>()
            .join(".")
    }

    const DISABLED: [&str; 2] = [
        "profile.dev.overflow-checks",
        "profile.test.overflow-checks",
    ];

    let mut section = String::new();
    let mut found = Vec::new();
    for raw in manifest.lines() {
        let line = raw.split('#').next().unwrap_or(raw).trim();
        if line.starts_with('[') {
            section = normalise(line.trim_matches(|c| c == '[' || c == ']'));
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if value.trim() != "false" {
            continue;
        }
        let key = normalise(key);
        let path = if section.is_empty() {
            key
        } else {
            format!("{section}.{key}")
        };
        if DISABLED.contains(&path.as_str()) {
            found.push(path);
        }
    }
    found
}

/// The half of the property the workflow scans cannot see.
///
/// A debug step in `ci.yml` only buys anything while the profile it
/// builds actually checks. One line -- `overflow-checks = false` under
/// `[profile.test]`, or under this repository's existing
/// `[profile.dev]`, a plausible way to make a slow suite faster --
/// would leave that step present, running, green, and no longer able to
/// observe an overflow, with every workflow assertion above still
/// passing. A guard for half a condition is the defect it was written
/// to prevent.
///
/// The runtime probe in `src/lib.rs` would also catch this. This scan
/// is kept as defence in depth: it fails earlier in the gate and names
/// the offending manifest key, which is a better diagnostic than "the
/// build did not trap".
#[test]
fn the_profile_that_cargo_test_builds_still_checks_for_overflow() {
    let path = manifest_dir().join("Cargo.toml");
    let manifest = read_or_panic(&path);

    let disabled = profiles_disabling_overflow_checks(&manifest);
    assert!(
        disabled.is_empty(),
        "{} sets `overflow-checks = false` under {disabled:?}. `cargo test` \
         builds the `test` profile, which inherits from `dev`, so this \
         switches off the check that the debug step in ci.yml exists to run \
         -- leaving that step present, green, and blind. Put it back, or the \
         debug step is costing a compile and buying nothing.",
        path.display()
    );
}

mod manifest_parser {
    use super::profiles_disabling_overflow_checks;

    #[test]
    fn the_test_profile_disabling_the_checks_is_caught() {
        let manifest = "\
[profile.release]
lto = true

[profile.test]
overflow-checks = false
";
        assert_eq!(
            profiles_disabling_overflow_checks(manifest),
            vec!["profile.test.overflow-checks".to_string()],
        );
    }

    /// This repository has an explicit `[profile.dev]`, so this is the
    /// likeliest place the setting would actually arrive.
    #[test]
    fn the_dev_profile_disabling_the_checks_is_caught() {
        let manifest = "[profile.dev]\nopt-level = 1\noverflow-checks   =   false\n";
        assert_eq!(
            profiles_disabling_overflow_checks(manifest),
            vec!["profile.dev.overflow-checks".to_string()],
        );
    }

    /// Release is expected to have them off. Flagging it would make the
    /// guard fail on every correct manifest, which is the fastest way
    /// to get a guard deleted.
    #[test]
    fn the_release_profile_disabling_the_checks_is_not_flagged() {
        let manifest = "[profile.release]\noverflow-checks = false\n";
        assert_eq!(
            profiles_disabling_overflow_checks(manifest),
            Vec::<String>::new(),
        );
    }

    /// A commented-out line is not a setting -- the same trap as the
    /// workflow parser's, in the other file this module reads.
    #[test]
    fn a_commented_out_setting_is_not_a_setting() {
        let manifest = "[profile.test]\n# overflow-checks = false\nopt-level = 1\n";
        assert_eq!(
            profiles_disabling_overflow_checks(manifest),
            Vec::<String>::new(),
        );
    }

    /// The comment strip, which nothing else here pins. The realistic
    /// way this setting arrives is with its excuse on the same line,
    /// and it must still be caught: unstripped, the value reads
    /// `false  # speeds the suite up`, which is not `false`, and the
    /// guard waves through the exact edit it exists to catch.
    #[test]
    fn a_disabling_line_with_a_trailing_comment_is_still_caught() {
        let manifest = "[profile.test]\noverflow-checks = false  # speeds the suite up\n";
        assert_eq!(
            profiles_disabling_overflow_checks(manifest),
            vec!["profile.test.overflow-checks".to_string()],
        );
    }

    /// A different setting being `false` is not this setting being
    /// `false`. Without this the scanner could be keying on the value
    /// alone -- flagging any `= false` under those two sections -- and
    /// every other test here would still pass.
    #[test]
    fn another_setting_being_false_is_not_this_one() {
        let manifest = "[profile.test]\ndebug-assertions = false\nopt-level = 1\n";
        assert_eq!(
            profiles_disabling_overflow_checks(manifest),
            Vec::<String>::new(),
        );
    }

    /// THE SPELLINGS THAT DEFEATED THE FIRST VERSION. Each of these was
    /// measured to genuinely switch the checks off, with no warning
    /// from cargo -- see the table on
    /// `profiles_disabling_overflow_checks`. A guard that reads one
    /// spelling of a setting is a guard against typing it one way.
    #[test]
    fn a_double_quoted_key_is_the_same_key() {
        let manifest = "[profile.test]\n\"overflow-checks\" = false\n";
        assert_eq!(
            profiles_disabling_overflow_checks(manifest),
            vec!["profile.test.overflow-checks".to_string()],
        );
    }

    #[test]
    fn a_literal_quoted_key_is_the_same_key() {
        let manifest = "[profile.dev]\n'overflow-checks' = false\n";
        assert_eq!(
            profiles_disabling_overflow_checks(manifest),
            vec!["profile.dev.overflow-checks".to_string()],
        );
    }

    /// The one a section-matching scan cannot see at all: the profile
    /// name is on the key side, so the section is only `profile`.
    #[test]
    fn a_dotted_key_putting_the_profile_on_the_key_side_is_caught() {
        let manifest = "[profile]\ntest.overflow-checks = false\n";
        assert_eq!(
            profiles_disabling_overflow_checks(manifest),
            vec!["profile.test.overflow-checks".to_string()],
        );
    }

    /// And with no section header at all, which is still valid TOML.
    #[test]
    fn a_top_level_dotted_key_is_caught() {
        let manifest = "profile.test.overflow-checks = false\n";
        assert_eq!(
            profiles_disabling_overflow_checks(manifest),
            vec!["profile.test.overflow-checks".to_string()],
        );
    }

    #[test]
    fn a_quoted_section_is_the_same_section() {
        let manifest = "[\"profile\".'test']\noverflow-checks = false\n";
        assert_eq!(
            profiles_disabling_overflow_checks(manifest),
            vec!["profile.test.overflow-checks".to_string()],
        );
    }

    /// Release stays exempt in the dotted spelling too, or normalising
    /// the path would have quietly widened what the guard refuses.
    #[test]
    fn the_release_profile_is_exempt_in_the_dotted_spelling_too() {
        let manifest = "[profile]\nrelease.overflow-checks = false\n";
        assert_eq!(
            profiles_disabling_overflow_checks(manifest),
            Vec::<String>::new(),
        );
    }

    /// `true` is the state we want and must not be reported as the
    /// state we do not. Without this the scanner could be keying on the
    /// word `overflow-checks` alone and nothing here would notice.
    #[test]
    fn enabling_the_checks_explicitly_is_not_flagged() {
        let manifest = "[profile.test]\noverflow-checks = true\n";
        assert_eq!(
            profiles_disabling_overflow_checks(manifest),
            Vec::<String>::new(),
        );
    }
}

/// The one installer is rust-fs-core's action, and no workflow keeps a copy.
///
/// `scripts/ci-install-chore.sh` refused to run without `CHORE_VERSION`,
/// and the variable was set per workflow rather than once for the
/// repository: `release.yml` called the script and never set it, so the
/// first tag pushed after the script arrived failed before a single test
/// ran. The action names the asset, the arch mapping and the checksum
/// once, for every consumer, and there is no version to forget.
#[test]
fn every_workflow_that_installs_chore_uses_core_s_action() {
    let dir = manifest_dir().join(".github").join("workflows");
    let mut wrong = Vec::new();
    let mut installers = 0;
    for entry in std::fs::read_dir(&dir).expect("read .github/workflows") {
        let path = entry.expect("workflow entry").path();
        if path.extension().and_then(|e| e.to_str()) != Some("yml") {
            continue;
        }
        let text = read_or_panic(&path);
        if !text.contains("Install chore") {
            continue;
        }
        installers += 1;
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if text.contains("scripts/ci-install-chore.sh") {
            wrong.push(format!("{name}: still runs scripts/ci-install-chore.sh"));
        }
        if !text.contains("uses: antimatter-studios/rust-fs-core/.github/actions/install-chore@") {
            wrong.push(format!("{name}: does not use core's install-chore action"));
        }
        if !text.contains("runner.os != 'Windows'") {
            wrong.push(format!("{name}: no Windows guard on the install step"));
        }
    }
    // ONE INSTALLER, AND IT IS ci.yml. `release.yml` installed chore too,
    // for the gate it no longer runs: its `gate` job calls ci.yml, which
    // installs chore for the run. An installer appearing in release.yml
    // again is the copy of the gate coming back.
    assert!(
        installers >= 1,
        "no workflow installs chore, so nothing here could ever run `chore test`; \
         found {installers} workflows that do"
    );
    assert!(
        !read_or_panic(&dir.join("release.yml")).contains("Install chore"),
        "release.yml installs chore of its own again: its `gate` job calls ci.yml, \
         which installs it for the run"
    );
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The `X.Y` version a manifest declares for `rust-fs-core`, as written.
///
/// One spelling, because the dependency is a version range in a manifest
/// and nothing else: a path or git dependency is returned as written
/// too, so the guard that refuses those names the line rather than the
/// file going silent.
///
/// A comment is not a declaration. `chores.yml` explains the ref in
/// prose that names several releases, and a scan that read those would
/// report a disagreement nobody can fix.
fn am_fs_core_version_ranges_declared(text: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') || !line.starts_with("rust-fs-core") {
            continue;
        }
        // Bare (`rust-fs-core = "X.Y"`) or a table that names features
        // (`rust-fs-core = { version = "X.Y", features = [...] }`).
        let spec = quoted_value_after(line, "rust-fs-core")
            .or_else(|| quoted_value_after(line, "version"));
        if let Some(spec) = spec {
            found.push(("the rust-fs-core dependency".to_string(), spec));
        }
    }
    found
}

/// The refs a workflow names for the `rust-fs-core` checkout, as written.
///
/// Two spellings, because a ref is an environment variable in a workflow
/// and once an argument to `git clone`. Both are returned as written,
/// so a failure names what to edit, and the guard requires `latest` of
/// each: a fixed tag or a commit is one a release has to move by hand.
///
/// A value that is not a literal ref is not a declaration: a workflow
/// clones `--branch "$FS_CORE_REF"`, which is the variable declared
/// above it and not a second, independent ref.
fn am_fs_core_refs_declared(text: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') {
            continue;
        }
        for key in ["FS_CORE_REF", "FS_CORE_SCRIPTS_REF"] {
            if let Some(value) = literal_after(line, key) {
                found.push((format!("`{key}`"), value));
            }
        }
        if line.contains("rust-fs-core") {
            if let Some(rest) = line.split_once("--branch ") {
                let value = rest.1.split_whitespace().next().unwrap_or("");
                let value = value.trim_matches(|c| c == '"' || c == '\'');
                if !value.is_empty() && !value.starts_with('$') {
                    found.push((
                        "the `git clone --branch` ref".to_string(),
                        value.to_string(),
                    ));
                }
            }
        }
    }
    found
}

/// The literal value after `key:`, if the line names one.
fn literal_after(line: &str, key: &str) -> Option<String> {
    let rest = line.split_once(key)?.1;
    let rest = rest.trim_start().strip_prefix(':')?.trim_start();
    let value = rest.split_whitespace().next().unwrap_or("");
    let value = value.trim_matches(|c| c == '"' || c == '\'');
    if value.is_empty() || value.starts_with('$') {
        None
    } else {
        Some(value.to_string())
    }
}

/// The value of `key = "..."` on a line, if it is there.
fn quoted_value_after(line: &str, key: &str) -> Option<String> {
    let after = line.split_once(key)?.1;
    let after = after.trim_start().strip_prefix('=')?.trim_start();
    let inner = after.strip_prefix('"')?;
    let end = inner.find('"')?;
    Some(inner[..end].to_string())
}

/// `v0.2.13`, `"0.2.13"` and `0.2.13` are the same release tag;
/// `"$FS_CORE_REF"` and `main` are not tags at all.
fn as_version(raw: &str) -> Option<String> {
    let t = raw.trim().trim_matches(|c| c == '"' || c == '\'');
    let t = t.strip_prefix('v').unwrap_or(t);
    let parts: Vec<&str> = t.split('.').collect();
    if parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    {
        Some(t.to_string())
    } else {
        None
    }
}

/// `X.Y` and nothing else: two dot-separated numbers, with no patch,
/// no `=`, no `*` and no leading `v`. A range is what a consumer
/// gets, and cargo takes the newest patch in it.
fn is_a_version_range(raw: &str) -> bool {
    let parts: Vec<&str> = raw.split('.').collect();
    parts.len() == 2
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

/// Every file that declares one.
///
/// A fixed list rather than a walk: the point is that each of these is
/// known to carry a declaration -- a manifest a range, a workflow a ref --
/// so one that stops carrying it is a failure rather than a file the
/// walk no longer visits.
const FILES_THAT_PIN_AM_FS_CORE: &[&str] = &[
    "Cargo.toml",
    "fuzz/Cargo.toml",
    "chores.yml",
    ".github/workflows/release.yml",
    ".github/workflows/fuzz.yml",
];

/// Every file that names the `rust-fs-core` this crate is built against
/// names one version range, and every ref it is checked out at is
/// `latest`.
///
/// Five files carried a fixed release and nothing compared them.
/// `.github/workflows/fuzz.yml` cloned `v0.2.10` for the week after the
/// crate moved to `v0.2.13`, so the nightly fuzz run went red four
/// nights running — 23rd to 26th of September — on
/// `caching_device.rs:167`, `attempt to add with overflow`, which core
/// had already fixed in 8d96e5c and shipped. Nothing said the pin had
/// drifted: the runs simply failed against a dependency no other part
/// of this repository was using, and then passed again when #116 moved
/// the ref. `fuzz/Cargo.toml` was left behind by the same bump and did
/// not fail at all, because `version = "0.2.10"` is `^0.2.10` and
/// 0.2.13 satisfies it (#128).
///
/// The owner's rule (2026-12-10) is that every crate version is a
/// range `X.Y`, solidified only by a publish, and every ref is
/// `latest`, the tag a release moves by itself. A fixed version went
/// stale between releases, and moving it by hand was the fuss this
/// replaces (#557). The ranges and the refs are compared apart, because
/// a manifest's `0.5` can never equal a workflow's `latest`.
///
/// The count is asserted as well as the agreement. A scan that stopped
/// matching would otherwise report perfect agreement among nothing,
/// which is the failure this whole file is written against.
#[test]
fn every_declaration_of_the_am_fs_core_pin_names_the_same_version() {
    let root = manifest_dir();
    let mut ranges: Vec<(&str, String, String)> = Vec::new();
    let mut refs: Vec<(&str, String, String)> = Vec::new();
    let mut silent = Vec::new();

    for rel in FILES_THAT_PIN_AM_FS_CORE {
        let text = read_or_panic(&root.join(rel));
        let declared = am_fs_core_version_ranges_declared(&text);
        let named = am_fs_core_refs_declared(&text);
        if declared.is_empty() && named.is_empty() {
            silent.push(*rel);
        }
        for (spelling, range) in declared {
            ranges.push((rel, spelling, range));
        }
        for (spelling, reference) in named {
            refs.push((rel, spelling, reference));
        }
    }

    assert!(
        silent.is_empty(),
        "these files are listed as declaring the rust-fs-core range or ref and no \
         longer do: {silent:?}. Either the declaration moved somewhere this guard \
         does not read -- in which case add it to FILES_THAT_PIN_AM_FS_CORE -- or \
         the file stopped naming the sibling and now builds against whatever is \
         checked out."
    );

    let agreed = &ranges[0].2;
    let disagreeing: Vec<String> = ranges
        .iter()
        .filter(|(_, _, v)| v != agreed)
        .map(|(file, spelling, v)| format!("{file}: {spelling} says {v}"))
        .collect();
    assert!(
        disagreeing.is_empty(),
        "the rust-fs-core version range disagrees across the manifests that \
         declare it. {}: {} says {agreed}, but {disagreeing:?}. A bump has to \
         move every one of them: the last one that did not left the nightly fuzz \
         run building against a release the rest of the crate had left behind, \
         red for four nights on a bug core had already fixed.",
        ranges[0].0,
        ranges[0].1,
    );

    assert!(
        !refs.is_empty(),
        "no ref names the rust-fs-core checkout, so nothing here could say \
         `latest`; a workflow that lost its FS_CORE_REF builds against whatever \
         is beside it, or fails before the first step"
    );
    let fixed: Vec<String> = refs
        .iter()
        .filter(|(_, _, v)| v != "latest")
        .map(|(file, spelling, v)| format!("{file}: {spelling} says {v}"))
        .collect();
    assert!(
        fixed.is_empty(),
        "these refs do not name `main`, the branch every sibling checkout is on: \
         {fixed:?}. A tag leaves the checkout detached and a commit goes stale \
         the moment main moves, so anyone using the sibling gets what nobody \
         updated; a project that needs another ref makes a git worktree of the \
         sibling, which nobody else reads (core #608's guard)."
    );
}

mod core_pin_parser {
    use super::{
        am_fs_core_refs_declared, am_fs_core_version_ranges_declared, as_version,
        is_a_version_range,
    };

    /// The real dependency line, in both manifests' shape.
    #[test]
    fn a_table_dependency_declares_its_range() {
        let toml = "rust-fs-core = { path = \"../rust-fs-core\", version = \"0.5\" }\n";
        assert_eq!(
            am_fs_core_version_ranges_declared(toml),
            vec![("the rust-fs-core dependency".to_string(), "0.5".to_string())],
        );
    }

    /// The range spelling, bare and in a table, and what is not one.
    #[test]
    fn a_range_declares_its_version() {
        for toml in [
            "rust-fs-core = \"0.5\"\n",
            "rust-fs-core = { version = \"0.5\", features = [\"cli\"] }\n",
        ] {
            let found = am_fs_core_version_ranges_declared(toml);
            assert_eq!(found.len(), 1, "{toml}: {found:?}");
            assert_eq!(found[0].1, "0.5", "{toml}");
        }
        for spec in ["=0.5", "=0.5.2", "0.5.2", "0", "0.5.*", "0.5.0-rc1"] {
            assert!(!is_a_version_range(spec), "{spec} must not pass as `X.Y`");
        }
        assert!(is_a_version_range("0.5"));
    }

    /// The workflow spelling: the branch every sibling checkout is on.
    #[test]
    fn the_env_variables_declare_main() {
        let yaml = "  FS_CORE_REF: main\n  FS_CORE_SCRIPTS_REF: main\n";
        assert_eq!(
            am_fs_core_refs_declared(yaml),
            vec![
                ("`FS_CORE_REF`".to_string(), "main".to_string()),
                ("`FS_CORE_SCRIPTS_REF`".to_string(), "main".to_string()),
            ],
        );
    }

    /// The clone spelling, which is how fuzz.yml carried its pin when
    /// it drifted: a literal ref there is a second declaration, and one
    /// the guard holds to `latest` too.
    #[test]
    fn a_clone_branch_declares_its_ref() {
        let line = "run: git clone --depth 1 --branch v0.2.10 \
                    https://github.com/antimatter-studios/rust-fs-core.git ../rust-fs-core\n";
        assert_eq!(
            am_fs_core_refs_declared(line),
            vec![(
                "the `git clone --branch` ref".to_string(),
                "v0.2.10".to_string()
            )],
        );
    }

    /// `chores.yml` explains the ref in prose naming three versions.
    /// Reading those would report a disagreement with nothing to edit.
    #[test]
    fn a_comment_naming_a_version_is_not_a_declaration() {
        let yaml = "  # v0.2.13: the release whose wrapper answers --verbose.\n  \
                    # v0.2.11 and v0.2.12 satisfy the dependency but not this.\n";
        assert!(am_fs_core_version_ranges_declared(yaml).is_empty());
        assert!(am_fs_core_refs_declared(yaml).is_empty());
    }

    /// `release.yml` clones `--branch "$FS_CORE_REF"`. That is the
    /// variable two lines up, not a second ref, and counting it would
    /// make the guard unsatisfiable.
    #[test]
    fn a_branch_that_is_a_variable_is_not_a_declaration() {
        let line = "run: git clone --depth 1 --branch \"$FS_CORE_REF\" \
                    https://github.com/antimatter-studios/rust-fs-core.git ../rust-fs-core\n";
        assert!(am_fs_core_refs_declared(line).is_empty());
    }

    /// A release tag is a version. A ref moved to `main` is a ref
    /// abandoned, and the empty result makes its file silent, which
    /// the guard fails on separately.
    #[test]
    fn a_branch_name_is_not_a_version() {
        assert_eq!(as_version("main"), None);
        assert_eq!(as_version("v0.2"), None);
        assert_eq!(as_version("v0.2.13"), Some("0.2.13".to_string()));
    }
}

/// Every shell command a pull request's verdict depends on, following
/// each `chore <task>` in a gating step into `chores.yml`.
///
/// The counterpart of [`gating_checking_debug_runs_via_chore`]: that one
/// asks which of these commands is a checking debug run, this one hands
/// them all back so a guard can ask something else of them. The chores
/// text is a parameter for the same reason, so the rules can be proved
/// against small fixtures.
fn gating_commands_via_chore(workflow: &str, chores: &str) -> Vec<String> {
    gating_commands_for_event(workflow, chores, "pull_request")
}

fn gating_commands_for_event(workflow: &str, chores: &str, event: &str) -> Vec<String> {
    let tasks = parse_chores(chores);
    let select = |run: &str| {
        let mut found: Vec<String> = run.lines().map(str::to_string).collect();
        for task in chore_invocations(run) {
            found.extend(
                chore_gating_commands(&tasks, &task, &mut Vec::new())
                    .into_iter()
                    .map(|(_, command)| command),
            );
        }
        found
    };
    if event == "pull_request" {
        scan_steps(workflow, true, &select)
    } else {
        scan_steps_for_event(workflow, event, true, &select)
    }
}

/// Follow the real event into the planner and its output into job
/// conditions. A literal profile or an unwritten output is no plan.
fn profile_planner_is_wired(workflow: &str) -> bool {
    let document = load_document(workflow, &workflow_path("ci.yml"));
    let Some(changes) = field(&document, "jobs").and_then(|jobs| field(jobs, "changes")) else {
        return false;
    };
    if carries_a_non_gating_key(&keys_of(changes))
        || field(changes, "outputs")
            .and_then(|outputs| field(outputs, "profile"))
            .and_then(Yaml::as_str)
            != Some("${{ steps.p.outputs.profile }}")
    {
        return false;
    }
    steps_of(changes, "changes").iter().any(|step| {
        field(step, "id").and_then(Yaml::as_str) == Some("p")
            && !carries_a_non_gating_key(&keys_of(step))
            && field(step, "env")
                .and_then(|env| field(env, "EVENT"))
                .and_then(Yaml::as_str)
                == Some("${{ github.event_name }}")
            && run_of(step).contains("profile=\"$(bash scripts/ci-plan.sh profile \"$EVENT\")\"")
            && run_of(step).contains("echo \"profile=$profile\" >> \"$GITHUB_OUTPUT\"")
    })
}

#[test]
fn profile_events_publish_the_plan_and_full_jobs_remain_required() {
    let workflow = read_or_panic(&workflow_path("ci.yml"));
    let chores = read_or_panic(&manifest_dir().join("chores.yml"));
    assert!(
        profile_planner_is_wired(&workflow),
        "real output wiring control"
    );
    let plan = |arguments: &[&str]| {
        std::process::Command::new("bash")
            .arg(manifest_dir().join("scripts/ci-plan.sh"))
            .args(arguments)
            .output()
            .expect("bash must execute the CI planner")
    };
    // NO EVENT GETS LESS THAN THE FULL PIPELINE. A ready pull request
    // runs every job the merge queue runs: a defect the queue finds has
    // already been reviewed as green, by someone who could not have seen it.
    for event in [
        "pull_request",
        "merge_group",
        "workflow_dispatch",
        "push",
        "unknown-event",
    ] {
        let output = plan(&["profile", event]);
        assert!(output.status.success(), "planner failed for {event}");
        assert_eq!(
            String::from_utf8(output.stdout).unwrap().trim(),
            "full",
            "{event} must plan the full pipeline, not a subset of it"
        );
        let skipped = plan(&["skippable", "full", "true"]);
        assert!(skipped.status.success());
        assert_eq!(
            String::from_utf8(skipped.stdout).unwrap().trim(),
            "",
            "a code change must skip no tier on {event}: the event is never \
             the reason a suite does not run"
        );
    }
    // The ONE thing that skips a tier is the change's path answer: a diff
    // of documentation alone cannot run a fixture or a VM suite. Both
    // halves stay asserted, so dropping the skip entirely fails here too.
    let docs = plan(&["skippable", "full", "false"]);
    assert!(docs.status.success());
    assert_eq!(
        String::from_utf8(docs.stdout).unwrap().trim(),
        "test test-arm64 guest-smoke",
        "a documentation-only change must still skip the suites that need a \
         fixture, a VM or an installed tool"
    );
    for arguments in [
        vec!["profile", ""],
        vec!["skippable", "", "true"],
        vec!["skippable", "full", "maybe"],
        vec!["skippable", "quick", "true"],
    ] {
        assert!(!plan(&arguments).status.success(), "invalid plan must fail");
    }
    // THE KERNEL TIER IS EVIDENCE ON EVERY EVENT THAT RUNS, the pull
    // request included. It used to be reachable only from the merge queue
    // and a manual dispatch, so the one comparison against the real
    // in-kernel driver arrived after review.
    let pull_request = gating_commands_via_chore(&workflow, &chores);
    assert!(
        pull_request
            .iter()
            .any(|run| run.contains("test:kernel kernel")),
        "a ready pull request must run the kernel tier: the in-kernel \
         driver is the only independent oracle for that read path"
    );
    for event in ["merge_group", "workflow_dispatch"] {
        assert!(
            !checking_debug_runs_via_chore_for_event(&workflow, &chores, event).is_empty(),
            "real full debug control for {event}"
        );
        let trigger = format!("  {event}:\n");
        for (from, to) in [
            (trigger.as_str(), ""),
            ("${{ steps.p.outputs.profile }}", "full"),
            ("${{ github.event_name }}", "pull_request"),
            ("echo \"profile=$profile\" >> \"$GITHUB_OUTPUT\"", "true"),
            (
                "needs: [run-pipeline, changes-gate, changes, unit-gate, unit, test-gate, test, test-arm64-gate, test-arm64, cli-windows-x86_64-gate, cli-windows-x86_64, cli-windows-arm64-gate, cli-windows-arm64, guest-smoke-gate, guest-smoke, cli-gate, cli, semver-gate, semver, are-dependency-updated-gate, are-dependency-updated, ci-ok-gate]",
                "needs: [run-pipeline, changes-gate, changes, unit-gate, unit, test-arm64-gate, test-arm64, cli-windows-x86_64-gate, cli-windows-x86_64, cli-windows-arm64-gate, cli-windows-arm64, guest-smoke-gate, guest-smoke, cli-gate, cli, semver-gate, semver, are-dependency-updated-gate, are-dependency-updated, ci-ok-gate]"
            ),
            ("if: always()", "if: false"),
            ("  test:\n", "  test:\n    continue-on-error: true\n"),
            ("run: chore test\n", "if: false\n        run: chore test\n"),
        ] {
            let mutated = workflow.replace(from, to);
            assert_ne!(mutated, workflow, "mutation must apply: {from}");
            let commands = gating_commands_for_event(&mutated, &chores, event);
            assert!(
                !commands
                    .iter()
                    .any(|run| run.contains("test:kernel kernel")),
                "broken trigger, planner or aggregate must lose the {event} kernel path: {from}"
            );
        }
    }
}

/// The tiers that compare this crate against something that is not this
/// crate, and what each one's oracle is.
///
/// Both are named because both fail the same way and for the same
/// reason. A driver's own readers share its interpretation of the
/// format, so a suite made only of them proves self-consistency; these
/// two are the only tiers here that can say the interpretation is
/// *right*.
const CROSS_VALIDATING_TIERS: [(&str, &str); 2] = [
    (
        "kernel",
        "the real in-kernel SquashFS driver, loop-mounting our images in the harness guest",
    ),
    (
        "oracle",
        "squashfs-tools, built from source at a pinned tag in the harness guest",
    ),
];

/// The pull-request gate still cross-validates against something that is
/// not this crate.
///
/// Nothing asserted this. `tests/ci_profile.rs` asserts a great deal
/// about the debug run and nothing at all about the tiers that run an
/// **independent** oracle rather than this crate marking its own
/// homework — so deleting `- task: test:kernel` from `chores.yml`'s
/// `test:native`, or putting an `if:` on the job that reaches it, left
/// every check green under a name that still reads like
/// cross-validation.
///
/// An executed-test floor cannot see it: the whole-suite tier runs every
/// test file including `kernel_readback`, so the count barely moves. A
/// required check cannot see it either: the job still reports green
/// under the required name. rust-img-qcow2#97 is what this looks like
/// once it has happened — a probe that returned early on every runner,
/// in every job, while the test reported `ok` (#105).
///
/// Three facts, asserted separately because they fail separately: the
/// tier is reached from a gating step, the tier says how few tests count
/// as having run it, and the oracle is checked present rather than
/// skipped past.
#[test]
fn the_pr_gate_still_cross_validates_against_an_oracle_that_is_not_this_crate() {
    let path = workflow_path("ci.yml");
    let workflow = read_or_panic(&path);
    let chores = read_or_panic(&manifest_dir().join("chores.yml"));

    if let Some(why) = not_a_pull_request_gate(&workflow) {
        panic!("{}: {why}", path.display());
    }
    for event in ["merge_group", "workflow_dispatch"] {
        let commands = gating_commands_for_event(&workflow, &chores, event);

        for (tier, oracle) in CROSS_VALIDATING_TIERS {
            // Real-file negative controls must lose this tier, not merely
            // compare an updated condition string with itself.
            let reaches = |workflow: &str, chores: &str| {
                let runs = format!("tier.sh test:{tier} {tier} ");
                gating_commands_for_event(workflow, chores, event)
                    .iter()
                    .any(|c| {
                        c.replace(" --refuse-ignored", "")
                            .replace(" --refuse-skips", "")
                            .contains(&runs)
                    })
            };
            assert!(
                reaches(&workflow, &chores),
                "{event} control reaches {tier}"
            );
            let removed = chores.replace(&format!("      - task: test:{tier}\n"), "");
            assert_ne!(removed, chores, "tier removal must apply");
            assert!(
                !reaches(&workflow, &removed),
                "removed {tier} must not gate {event}"
            );
            let skippable = chores.replace(
                &format!("  test:{tier}:\n"),
                &format!("  test:{tier}:\n    sources: ['src/**/*.rs']\n"),
            );
            assert_ne!(skippable, chores, "task condition must apply");
            assert!(
                !reaches(&workflow, &skippable),
                "skippable {tier} must not gate {event}"
            );
            for condition in ["false", "needs.changes.outputs.profile == 'quick'"] {
                let disabled = workflow.replace(FULL_CODE_CONDITION, condition);
                assert_ne!(disabled, workflow, "condition mutation applies");
                assert!(
                    !reaches(&disabled, &chores),
                    "{condition} must not gate {event}"
                );
            }
            // 1. THE TIER IS REACHED, from a step whose result gates. A
            //    step or task carrying `if:` or `continue-on-error:`, or a
            //    task chore may skip as up to date, contributes nothing
            //    here -- so it fails exactly as an absent tier does.
            let runs = format!("tier.sh test:{tier} {tier} ");
            assert!(
                commands.iter().any(|c| c
                    .replace(" --refuse-ignored", "")
                    .replace(" --refuse-skips", "")
                    .contains(&runs)),
                "nothing whose result gates {event} runs the `{tier}` tier, which is \
             how this crate is compared against {oracle}. Without it the suite is this \
             driver's own readers agreeing with this driver's own writer, which is \
             self-consistency and not correctness. The tier is reached from ci.yml's \
             `test` job through `chore test` -> `test:native` -> `task: test:{tier}`; \
             an `if:` or `continue-on-error:` anywhere on that path removes it as \
             surely as deleting the task does."
            );

            // 2. AND IT SAYS HOW FEW TESTS COUNT AS HAVING RUN IT. A tier
            //    whose selection stopped matching would otherwise run
            //    nothing and pass: `scripts/test-targets.sh` refuses an
            //    empty selection, but a floor is what catches the selection
            //    that still matches something and no longer matches this.
            let floor = format!("test-floor.sh {tier} ");
            let floors: Vec<u32> = commands
                .iter()
                .filter_map(|c| c.split_once(&floor))
                .filter_map(|(_, rest)| rest.split_whitespace().next())
                .filter_map(|n| n.parse().ok())
                .collect();
            assert!(
                !floors.is_empty(),
                "the `{tier}` tier runs in the gate with no `../rust-fs-core/scripts/test-floor.sh {tier} N` \
             after it, so a run that executed nothing reports the same as a run that \
             executed everything."
            );
            assert!(
                floors.iter().all(|&n| n >= 1),
                "the `{tier}` tier's floor is {floors:?}. A floor of zero is not a floor: \
             every run satisfies it, including the one that ran nothing."
            );
        }

        // 3. AND THE ORACLE IS CHECKED PRESENT RATHER THAN SKIPPED PAST.
        //    Both tiers begin with it. The tools live in the guest, so this
        //    is what fails the run when the VM has not been provisioned --
        //    the alternative being a test that decides there is no tool and
        //    passes, which is the failure the whole suite is written
        //    against.
        assert!(
            commands
                .iter()
                .any(|c| c.contains("scripts/tools.sh --check")),
            "no gating command runs `scripts/tools.sh --check`, so nothing fails the run \
         when the oracle tools are missing: a tier that cannot reach its oracle would \
         have to decide what to do about it, and the only answers are to fail loudly \
         here or to skip quietly there."
        );
    }

    // AND THE PROVISIONING STILL PROVIDES BOTH ORACLES. `tools.sh
    //  --check` proves the guest answers; this proves the guest was
    //  built with the two things the tiers compare against. The module
    //  load is asserted with its refusal, because `modprobe` on a
    //  kernel without the module is not an error on every distribution.
    let setup = read_or_panic(&manifest_dir().join("scripts").join("vm-setup.sh"));
    // SPLIT, like every other oracle-tool name in this file:
    // tests/test_contract.rs scans test sources for the whole name and
    // would read it as a test reaching for a tool on the host.
    let writer = ["mksquash", "fs"].concat();
    for (what, needle) in [
        ("the in-kernel driver", "modprobe squashfs"),
        ("the in-kernel driver's own verdict", "/proc/filesystems"),
        ("squashfs-tools", "SQUASHFS_TOOLS_PIN="),
        ("the image writer the oracle tier calls", writer.as_str()),
    ] {
        assert!(
            setup.contains(needle),
            "scripts/vm-setup.sh no longer provisions {what} ({needle:?} is gone). The \
             tiers above would then be comparing this crate against nothing, and \
             `tools.sh --check` is what would notice -- after the guest had already \
             been built without it."
        );
    }
}

mod cross_validation_resolver {
    use super::{chore_invocations, gating_commands_via_chore, is_chore};

    /// The three spellings of the executable, and one that is not it.
    #[test]
    fn the_template_variable_is_the_chore_executable() {
        assert!(is_chore("chore"));
        assert!(is_chore("/usr/local/bin/chore"));
        assert!(is_chore("{{.CHORE_EXE}}"));
        assert!(!is_chore("chored"));
        assert!(!is_chore("not-chore-at-all"));
    }

    /// `exec` before it is still an invocation of it. `chores.yml`'s
    /// `test` reaches the whole macOS path through `exec
    /// "{{.CHORE_EXE}}" test:vm`, and a resolver that stopped at `exec`
    /// saw none of it.
    #[test]
    fn exec_before_the_executable_is_still_an_invocation() {
        assert_eq!(
            chore_invocations("exec \"{{.CHORE_EXE}}\" test:vm\n"),
            vec!["test:vm".to_string()]
        );
    }

    /// A task calling another from inside a shell block is followed,
    /// not only a `task:` item. This is the shape `chores.yml` uses to
    /// pick a path with a shell `if`, which no `task:` item can express.
    #[test]
    fn a_task_called_from_a_shell_block_is_followed() {
        let workflow = "\
on: [pull_request]
jobs:
  gate:
    steps:
      - run: chore outer
";
        let chores = "\
tasks:
  outer:
    cmds:
      - '\"{{.CHORE_EXE}}\" inner'
  inner:
    cmds:
      - 'the-command-only-inner-runs'
";
        let commands = gating_commands_via_chore(workflow, chores);
        assert!(
            commands
                .iter()
                .any(|c| c.contains("the-command-only-inner-runs")),
            "a task called from a shell block was not followed: {commands:?}"
        );
    }

    /// And the non-gating rules still apply through that edge: a task
    /// chore may skip as up to date contributes nothing, however it was
    /// reached.
    #[test]
    fn a_skippable_task_called_from_a_shell_block_contributes_nothing() {
        let workflow = "\
on: [pull_request]
jobs:
  gate:
    steps:
      - run: chore outer
";
        let chores = "\
tasks:
  outer:
    cmds:
      - '\"{{.CHORE_EXE}}\" inner'
  inner:
    sources:
      - 'src/**/*.rs'
    cmds:
      - 'the-command-only-inner-runs'
";
        let commands = gating_commands_via_chore(workflow, chores);
        assert!(
            !commands
                .iter()
                .any(|c| c.contains("the-command-only-inner-runs")),
            "a task carrying `sources:` may be skipped as up to date, so it does not \
             gate however it is reached: {commands:?}"
        );
    }

    /// A task that calls itself terminates rather than recursing for
    /// ever. The repeated edge contributes nothing, which can only
    /// under-count.
    #[test]
    fn a_shell_block_calling_its_own_task_terminates() {
        let workflow = "\
on: [pull_request]
jobs:
  gate:
    steps:
      - run: chore loop
";
        let chores = "\
tasks:
  loop:
    cmds:
      - '\"{{.CHORE_EXE}}\" loop'
      - 'the-command-after-the-cycle'
";
        let commands = gating_commands_via_chore(workflow, chores);
        assert!(commands
            .iter()
            .any(|c| c.contains("the-command-after-the-cycle")));
    }
}

/// Every commit on `main` gets a whole CI run. With `cancel-in-progress: true`
/// for every event, a merge cancelled the run of the merge before it, and
/// `ci-ok` failed on jobs that were cancelled rather than broken: a red mark on
/// a commit nobody had finished testing. And GitHub keeps one pending run per
/// concurrency group, so a third merge cancels a second one still queued even
/// with cancelling switched off. So a run that is not a pull request's is a
/// group of its own, keyed by the run because two can test one commit (#330),
/// and only an ordinary pull request's superseded run is cancelled.
/// A `red:` run has its own group too and survives the fix push;
/// tests/scripts/test-red-runs-uncancelled.sh evaluates that for every event.
#[test]
fn ci_cancels_only_a_pull_requests_superseded_run() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(".github/workflows/ci.yml");
    let text = std::fs::read_to_string(&path).expect("read ci.yml");
    let (mut group, mut cancel) = (None, None);
    let mut inside = false;
    for line in text.lines() {
        if line.starts_with("concurrency:") {
            inside = true;
            continue;
        }
        if inside {
            if !line.starts_with(' ') && !line.trim().is_empty() {
                break;
            }
            if let Some(v) = line.trim().strip_prefix("group:") {
                group = Some(v.trim().to_string());
            }
            if let Some(v) = line.trim().strip_prefix("cancel-in-progress:") {
                cancel = Some(v.trim().to_string());
            }
        }
    }
    assert_eq!(
        cancel.as_deref(),
        Some("${{ github.event_name == 'pull_request' && !startsWith(github.event.pull_request.title, 'red:') }}"),
        "ci.yml cancels a run that is not an ordinary pull request's"
    );
    let group = group.expect("ci.yml declares a concurrency group");
    assert!(
        group.contains("github.event.pull_request.number || github.run_id"),
        "ci.yml's concurrency group is shared between runs that are not a pull request's, \
         so a queued one is cancelled by the next: {group}"
    );
}

/// Every `curl` command in a shell script or workflow, comments dropped and
/// `\` continuations joined, so a flag on the next line still counts.
fn curl_commands(text: &str) -> Vec<String> {
    let mut commands = Vec::new();
    let mut joined = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') {
            continue;
        }
        let continued = line.ends_with('\\');
        joined.push_str(line.trim_end_matches('\\'));
        joined.push(' ');
        if continued {
            continue;
        }
        if joined
            .split(|c: char| c.is_whitespace() || c == '(' || c == '|')
            .any(|word| word == "curl")
        {
            commands.push(joined.trim().to_string());
        }
        joined.clear();
    }
    commands
}

/// Whether a `curl` command survives one transient server error: it retries
/// at least three times, and on any error, not only on a refused connection.
fn retries_a_transient_error(command: &str) -> bool {
    let words: Vec<&str> = command.split_whitespace().collect();
    let retries = words
        .windows(2)
        .find(|pair| pair[0] == "--retry")
        .and_then(|pair| pair[1].parse::<u32>().ok())
        .unwrap_or(0);
    retries >= 3 && words.contains(&"--retry-all-errors")
}

/// The chore download retries a transient HTTP 5xx from the release CDN.
///
/// GitHub's release download answers an occasional HTTP 500, and a `curl`
/// with no retry turns that one answer into a red job before any of the
/// change under test has run. The checksum check that follows the download
/// still guards what was fetched, so retrying is safe. This covers the
/// installer script and any workflow that downloads a chore release itself.
#[test]
fn the_chore_download_retries_a_transient_server_error() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut sources = Vec::new();
    // The installer is rust-fs-core's action now, and core's own test
    // checks its download. A workflow here that downloads a chore release
    // itself is still what this guard is about, and zero is the expected
    // answer today.
    for entry in std::fs::read_dir(root.join(".github/workflows")).expect("read .github/workflows")
    {
        sources.push(entry.expect("a workflow").path());
    }
    let mut bare = Vec::new();
    for path in &sources {
        let text = std::fs::read_to_string(path).expect("read a chore download source");
        for command in curl_commands(&text) {
            if !command.contains("chore/releases/download") {
                continue;
            }
            if !retries_a_transient_error(&command) {
                bare.push(format!("{}: {command}", path.display()));
            }
        }
    }
    assert!(
        bare.is_empty(),
        "these chore downloads fail the job on one transient HTTP 5xx; \
         add `--retry 5 --retry-all-errors --retry-delay 2`: {bare:#?}"
    );
}

/// The `rust-fs-core` the crate links is a crates.io version range,
/// never a path, a git checkout or an exact release.
///
/// A path dependency built whatever was checked out beside the
/// repository, so two machines with the same commit could link two
/// different cores, and nothing in the tree recorded which. A range
/// (`X.Y`, with no patch) is the same requirement everywhere, and it
/// takes the newest patch in that minor, so a patch release needs no
/// commit here; both lockfiles must resolve it from crates.io, and they
/// record the version a build actually used. A local checkout is used
/// through an untracked `.cargo/config.toml` `[patch.crates-io]`, which
/// `.gitignore` keeps out of the tree.
#[test]
fn rust_fs_core_is_a_crates_io_version_range_with_a_local_patch_kept_out_of_git() {
    let root = manifest_dir();
    for manifest in ["Cargo.toml", "fuzz/Cargo.toml"] {
        let text = read_or_panic(&root.join(manifest));
        let lines: Vec<&str> = text
            .lines()
            .map(str::trim)
            .filter(|l| l.starts_with("rust-fs-core"))
            .collect();
        // One line, or two when [dev-dependencies] repeats it to add the
        // `test-support` feature for the suite. Every line is held to the
        // same rule, and they name the same range.
        assert!(
            !lines.is_empty(),
            "{manifest}: expected a rust-fs-core dependency line, found none"
        );
        let mut specs = Vec::new();
        for line in &lines {
            assert!(
                !line.contains("path") && !line.contains("git"),
                "{manifest}: rust-fs-core is pinned by path or git ({line}); pin it by version only"
            );
            // Bare (`rust-fs-core = "X.Y"`) or a table that names features
            // (`rust-fs-core = { version = "X.Y", features = [...] }`).
            let spec = quoted_value_after(line, "rust-fs-core")
                .or_else(|| quoted_value_after(line, "version"))
                .unwrap_or_default();
            assert!(
                is_a_version_range(&spec),
                "{manifest}: rust-fs-core is {spec:?}, not a range `X.Y` with no \
                 patch, no `=`, no `*` and no `v`"
            );
            specs.push(spec);
        }
        specs.sort();
        specs.dedup();
        assert_eq!(
            specs.len(),
            1,
            "{manifest}: the rust-fs-core lines name different versions: {lines:?}"
        );
    }
    for lock in ["Cargo.lock", "fuzz/Cargo.lock"] {
        let text = read_or_panic(&root.join(lock));
        let package = text
            .split("[[package]]")
            .find(|p| p.contains("name = \"rust-fs-core\""))
            .unwrap_or_else(|| panic!("{lock}: no rust-fs-core package"));
        assert!(
            package.contains("source = \"registry+https://github.com/rust-lang/crates.io-index\""),
            "{lock}: rust-fs-core does not resolve from crates.io:{package}"
        );
    }
    let ignore = read_or_panic(&root.join(".gitignore"));
    assert!(
        ignore.lines().any(|l| l.trim() == "/.cargo/config.toml"),
        ".gitignore must keep a local `.cargo/config.toml` [patch] out of the tree"
    );
}

#[test]
fn optimized_test_profile_disables_lto() {
    let manifest = include_str!("../Cargo.toml");
    let profile = manifest
        .split("[profile.test-opt]")
        .nth(1)
        .expect("test-opt profile missing")
        .split('[')
        .next()
        .unwrap();
    let settings: Vec<_> = profile.lines().map(str::trim).collect();
    assert!(settings.contains(&"inherits = \"release\""));
    assert!(settings.contains(&"lto = false"));
    assert!(settings.contains(&"codegen-units = 16"));
}

#[test]
fn every_optimized_test_tier_uses_the_lto_free_profile() {
    let chores = include_str!("../chores.yml");
    assert_eq!(
        chores.matches("--profile test-opt").count(),
        4,
        "images, oracle, kernel, and whole-suite tiers must use test-opt"
    );
    assert!(
        !chores.contains("scripts/test.sh --locked --release"),
        "test tiers must not select the release profile"
    );
}

/// The draft switch: a draft pull request is held back unless it carries the
/// label `run-pipeline:true`, and marking it ready starts its full pipeline
/// (#325, the owner's decision of 2026-12-17).
///
/// GitHub's default `pull_request` types are opened, synchronize and
/// reopened, so without `ready_for_review` a draft turned ready starts
/// nothing, and without `labeled` neither does the label. GitHub starts a
/// draft's run like any other, so one job, `run-pipeline`, decides whether the
/// run does the work, and every other job must need it and carry its answer.
/// `ci-ok` is the exception: it always runs, so that it fails on a held-back
/// draft instead of being skipped, which reads as passing.
/// tests/scripts/test-run-pipeline-gate.sh runs the decision and `ci-ok`'s own
/// step. A workflow that runs only when a pull request closes takes no runner
/// while it is a draft, so it is left alone.
const PIPELINE_RUN: &str = "needs.run-pipeline.outputs.run == 'true'";

fn draft_switch_workflows() -> PathBuf {
    let mut dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    while !dir.join(".github/workflows").is_dir() {
        assert!(dir.pop(), "no .github/workflows above the crate");
    }
    dir.join(".github/workflows")
}

fn draft_switch_types(on: &Yaml) -> Option<Vec<String>> {
    let pr = match on {
        _ if on.as_str() == Some("pull_request") => return Some(Vec::new()),
        _ if on.as_sequence().is_some() => {
            let named = on
                .as_sequence()?
                .iter()
                .any(|t| t.as_str() == Some("pull_request"));
            return named.then(Vec::new);
        }
        _ => field(on, "pull_request")?,
    };
    Some(
        field(pr, "types")
            .and_then(Yaml::as_sequence)
            .map(|types| {
                types
                    .iter()
                    .filter_map(|t| t.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default(),
    )
}

#[test]
fn pull_request_workflows_hold_back_drafts() {
    let mut failures = Vec::new();
    let mut entries: Vec<PathBuf> = std::fs::read_dir(draft_switch_workflows())
        .expect("read the workflow directory")
        .map(|entry| entry.expect("read a workflow entry").path())
        .filter(|path| {
            matches!(
                path.extension().and_then(|ext| ext.to_str()),
                Some("yml" | "yaml")
            )
        })
        .collect();
    entries.sort();
    for path in entries {
        let text = read_raw_or_panic(&path);
        let documents = Yaml::load_from_str(&text).expect("a workflow parses as YAML");
        let Some(document) = documents.first() else {
            continue;
        };
        let Some(types) = field(document, "on").and_then(draft_switch_types) else {
            continue;
        };
        if !types.is_empty() && types.iter().all(|t| t == "closed") {
            continue;
        }
        for event in [
            "opened",
            "synchronize",
            "reopened",
            "ready_for_review",
            "converted_to_draft",
            "labeled",
            "unlabeled",
        ] {
            if !types.iter().any(|t| t == event) {
                failures.push(format!(
                    "{}: missing pull_request.types entry {event}",
                    path.display()
                ));
            }
        }
        let Some(jobs) = field(document, "jobs").and_then(Yaml::as_mapping) else {
            continue;
        };
        for (name, body) in jobs.iter() {
            let name = name.as_str().unwrap_or("?");
            let condition = field(body, "if")
                .and_then(Yaml::as_str)
                .unwrap_or_default()
                .trim();
            let needs_gate = needs_of(body).iter().any(|n| n == "run-pipeline");
            let held = match name {
                "run-pipeline" => condition.is_empty() && needs_of(body).is_empty(),
                "ci-ok" => needs_gate && condition == "always()",
                _ => {
                    needs_gate
                        && (condition == PIPELINE_RUN
                            || condition.starts_with(&format!("({PIPELINE_RUN}) && ")))
                }
            };
            if !held {
                failures.push(format!(
                    "{}: jobs.{name} does not read the run-pipeline decision as it must",
                    path.display()
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// THE GUEST-SMOKE COMMAND SIZES ITS OWN GUEST.
///
/// GitHub gives a called workflow its own `env:` and none of the caller's, so
/// `ci.yml`'s `FLTH_RESOURCE_PROFILE: low` never reaches the harness behind
/// `uses: .../driver-job.yml`. The harness picks `low` itself only while
/// `FLTH_RESOURCE_PROFILE` is unset; a self-hosted runner that exports `high`
/// for its own guests makes this 4096 MiB job ask for an 8 GiB guest, which
/// the harness refuses before it starts. `scripts/guest-smoke.sh` is the one
/// place the call runs this repository's own command, so the size this job
/// needs is stated there, not in an `env:` the call cannot see.
#[test]
fn the_guest_smoke_command_sizes_its_guest_for_the_ci_job() {
    let text = read_or_panic(&manifest_dir().join("scripts/guest-smoke.sh"));
    let sized = text.lines().any(|line| {
        let line = line.trim();
        line.starts_with("export FLTH_RESOURCE_PROFILE=") && line.ends_with("low")
    });
    assert!(
        sized,
        "scripts/guest-smoke.sh does not export FLTH_RESOURCE_PROFILE=low: \
         ci.yml's own `FLTH_RESOURCE_PROFILE` is not inherited by the called \
         workflow, and a self-hosted runner set to `high` makes the job ask for \
         a guest its 4096 MiB budget refuses"
    );
}
