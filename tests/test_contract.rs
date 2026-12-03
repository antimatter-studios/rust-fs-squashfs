//! The test contract, checked: THE ORACLE TOOLS RUN IN THE HARNESS VM
//! AND NOWHERE ELSE, the kernel is only ever asked in the guest, and no
//! test announces a skip.
//!
//! Why the host is forbidden rather than merely second choice:
//! squashfs-tools on a workstation is whatever that machine has — Debian 12
//! packages 1.5, Ubuntu 24.04 packages 1.7.1, neither knows the options
//! the writer tests use, most packaged builds cannot write ZSTD at all,
//! and on a Mac there is no SquashFS. One version, in one guest, answers
//! the same way for everyone. So a test that spawns `unsquashfs` itself
//! is refused here even when it would work on the machine that wrote it.
//!
//! `chore test:unit`, `chore test:oracle` and `chore test:kernel` are
//! chosen by `scripts/test-targets.sh` from what each test file calls:
//! `fs_squashfs_test_support::oracle` / `assert_unsquashfs_walks` /
//! `mksquashfs_from_guest_tree` for a tool, the kernel helpers for a mount, or
//! a path under the fixture directory for an image. That is only sound while those are the only
//! ways in: a test that spawned a tool by name would be classified as a
//! unit test, run on the `unit` CI job with no VM, and — worse — be free
//! to return early when the tool is absent, which is the silent pass the
//! contract exists to end. So this file reads every test source and
//! refuses every other shape.
//!
//! It names the patterns it looks for without spelling them out, so that
//! this file itself stays in the unit tier.

use std::path::{Path, PathBuf};

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Every `.rs` file under `dir`, recursively, except the support crate
/// (which is where the sanctioned helpers live) and this file (whose
/// self-test spells out the shapes it refuses).
fn rust_sources(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries =
        std::fs::read_dir(dir).unwrap_or_else(|e| panic!("cannot read {}: {e}", dir.display()));
    for entry in entries {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            if path.file_name().is_some_and(|n| n == "support") {
                continue;
            }
            rust_sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") && !path.ends_with(file!()) {
            out.push(path);
        }
    }
}

fn all_test_sources() -> Vec<(PathBuf, String)> {
    let mut files = Vec::new();
    rust_sources(&manifest_dir().join("tests"), &mut files);
    rust_sources(&manifest_dir().join("src"), &mut files);
    assert!(
        files.len() > 30,
        "found only {} sources; the scan is looking in the wrong place",
        files.len()
    );
    files
        .into_iter()
        .map(|p| {
            let text = std::fs::read_to_string(&p)
                .unwrap_or_else(|e| panic!("cannot read {}: {e}", p.display()));
            (p, text)
        })
        .collect()
}

/// The squashfs-tools programs the oracle tests use, and the two staging
/// tools whose answers depend on the filesystem underneath them —
/// setting an xattr on the host and reading it in the guest is a
/// question about 9p, not about SquashFS, so both belong in the guest too.
const TOOLS: [&str; 7] = [
    "mksquashfs",
    "unsquashfs",
    "sqfstar",
    "squashfuse",
    "setfattr",
    "getfattr",
    "setfacl",
];

/// Places in `text` where a process is spawned from a string literal that
/// names an oracle tool, or from a hard-coded sbin path.
fn direct_tool_spawns(text: &str) -> Vec<String> {
    let spawn = ["Command", "::", "new", "("].concat();
    let mut hits = Vec::new();
    for (at, _) in text.match_indices(&spawn) {
        let rest = text[at + spawn.len()..].trim_start();
        let Some(literal) = rest.strip_prefix('"') else {
            continue;
        };
        let Some(end) = literal.find('"') else {
            continue;
        };
        let program = &literal[..end];
        let named = TOOLS.contains(&program)
            || program.contains("sbin/")
            || TOOLS.iter().any(|t| program.ends_with(&format!("/{t}")));
        if named {
            hits.push(program.to_string());
        }
    }
    // A probe of a fixed install path is how the old "is unsquashfs
    // here?" skips found their tool.
    for line in text.lines() {
        let probe = ["\"/usr/", "sbin/"].concat();
        let probe_root = ["\"/", "sbin/"].concat();
        if !line.contains(&spawn)
            && (line.contains(&probe) || line.contains(&probe_root))
            && TOOLS.iter().any(|t| line.contains(t))
        {
            hits.push(line.trim().to_string());
        }
    }
    hits
}

