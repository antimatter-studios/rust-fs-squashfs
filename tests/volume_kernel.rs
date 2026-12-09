//! The volume layer against the kernel: each superblock corruption the
//! volume reports as a fault is one the in-kernel SquashFS driver refuses
//! to mount, and the image it came from mounts.
//!
//! `volume.rs` has the same corruptions over the committed fixture; this
//! is the independent half, on an image `mksquashfs` made.

use crate::common::VolumeWrite;
use crate::common::{self, dir, file, pattern};
use fs_squashfs::Volume;
use fs_squashfs_test_support::{guest_kernel_refusal, guest_kernel_report};

#[test]
fn the_superblock_faults_the_volume_reports_are_ones_the_kernel_refuses() {
    let tree = dir(vec![
        ("small.txt", file(b"small\n")),
        ("big.bin", file(&pattern(300_000))),
    ]);
    let art = common::build_with_mksquashfs("gzip", &tree);
    let size = art.size();

    let intact = Volume::open(art.device()).expect("open");
    assert!(intact.health().opens());
    let report = guest_kernel_report(art.path.to_str().unwrap(), "the intact image");
    assert!(
        report.keys().any(|(_, path)| path.ends_with("big.bin")),
        "the kernel mounted the intact image but listed no big.bin: {report:?}"
    );

    let cases: [(&str, u64, Vec<u8>, &str); 5] = [
        ("magic", 0x00, b"XXXX".to_vec(), "magic"),
        (
            "major version",
            0x1C,
            3u16.to_le_bytes().to_vec(),
            "version_major",
        ),
        ("block_log", 0x16, 25u16.to_le_bytes().to_vec(), "block_log"),
        (
            "compressor",
            0x14,
            99u16.to_le_bytes().to_vec(),
            "compression_id",
        ),
        (
            "bytes_used past the device",
            0x28,
            (size + 4096).to_le_bytes().to_vec(),
            "bytes_used",
        ),
    ];
    for (what, at, value, field) in cases {
        // Each damaged copy sits beside the image, where the kernel in the
        // guest can mount it.
        let damaged = art.copy();
        damaged.write(at, &value);

        let volume = Volume::open(damaged.read_only()).expect("the volume opens");
        let faults = volume.superblock_faults();
        assert_eq!(
            faults.first().map(|f| f.field),
            Some(field),
            "[{what}] {faults:?}"
        );
        assert!(
            !volume.health().opens(),
            "[{what}] the strict open accepted it"
        );

        guest_kernel_refusal(damaged.path().to_str().unwrap(), what);
    }
}
