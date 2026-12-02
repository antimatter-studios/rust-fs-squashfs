//! `read -o`, `xattr -o` and `export` never write over the image they read: not
//! under its own name, not through a link, not through another spelling of its
//! path, and not through the staging file beside the destination. A refusal comes
//! before anything is created or truncated, with status 1, and says that the
//! destination and the image "identify the same file". The unit tier: no fixture,
//! no VM. The committed fixture has no extended attribute, so `xattr -o` is covered
//! for its destination (refused before the attribute is looked up), not its staging.

use crate::cli_support::*;
use crate::common::{assert_images_equal, basic_fixture_path, snapshot_image};
use std::fs;
use std::os::unix::fs::{symlink, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::Output;

const FILE: &str = "/hello.txt";

struct Source {
    dir: PathBuf,
    image: PathBuf,
}

impl Source {
    fn new(tag: &str) -> Source {
        let dir = fs::canonicalize(scratch(tag)).unwrap();
        let image = dir.join("v.sqfs");
        fs::copy(basic_fixture_path(), &image).unwrap();
        Source { dir, image }
    }

    /// What the committed fixture holds at [`FILE`], read through the tool.
    fn content(&self) -> Vec<u8> {
        ok(tool("fs.squashfs").arg(&self.image).args(["read", FILE])).stdout
    }

    fn run(&self, verb: &str, dest: &Path, replace: bool) -> Output {
        let mut cmd = tool("fs.squashfs");
        cmd.arg(&self.image);
        match verb {
            "read" => cmd.args(["read", FILE, "-o"]).arg(dest),
            "xattr" => cmd.args(["xattr", FILE, "user.x", "-o"]).arg(dest),
            _ if replace => cmd.args(["export", "--replace", FILE]).arg(dest),
            _ => cmd.args(["export", FILE]).arg(dest),
        };
        cmd.output().expect("run fs.squashfs")
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn a_destination_that_is_the_image_is_refused() {
    for verb in ["read", "xattr", "export"] {
        let s = Source::new(&format!("out-dest-{verb}"));
        let sym = s.dir.join("sym");
        symlink(&s.image, &sym).unwrap();
        let hard = s.dir.join("hard");
        fs::hard_link(&s.image, &hard).unwrap();
        let respelled = s
            .dir
            .join("..")
            .join(s.dir.file_name().unwrap())
            .join(".")
            .join("v.sqfs");
        let ino = fs::metadata(&s.image).unwrap().ino();
        let before = snapshot_image(&s.image);
        for dest in [&s.image, &sym, &hard, &respelled] {
            for replace in [false, true] {
                let what = format!("{verb} (replace {replace}) to {}", dest.display());
                let out = s.run(verb, dest, replace);
                assert_eq!(out.status.code(), Some(1), "{what}: {}", stderr(&out));
                assert!(
                    stderr(&out).contains("identify the same file"),
                    "{what}: {}",
                    stderr(&out)
                );
                assert_eq!(fs::metadata(&s.image).unwrap().ino(), ino, "{what}");
                assert_images_equal(&s.image, &before);
            }
        }
        assert!(fs::symlink_metadata(&sym).unwrap().is_symlink(), "{verb}");
        assert_eq!(fs::metadata(&hard).unwrap().ino(), ino, "{verb}");
    }
}

#[test]
fn a_staging_name_that_is_taken_is_left_alone() {
    // `xattr -o` stages the same way, but the committed fixture holds no attribute
    // to write: that case needs an image with one (the oracle tier).
    for verb in ["read"] {
        for kind in ["symlink", "hard link", "other file", "dangling symlink"] {
            let s = Source::new(&format!("out-partial-{verb}-{}", kind.replace(' ', "-")));
            let partial = s.dir.join("out.partial");
            let gone = s.dir.join("nothing-here");
            match kind {
                "symlink" => symlink(&s.image, &partial).unwrap(),
                "hard link" => fs::hard_link(&s.image, &partial).unwrap(),
                "dangling symlink" => symlink(&gone, &partial).unwrap(),
                _ => fs::write(&partial, b"another command's").unwrap(),
            }
            let before = snapshot_image(&s.image);
            let out = s.run(verb, &s.dir.join("out"), false);
            let what = format!("{verb} with a {kind} in the way");
            assert_eq!(out.status.code(), Some(1), "{what}: {}", stderr(&out));
            assert!(
                stderr(&out).contains("out.partial"),
                "{what}: {}",
                stderr(&out)
            );
            assert!(!s.dir.join("out").exists(), "{what}: output created");
            assert!(!gone.exists(), "{what}: written through the link");
            assert!(fs::symlink_metadata(&partial).is_ok(), "{what}: removed");
            if kind == "other file" {
                assert_eq!(fs::read(&partial).unwrap(), b"another command's", "{what}");
            }
            assert_images_equal(&s.image, &before);
        }
    }
}

/// `export` stages under a name of its own, exclusively, so a `.partial` beside
/// the destination is not in its way and is not touched.
#[test]
fn export_does_not_stage_through_a_dot_partial_beside_the_destination() {
    for kind in ["symlink", "hard link", "dangling symlink"] {
        let s = Source::new(&format!("out-export-{}", kind.replace(' ', "-")));
        let partial = s.dir.join("out.partial");
        let gone = s.dir.join("nothing-here");
        match kind {
            "symlink" => symlink(&s.image, &partial).unwrap(),
            "hard link" => fs::hard_link(&s.image, &partial).unwrap(),
            _ => symlink(&gone, &partial).unwrap(),
        }
        let before = snapshot_image(&s.image);
        let out = s.run("export", &s.dir.join("out"), false);
        assert!(out.status.success(), "{kind}: {}", stderr(&out));
        assert_eq!(fs::read(s.dir.join("out")).unwrap(), s.content(), "{kind}");
        assert!(!gone.exists(), "{kind}: written through the link");
        assert_images_equal(&s.image, &before);
        assert!(fs::symlink_metadata(&partial).is_ok(), "{kind}: removed");
    }
}

#[test]
fn another_destination_is_still_written_and_replaced() {
    let s = Source::new("out-plain");
    for verb in ["read", "export"] {
        let dest = s.dir.join(format!("out-{verb}"));
        fs::write(&dest, b"old").unwrap();
        let out = s.run(verb, &dest, true);
        assert!(out.status.success(), "{verb}: {}", stderr(&out));
        assert_eq!(fs::read(&dest).unwrap(), s.content(), "{verb}");
        assert!(!s.dir.join(format!("out-{verb}.partial")).exists());
    }
}

/// Naming the image to core (`FileSource::image_path`) makes core probe the host's
/// mounts and take a shared lock on it before the first read, even for stdout, and
/// a probe or lock error stops the export of an image that reads fine. A single-file
/// export checks its destination itself and takes neither, so an image held by a
/// writer exports with nothing said about it.
#[test]
fn a_single_file_export_takes_no_lock_and_probes_nothing() {
    let s = Source::new("out-nolock");
    let held = fs::File::open(&s.image).unwrap();
    held.lock().expect("hold the image as a writer would");
    for dest in ["-", s.dir.join("out").to_str().unwrap()] {
        let out = tool("fs.squashfs")
            .arg(&s.image)
            .args(["export", FILE, dest])
            .output()
            .expect("run fs.squashfs");
        assert!(out.status.success(), "{dest}: {}", stderr(&out));
        assert!(
            !stderr(&out).contains("held by another writer"),
            "{dest}: core locked the image: {}",
            stderr(&out)
        );
    }
    assert_eq!(fs::read(s.dir.join("out")).unwrap(), s.content());
}

/// A staged `DEST.partial` is removed when the rename into DEST fails (DEST is a
/// directory), for `-o` of a file (the committed fixture has no attribute to stage).
#[test]
fn a_failed_rename_leaves_no_staging_file() {
    let s = Source::new("out-rename-read");
    let dest = s.dir.join("out");
    fs::create_dir(&dest).unwrap();
    let out = s.run("read", &dest, false);
    assert_eq!(out.status.code(), Some(1), "read: {}", stderr(&out));
    assert!(
        !s.dir.join("out.partial").exists(),
        "read: out.partial was left behind"
    );
    assert!(dest.is_dir(), "read: the directory was replaced");
}

#[test]
fn a_destination_that_is_a_named_pipe_is_not_replaced() {
    use std::os::unix::fs::FileTypeExt;
    for verb in ["read", "xattr", "export"] {
        let s = Source::new(&format!("out-fifo-{verb}"));
        let pipe = s.dir.join("pipe");
        let made = std::process::Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .unwrap();
        assert!(made.success(), "mkfifo");
        for replace in [false, true] {
            let what = format!("{verb} (replace {replace})");
            let out = s.run(verb, &pipe, replace);
            assert_eq!(out.status.code(), Some(1), "{what}: {}", stderr(&out));
            assert!(
                stderr(&out).contains("not a regular file"),
                "{what}: {}",
                stderr(&out)
            );
            assert!(
                fs::symlink_metadata(&pipe).unwrap().file_type().is_fifo(),
                "{what}: the pipe was replaced"
            );
            assert!(!s.dir.join("pipe.partial").exists(), "{what}");
        }
    }
}