/// Places in `text` that spawn a program NAMED BY A VARIABLE.
///
/// The scans above read the literal a process is spawned with, so a test
/// that puts the tool's name in a variable first would walk past them —
/// and that is not a hypothetical: every oracle test used to do exactly
/// that, with a `run(program, args)` helper. The only programs a test
/// spawns by computed name are this crate's own binaries, which come
/// from `CARGO_BIN_EXE_*`, so the rule is: a non-literal program must be
/// one of those, in the same file.
/// Variables that legitimately hold a program name.
///
/// A C COMPILER IS NOT AN ORACLE. tests/c_header_layout.rs compiles the
/// layout assertions, and which compiler it uses is chosen by the standard
/// `CC` environment variable — so it cannot be a string literal, and it must
/// not be in the guest either: the header is checked against the library
/// this host built. `chore tools` installs and reports it, and the test
/// FAILS rather than skipping when it is absent, which is the property that
/// actually matters.
const COMPILER_VARS: [&str; 2] = ["cc", "CC"];

fn indirect_spawns(text: &str) -> Vec<String> {
    let spawn = ["Command", "::", "new", "("].concat();
    let own_binary = ["CARGO_BIN", "_EXE"].concat();
    let mut hits = Vec::new();
    for (at, _) in text.match_indices(&spawn) {
        let rest = text[at + spawn.len()..].trim_start();
        if rest.starts_with('"') {
            continue;
        }
        // `Command::new(&cc)` is a reference to a binding, not an expression
        // of its own; without stripping the `&` the name reads as empty and
        // the whole line is reported, which says less than the name does.
        let rest = rest.strip_prefix('&').unwrap_or(rest);
        let name: String = rest
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if name.is_empty() {
            hits.push(rest.lines().next().unwrap_or_default().trim().to_string());
            continue;
        }
        if COMPILER_VARS.contains(&name.as_str()) {
            continue;
        }
        // The binding it came from, wherever it is in the file.
        let bound_to_own_binary = text.lines().any(|line| {
            (line.contains(&format!("let {name} ="))
                || line.contains(&format!("let {name}:"))
                || line.contains(&format!("const {name}:")))
                && line.contains(&own_binary)
        });
        if !bound_to_own_binary {
            hits.push(name);
        }
    }
    hits
}

/// Programs that reach the VM or mount a filesystem. A test drives
/// neither itself: the harness is spoken to in one place (the support
/// crate), so there is one answer to "is the VM up", one place that
/// boots it, and no test that mounts anything on the machine running it.
const HARNESS: [&str; 6] = ["vagrant", "ssh", "mount", "umount", "losetup", "vm.sh"];

/// Places in `text` that spawn one of those.
fn harness_spawns(text: &str) -> Vec<String> {
    let spawn = ["Command", "::", "new", "("].concat();
    let mut hits = Vec::new();
    for (at, _) in text.match_indices(&spawn) {
        let rest = text[at + spawn.len()..].trim_start();
        let Some(literal) = rest.strip_prefix('"') else {
            continue;
        };
        let Some(end) = literal.find('"') else {
            continue;
        };
        let program = &literal[..end];
        let last = program.rsplit('/').next().unwrap_or(program);
        if HARNESS.contains(&last) {
            hits.push(program.to_string());
        }
    }
    hits
}

/// Lines that print a skip notice: the signature of a test that returns
/// early and passes having checked nothing.
fn announced_skips(text: &str) -> Vec<String> {
    let print = ["eprint", "ln!("].concat();
    let lines: Vec<&str> = text.lines().collect();
    let mut hits = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if !line.contains(&print) {
            continue;
        }
        // The message may sit on the next line or two after rustfmt.
        let window = lines[i..lines.len().min(i + 3)].join(" ").to_lowercase();
        if window.contains("skip") {
            hits.push(format!("line {}: {}", i + 1, line.trim()));
        }
    }
    hits
}

