//! Import is a format refusal before any input or image is opened.
//! OS file offsets and blocking FIFOs expose accidental I/O independently
//! of the filesystem parser. These tests need no fixture or external tool.

use crate::cli_support::*;
use crate::common::assert_images_equal;
use std::fs::File;
use std::io::Seek;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

const REFUSAL: &str = "{\"error\": \"import: SquashFS is read-only; rebuild the image with mksquashfs instead\", \"code\": 3}\n";

/// The target image, and a copy of it on disk to compare it with after.
fn image(root: &Path) -> (PathBuf, PathBuf) {
    // Deliberately opaque bytes: the refusal must not inspect the format.
    let bytes = pattern(256 << 10, 17);
    let target = root.join("target.sqfs");
    let before = root.join("target.before");
    std::fs::write(&target, &bytes).unwrap();
    std::fs::write(&before, &bytes).unwrap();
    (target, before)
}

fn import(target: &Path, source: &Path) -> Command {
    let mut cmd = tool("fs.squashfs");
    cmd.arg(target)
        .arg("import")
        .arg(source)
        .arg("/new")
        .stdin(Stdio::null());
    cmd
}

// A regression that opens a FIFO must fail, rather than hang the suite.
fn bounded(mut cmd: Command) -> Output {
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn import");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if child.try_wait().unwrap().is_some() {
            return child.wait_with_output().unwrap();
        }
        if Instant::now() >= deadline {
            child.kill().unwrap();
            let out = child.wait_with_output().unwrap();
            panic!("import blocked on input or image: {}", stderr(&out));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[track_caller]
fn refused(out: Output) {
    refused_as(out, false);
}

#[track_caller]
fn refused_as(out: Output, text: bool) {
    assert_eq!(out.status.code(), Some(3), "{}", stderr(&out));
    assert!(out.stdout.is_empty(), "{}", stdout(&out));
    let expected = if text {
        "fs.squashfs: import: SquashFS is read-only; rebuild the image with mksquashfs instead\n"
    } else {
        REFUSAL
    };
    assert_eq!(stderr(&out), expected);
}

#[test]
fn stdin_offset_and_every_image_byte_survive_import_refusal() {
    let root = scratch("import-stdin");
    let (target, before) = image(&root);
    let source = root.join("stdin");
    std::fs::write(&source, pattern(2 << 20, 88)).unwrap();
    let mut input = File::open(&source).unwrap();
    for flags in [
        &[][..],
        &["--replace"][..],
        &["--verify"][..],
        &["--text"][..],
    ] {
        let mut cmd = import(&target, Path::new("-"));
        cmd.args(flags).stdin(input.try_clone().unwrap());
        refused_as(bounded(cmd), flags.contains(&"--text"));
        assert_eq!(input.stream_position().unwrap(), 0, "stdin was consumed");
        assert_images_equal(&target, &before);
    }
}

#[test]
fn refusal_precedes_source_and_image_validation() {
    let root = scratch("import-paths");
    let (target, before) = image(&root);
    let source = root.join("source");
    std::fs::write(&source, b"source bytes").unwrap();
    let absent = root.join("absent");
    for target in [&target, &source, &absent] {
        for source in [&source, &root, &absent] {
            let mut cmd = import(target, source);
            cmd.args(["--replace", "--offset", "18446744073709551615"]);
            refused(bounded(cmd));
            // The writable drivers' import takes --verify; the read-only
            // leg of a cross-driver transfer passes the same flags (#309).
            let mut cmd = import(target, source);
            cmd.arg("--verify");
            refused(bounded(cmd));
        }
    }
    assert_images_equal(&target, &before);
    assert_eq!(std::fs::read(&source).unwrap(), b"source bytes");
    assert!(!absent.exists());
}

#[cfg(unix)]
fn fifo(path: &Path) {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    // mode_t differs between the two supported Unix platforms.
    #[cfg(target_os = "macos")]
    type Mode = u16;
    #[cfg(not(target_os = "macos"))]
    type Mode = u32;
    extern "C" {
        fn mkfifo(path: *const std::ffi::c_char, mode: Mode) -> std::ffi::c_int;
    }
    let name = CString::new(path.as_os_str().as_bytes()).unwrap();
    // SAFETY: name is NUL-terminated and remains valid throughout the call.
    assert_eq!(unsafe { mkfifo(name.as_ptr(), 0o600) }, 0);
}

#[test]
#[cfg(unix)]
fn a_source_fifo_without_a_writer_is_never_opened() {
    let root = scratch("import-source-fifo");
    let (target, before) = image(&root);
    let source = root.join("source.fifo");
    fifo(&source);
    refused(bounded(import(&target, &source)));
    assert_images_equal(&target, &before);
}

#[test]
#[cfg(unix)]
fn an_image_fifo_without_a_writer_is_never_opened() {
    let root = scratch("import-image-fifo");
    let target = root.join("target.fifo");
    fifo(&target);
    refused(bounded(import(&target, &root.join("missing-source"))));
}

#[test]
fn missing_import_operands_remain_usage_errors() {
    for args in [
        &["import"][..],
        &["import", "-"][..],
        &["import", "--verify"][..],
        &["import", "--no-such-option", "-", "/new"][..],
    ] {
        let out = tool("fs.squashfs")
            .arg("missing.sqfs")
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
        assert!(out.stdout.is_empty());
    }
}
