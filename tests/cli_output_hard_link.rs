//! A hard link to the image is the image: `read -o` to one is refused before
//! anything is created, as the image under another name is. No Unix-only call is
//! used here, but no CI job runs these tests on Windows, where the comparison is
//! another one (by the file, through core).

use crate::cli_support::*;
use crate::common::{assert_images_equal, basic_fixture_path, snapshot_image};
use std::fs;

#[test]
fn a_hard_link_to_the_image_is_refused_as_a_destination() {
    let dir = fs::canonicalize(scratch("out-hard-link")).unwrap();
    let image = dir.join("v.sqfs");
    fs::copy(basic_fixture_path(), &image).unwrap();
    let hard = dir.join("hard");
    fs::hard_link(&image, &hard).unwrap();
    let before = snapshot_image(&image);
    let out = tool("fs.squashfs")
        .arg(&image)
        .args(["read", "/hello.txt", "-o"])
        .arg(&hard)
        .output()
        .expect("run fs.squashfs");
    let said = stderr(&out);
    assert_eq!(out.status.code(), Some(1), "{said}");
    assert!(said.contains("identify the same file"), "{said}");
    assert!(!dir.join("hard.partial").exists(), "{said}");
    assert_images_equal(&image, &before);
    assert_images_equal(&hard, &before);
    let _ = fs::remove_dir_all(&dir);
}