/// Attributes that make a test not run: `#[ignore]`, in every spelling
/// the compiler accepts.
///
/// The other half of [`announced_skips`], read from the other side. A
/// test that prints "skipping" at least says so in the log; an ignored
/// one is silent -- libtest counts it, exits 0, and the only trace is a
/// number in a summary nobody reads. Fixing that number is what
/// `../rust-fs-core/scripts/tier.sh` does at run time; this names the file.
///
/// The attribute is never spelled whole in this function, so that this
/// file does not report itself.
fn ignore_attributes(text: &str) -> Vec<String> {
    let bare = ["#[", "ignore]"].concat();
    // The comparison is against the WHITESPACE-SQUASHED line, so the
    // needle carries no spaces either: `#[ignore = "..."]` reads as
    // `#[ignore="..."]` by the time it gets here.
    let with_reason = ["#[", "ignore="].concat();
    let with_reason_paren = ["#[", "ignore("].concat();
    let mut hits = Vec::new();
    for (i, line) in text.lines().enumerate() {
        // PROSE IS NOT AN ATTRIBUTE. Several files explain in their
        // header what used to be gated this way and how it is run now;
        // a scan that read those would refuse the explanation along
        // with the thing it explains, and the only way to satisfy it
        // would be to stop writing the explanation down.
        if line.trim_start().starts_with("//") {
            continue;
        }
        let squashed: String = line.chars().filter(|c| !c.is_whitespace()).collect();
        if squashed.contains(&bare)
            || squashed.contains(&with_reason)
            || squashed.contains(&with_reason_paren)
            || (squashed.contains("cfg_attr(") && squashed.contains(",ignore"))
        {
            hits.push(format!("line {}: {}", i + 1, line.trim()));
        }
    }
    hits
}

