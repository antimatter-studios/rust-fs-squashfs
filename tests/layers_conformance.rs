//! rust-fs-core's conformance helpers over this crate's layers, on the
//! committed fixture and damaged views of it. The fixture is read from its
//! file; each damaged case is an `Overlay` holding only the bytes it changes.

use crate::common::{basic_big_bin, fixture_device, fixture_len};
use fs_core::layers::conformance::salvage::{
    self as salvage_set, DamagedSource, Evidence, Overlay, SourceDriver,
};
use fs_core::layers::conformance::{self, Expected, Limits};
use fs_core::layers::salvage::DamageKind;
use fs_core::layers::{FileAPI, NodeKind, OpenVolume, VolumeAPI};
use fs_core::BlockRead;
use fs_squashfs::layers::{SquashfsAdapter, SquashfsVolume};
use fs_squashfs::{Superblock, Volume};
use std::sync::Arc;

fn healthy_expected() -> Vec<Expected> {
    vec![
        Expected::file("/hello.txt", b"hi\n"),
        Expected::file("/sub/note.md", b"# note\nsome words here\n"),
        Expected::file("/sub/deep/big.bin", &basic_big_bin()),
        Expected::file("/empty.txt", b""),
        Expected::directory("/sub/deep"),
        Expected::absent("/nope"),
    ]
}

#[test]
fn the_fixture_conforms_on_every_layer() {
    let volume = SquashfsVolume::open(fixture_device()).expect("open");
    assert_eq!(volume.format(), "squashfs");
    conformance::check_healthy(&volume, &healthy_expected(), &Limits::default()).assert_passed();
    conformance::check_files_against_candidates(&volume, &Limits::default()).assert_passed();
}

struct Squashfs;

/// The fixture `base`, read from its file, with `bytes` written over it at
/// `at`.
fn with(base: &Arc<dyn BlockRead>, at: u64, bytes: &[u8]) -> Arc<dyn BlockRead> {
    Arc::new(Overlay::new(Arc::clone(base)).patch(at, bytes.to_vec()))
}

impl SourceDriver for Squashfs {
    type Adapter = SquashfsAdapter;
    type StrictError = String;

    fn salvage(&self, source: &dyn BlockRead) -> SquashfsAdapter {
        let mut bytes = [0u8; 96];
        let _ = source.read_at(0, &mut bytes);
        SquashfsAdapter::new(Superblock::decode(&bytes))
    }

    /// Open strictly, then list every directory and read every file.
    fn strict(&self, source: Arc<dyn BlockRead>) -> Result<(), String> {
        let volume = SquashfsVolume::open(source).map_err(|e| e.to_string())?;
        let mut stack = vec![volume.root().map_err(|e| e.to_string())?];
        while let Some(dir) = stack.pop() {
            for entry in volume.read_dir(&dir).map_err(|e| e.to_string())? {
                match entry.kind {
                    NodeKind::Directory => stack.push(entry.node),
                    NodeKind::File => {
                        volume
                            .copy_to(&entry.node, &mut std::io::sink())
                            .map_err(|e| e.to_string())?;
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    fn healthy(&self) -> Arc<dyn BlockRead> {
        fixture_device()
    }

    fn damaged(&self, healthy: &Arc<dyn BlockRead>) -> Vec<DamagedSource> {
        let intact = Volume::open(Arc::clone(healthy)).unwrap();
        let sb = intact.superblock().clone();
        let inode_block = intact.inode_table().blocks[0].offset;
        let dir_block = intact.directory_table().blocks[0].offset;
        let frag_index = sb.fragment_table_start;
        vec![
            DamagedSource::new(
                "inode table block header zeroed",
                with(healthy, inode_block, &[0, 0]),
                Evidence::Damage(DamageKind::Malformed),
            ),
            DamagedSource::new(
                "directory table block header zeroed",
                with(healthy, dir_block, &[0, 0]),
                Evidence::Damage(DamageKind::Malformed),
            ),
            DamagedSource::new(
                "fragment index pointer outside the image",
                with(healthy, frag_index, &0x10u64.to_le_bytes()),
                Evidence::Damage(DamageKind::Malformed),
            ),
            DamagedSource::new(
                "bytes_used past the device",
                with(healthy, 0x28, &(fixture_len() + 4096).to_le_bytes()),
                Evidence::Damage(DamageKind::Mismatch),
            ),
        ]
    }
}

#[test]
fn the_salvage_set_conforms() {
    // Inodes in one compressed metadata block share its stored extent, so
    // the adapter identifies a candidate by its inode reference
    // (`candidate_id`, rust-fs-core 0.5.1).
    salvage_set::run_sources(&Squashfs).assert_conforms();
}

#[test]
fn a_damaged_copy_conforms_on_the_salvage_path() {
    let image = with(
        &fixture_device(),
        0x28,
        &(fixture_len() + 4096).to_le_bytes(),
    );
    assert!(SquashfsVolume::open(Arc::clone(&image)).is_err());
    let volume = SquashfsVolume::open_for_salvage(image).expect("opens for salvage");
    conformance::check_damaged(&volume, &Limits::default()).assert_passed();
}