#[test]
fn no_test_runs_an_oracle_tool_on_the_host() {
    let mut offenders = Vec::new();
    for (path, text) in all_test_sources() {
        for hit in direct_tool_spawns(&text) {
            offenders.push(format!("{}: {hit}", path.display()));
        }
    }
    assert!(
        offenders.is_empty(),
        "these run an oracle tool on the HOST. The tools live in the harness VM and \
         nowhere else: use fs_squashfs_test_support::oracle, which runs them there and \
         fails, naming the task that fixes it, when it cannot:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn no_test_announces_a_skip() {
    let mut offenders = Vec::new();
    for (path, text) in all_test_sources() {
        // ONLY WHERE THERE IS A TEST TO SKIP. `src/bin/mkfs_squashfs.rs`
        // warns on stderr that it is skipping a non-UTF-8 directory
        // entry, and that is the PROGRAM telling its user what it left
        // out — a message tests/cli.rs asserts on. A file with no
        // `#[test]` in it cannot announce a test's skip, so the rule is
        // scoped to files that have one rather than to a path, which
        // would also exempt any test somebody put there later.
        if !text.contains(&["#[", "test]"].concat()) {
            continue;
        }
        for hit in announced_skips(&text) {
            offenders.push(format!("{}: {hit}", path.display()));
        }
    }

    // NO EXCEPTIONS, AND THERE WAS ONE UNTIL #117.
    //
    // `oracle_xz_bcj_x86_reads_real_machine_code` was listed here: it
    // needed real x86 machine code and scavenged it from the host's own
    // executables, so on an aarch64 machine it printed a line and
    // passed. The list asserted its own length so the entry could not be
    // joined quietly and could not be forgotten once the reason went
    // away -- which is what happened: the code is a fixture the guest
    // stages now, the test runs everywhere, and the exception is gone
    // with it.
    assert!(
        offenders.is_empty(),
        "these print a skip notice. A test never skips on a missing tool or \
         fixture; fail instead (fixture / oracle do):\n{}",
        offenders.join("\n")
    );
}

/// No test is marked to be skipped.
///
/// `#[ignore]` is the quietest skip there is: nothing is printed, the
/// run exits 0, and the only evidence is a count in a summary line. The
/// executed-test floors cannot see one arrive -- they carry margin, and
/// one test fewer is well inside it.
///
/// There is no exception list here, unlike [`no_test_announces_a_skip`]:
/// the one skip this suite still has is a printed notice, which that
/// test names and counts. An `#[ignore]` would be a second way to skip,
/// and a rule with two exceptions is a rule nobody believes.
#[test]
fn no_test_is_marked_ignore() {
    let mut offenders = Vec::new();
    for (path, text) in all_test_sources() {
        for hit in ignore_attributes(&text) {
            offenders.push(format!("{}: {hit}", path.display()));
        }
    }
    assert!(
        offenders.is_empty(),
        "these tests are marked so they do not run. A test that cannot run FAILS, \
         naming the task that would provide what it needed -- `fixture` and `oracle` \
         both do. `../rust-fs-core/scripts/tier.sh` refuses a tier whose log reports any ignored \
         test, so this would fail the run anyway; it fails here to name the \
         file:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn no_test_drives_the_vm_or_mounts_a_filesystem_itself() {
    let mut offenders = Vec::new();
    for (path, text) in all_test_sources() {
        for hit in harness_spawns(&text) {
            offenders.push(format!("{}: {hit}", path.display()));
        }
    }
    assert!(
        offenders.is_empty(),
        "these drive the VM or mount a filesystem themselves. The guest is reached \
         through fs_squashfs_test_support (the oracle and kernel helpers), which boots it once \
         per process and keeps one connection; a mount happens only inside the \
         guest, never on the host:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn every_mksquashfs_entry_point_caps_formatter_workers() {
    let source = std::fs::read_to_string(manifest_dir().join("tests/support/src/oracle.rs"))
        .expect("read the oracle support source");
    assert!(source.contains("const MKSQUASHFS_PROCESSOR_LIMIT: &str = \" -processors 1\";"));
    assert!(source.contains("line.push_str(MKSQUASHFS_PROCESSOR_LIMIT);"));
    assert!(source.contains("flock -x {} {line}"));
    assert!(source.contains("flock -x {lock} mksquashfs"));
    assert!(source.contains("processors = MKSQUASHFS_PROCESSOR_LIMIT,"));
}

#[test]
fn no_test_spawns_a_program_it_named_in_a_variable() {
    let mut offenders = Vec::new();
    for (path, text) in all_test_sources() {
        for hit in indirect_spawns(&text) {
            offenders.push(format!("{}: {hit}", path.display()));
        }
    }
    assert!(
        offenders.is_empty(),
        "these spawn a program whose name is in a variable, which the checks above \
         cannot read. Only this crate's own binaries (CARGO_BIN_EXE_*) are spawned \
         that way; an oracle tool goes through fs_squashfs_test_support::oracle:\n{}",
        offenders.join("\n")
    );
}

/// Every crate in the tree has its tests run by a tier.
///
/// `tests/support` is a path dev-dependency, not a workspace member, so
/// `cargo test` leaves it out and so does `cargo test --workspace`. It
/// had three tests that had never run once in CI -- one of them
/// carrying a comment saying a test was the only thing that would
/// notice its rule inverting, which is true, and it was not running
/// (#110).
///
/// `scripts/test-targets.sh` therefore names the crates explicitly, and
/// this refuses a crate in the tree that is not among them. A `Cargo.toml`
/// added later is a deliberate line in that script or a failure here;
/// what it cannot be is a suite nobody notices is absent.
#[test]
fn every_crate_in_the_tree_is_in_a_tier() {
    // `fuzz` is its own package on its own toolchain, run by
    // .github/workflows/fuzz.yml and excluded from the published crate.
    // Its deterministic half is tests/fuzz_decoders.rs, which is in the
    // unit tier like any other test file.
    const NOT_A_TIER_CRATE: [&str; 1] = ["fs-squashfs-fuzz"];

    let root = manifest_dir();
    let selector = std::fs::read_to_string(root.join("scripts").join("test-targets.sh"))
        .expect("read scripts/test-targets.sh");

    let mut manifests = Vec::new();
    find_manifests(&root, &mut manifests, 0);
    assert!(
        manifests.len() >= 3,
        "found only {} Cargo.toml files; the scan is looking in the wrong place",
        manifests.len()
    );

    let mut unrun = Vec::new();
    for manifest in &manifests {
        let text = std::fs::read_to_string(manifest).expect("read a Cargo.toml");
        let Some(name) = package_name(&text) else {
            continue;
        };
        if NOT_A_TIER_CRATE.contains(&name.as_str()) {
            continue;
        }
        if !selector.contains(&format!("-p {name}")) {
            unrun.push(format!("{} ({name})", manifest.display()));
        }
    }
    assert!(
        unrun.is_empty(),
        "these crates are in the tree and no tier runs their tests, so every test \
         in them is a file that compiles and never executes. Add `-p <name>` to \
         CRATES in scripts/test-targets.sh, or name it in NOT_A_TIER_CRATE with \
         the reason:\n{}",
        unrun.join("\n")
    );
}

/// Every `Cargo.toml` in the tree, skipping build output.
fn find_manifests(dir: &Path, out: &mut Vec<PathBuf>, depth: usize) {
    if depth > 4 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        if path.is_dir() {
            // SPELT IN PIECES, like every other fixture and tool name in
            // this file. `scripts/test-targets.sh` classifies a test by
            // grepping its source for the fixture directory's name, so a
            // file that merely mentions it is moved out of the unit tier
            // -- which is what happened when this was written whole, and
            // took `test_contract` itself with it.
            let fixtures = ["test-", "disks"].concat();
            // EVERY DOTTED DIRECTORY, not a list of the ones seen so far.
            // The in-guest suite stages the sibling checkouts under
            // `.vm-share/siblings/`, so a walk that only skipped `.git`
            // found rust-fs-core's manifests and demanded this repository
            // run another repository's tests. Caught by the guest job,
            // which is the only place those directories exist.
            if name.starts_with('.')
                || matches!(name.as_str(), "target" | "tmp")
                || name == fixtures
            {
                continue;
            }
            find_manifests(&path, out, depth + 1);
        } else if name == "Cargo.toml" {
            out.push(path);
        }
    }
}

/// The `name =` of a manifest's `[package]` section, if it has one.
fn package_name(manifest: &str) -> Option<String> {
    let mut in_package = false;
    for line in manifest.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_package = line == "[package]";
            continue;
        }
        if in_package {
            if let Some(value) = line.strip_prefix("name") {
                let value = value.trim_start().strip_prefix('=')?.trim();
                return Some(value.trim_matches('"').to_string());
            }
        }
    }
    None
}

// ---- disk images live on disk -------------------------------------------
//
// A test opens an image as a `FileDevice` and reads it a structure at a
// time; a damaged variant is a `FileVolume` copy on disk, or an `Overlay`
// holding only the bytes it changes. libtest runs many tests at once, and
// an image held in memory is held once per test for as long as each runs.
// Every integration test used to read the committed fixture or its
// mksquashfs image whole into a `Vec` and serve it through a `MemDev`; this
// keeps that shape from creeping back. The crate's own unit tests in src/
// keep a small device over synthetic structures of at most 64 KiB, each
// commented as such, so the rule is scoped to tests/.

/// What an in-memory device keeps its bytes in: a type in a test file that
/// implements a block-device trait over one of these holds an image in
/// memory.
const IN_MEMORY_STATE: [&str; 4] = ["Vec<u8>", "[u8]", "BTreeMap<", "HashMap<"];

/// The calls that read a whole file into memory.
const WHOLE_READS: [&str; 2] = ["fs::read(", "read_to_end("];

/// Words that say the file being read is a disk image.
const IMAGE_WORDS: [&str; 4] = ["image", "img", "fixture", "sqfs"];

/// The conformance kit's in-memory driver, whose images are `Vec<u8>`;
/// `SourceDriver` takes them as sources.
const IN_MEMORY_KIT: [&str; 2] = ["impl Driver for", "Damaged::new("];

/// The definition of `struct name` in `text`, up to the end of its fields.
fn struct_body<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    for marker in [
        format!("struct {name}("),
        format!("struct {name} {{"),
        format!("struct {name}{{"),
    ] {
        if let Some(start) = text.find(&marker) {
            let rest = &text[start..];
            let end = rest.find(['}', ';']).map_or(rest.len(), |e| e + 1);
            return Some(&rest[..end]);
        }
    }
    None
}

/// Every type in `text` that implements `BlockRead` or `BlockDevice` and
/// whose definition, in the same text, keeps bytes or a map.
fn in_memory_devices(text: &str) -> Vec<String> {
    let mut hits = Vec::new();
    for line in text.lines() {
        let Some(rest) = line.trim_start().strip_prefix("impl ") else {
            continue;
        };
        let Some((trait_name, ty)) = rest.split_once(" for ") else {
            continue;
        };
        let trait_name = trait_name.rsplit("::").next().unwrap_or(trait_name);
        if trait_name != "BlockRead" && trait_name != "BlockDevice" {
            continue;
        }
        let ty = ty
            .split(|c: char| c.is_whitespace() || c == '{')
            .next()
            .unwrap_or(ty);
        if struct_body(text, ty)
            .is_some_and(|body| IN_MEMORY_STATE.iter().any(|s| body.contains(s)))
        {
            hits.push(ty.to_string());
        }
    }
    hits.sort();
    hits.dedup();
    hits
}

/// Every line of code in `text` that reads a disk image whole.
fn whole_image_reads(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.starts_with("//"))
        .filter(|line| WHOLE_READS.iter().any(|call| line.contains(call)))
        .filter(|line| {
            let lower = line.to_lowercase();
            IMAGE_WORDS.iter().any(|word| lower.contains(word))
        })
        .map(str::to_string)
        .collect()
}

/// Every line of code in `text` that hands the conformance kit an image in
/// memory.
fn in_memory_conformance(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.starts_with("//"))
        .filter(|line| IN_MEMORY_KIT.iter().any(|shape| line.contains(shape)))
        .map(str::to_string)
        .collect()
}

#[test]
fn no_test_holds_a_disk_image_in_memory() {
    let tests = manifest_dir().join("tests");
    let mut offenders = Vec::new();
    for (path, text) in all_test_sources() {
        if !path.starts_with(&tests) {
            continue;
        }
        for ty in in_memory_devices(&text) {
            offenders.push(format!(
                "{}: `{ty}` is a block device over memory",
                path.display()
            ));
        }
        for line in whole_image_reads(&text) {
            offenders.push(format!("{}: reads an image whole: {line}", path.display()));
        }
        for line in in_memory_conformance(&text) {
            offenders.push(format!(
                "{}: gives the conformance kit an image in memory: {line}",
                path.display()
            ));
        }
    }
    assert!(
        offenders.is_empty(),
        "DISK IMAGES LIVE ON DISK. Open an image as a FileDevice (common::image_device, \
         ImageArtifact::device), damage a copy on disk (common::image_volume, \
         ImageArtifact::copy), compare a chunk at a time (common::assert_images_equal), \
         and give the salvage conformance kit sources (SourceDriver, Overlay):\n{}",
        offenders.join("\n")
    );
}

/// The image scans find what they are for, so the test above cannot pass
/// by looking at nothing.
#[test]
fn the_image_scans_recognise_the_shapes_they_refuse() {
    let devices = [
        "pub struct MemDev(Mutex<Vec",
        "<u8>>);\n",
        "impl Block",
        "Read for MemDev {}\n",
        "struct Sectors { map: BTreeMap",
        "<u64, [u8; 512]> }\n",
        "impl fs_core::Block",
        "Device for Sectors {}\n",
        "struct Failing { source: Arc<dyn BlockRead>, bad: Extent }\n",
        "impl Block",
        "Read for Failing {}\n",
    ]
    .concat();
    assert_eq!(
        in_memory_devices(&devices),
        ["MemDev".to_string(), "Sectors".to_string()],
        "two devices over memory, and not the one over another source"
    );

    let reads = [
        "let bytes = std::fs::",
        "read(basic_fixture_path()).unwrap();\n",
        "let img = std::fs::",
        "read(&art.path).unwrap();\n",
        "file.read_to",
        "_end(&mut image)?;\n",
        "// std::fs::",
        "read(image) is how this used to be done\n",
        "assert_eq!(std::fs::",
        "read(&dest).unwrap(), b\"keep me\");\n",
    ]
    .concat();
    assert_eq!(
        whole_image_reads(&reads).len(),
        3,
        "three image reads, and neither the comment nor an exported file"
    );

    let kit = [
        "impl Dri",
        "ver for Squashfs {\n",
        "Damaged",
        "::new(\"case\", bytes, evidence),\n",
        "impl SourceDriver for Squashfs {\n",
        "DamagedSource::new(\"case\", source, evidence),\n",
    ]
    .concat();
    assert_eq!(in_memory_conformance(&kit).len(), 2);
}

/// The scans find what they are for, so the two tests above cannot pass
/// by looking at nothing.
#[test]
fn the_scans_recognise_the_shapes_they_refuse() {
    let spawn = [
        "let out = Command",
        "::new(\"unsquashfs\").arg(img).output();\n",
        "let dbg = Command",
        "::new(\"/usr/sbin/sqfstar\");\n",
        "let ok = Command",
        "::new(tool).arg(img);\n",
        "let found = [\"/usr/",
        "sbin/unsquashfs\", \"/",
        "sbin/unsquashfs\"].into_iter().find(|p| exists(p));\n",
    ]
    .concat();
    let hits = direct_tool_spawns(&spawn);
    assert_eq!(hits.len(), 3, "{hits:?}");
    assert_eq!(
        hits[..2],
        ["unsquashfs".to_string(), "/usr/sbin/sqfstar".to_string()]
    );

    // Every spelling of the attribute the compiler accepts, and the two
    // things that look like it and are not: the word in prose, and a
    // name that merely contains it.
    let ignores = [
        "#[",
        "ignore]\n",
        "#[",
        "ignore = \"needs a tool\"]\n",
        "  #[ ",
        "ignore ]\n",
        "#[cfg_attr(",
        "not(feature = \"vm\"), ignore)]\n",
        "//! Every test here is `#[",
        "ignore]`-gated, once upon a time.\n",
        "fn ignore_attributes_is_not_an_attribute() {}\n",
    ]
    .concat();
    let found = ignore_attributes(&ignores);
    assert_eq!(
        found.len(),
        4,
        "four attributes, and neither the prose nor the function name: {found:?}"
    );

    let indirect = [
        "const MKFS: &str = env!(\"CARGO_BIN",
        "_EXE_mkfs_squashfs\");\n",
        "let out = Command",
        "::new(MKFS).output();\n",
        "let out = Command",
        "::new(tool).args(args).output();\n",
        "Command",
        "::new(\"sh\").arg(\"-c\");\n",
    ]
    .concat();
    assert_eq!(indirect_spawns(&indirect), ["tool".to_string()]);

    let harness = [
        "let vm = Command",
        "::new(\"../fs-linux-test-harness/scripts/vm.sh\");\n",
        "Command",
        "::new(\"mount\").args([\"-t\", \"squashfs\"]);\n",
        "Command",
        "::new(\"cargo\").arg(\"test\");\n",
    ]
    .concat();
    assert_eq!(
        harness_spawns(&harness),
        [
            "../fs-linux-test-harness/scripts/vm.sh".to_string(),
            "mount".to_string()
        ]
    );

    let skip = [
        "if missing {\n    eprint",
        "ln!(\n        \"SKIP: no image\"\n    );\n    return;\n}\n",
        "eprint",
        "ln!(\"note: took {ms} ms\");\n",
    ]
    .concat();
    assert_eq!(announced_skips(&skip).len(), 1);
}
