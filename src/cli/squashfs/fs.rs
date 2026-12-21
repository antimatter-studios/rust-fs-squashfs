//! `fs.squashfs <target> <verb>`: an errand inside a SquashFS image,
//! without mounting it.
//!
//! The verbs are the shared set every `fs.<fs>` answers: `ls`, `stat`, `read`, `export`, `xattr`,
//! `get`/`info`, and `import`, `write`, `mkdir`, `rm`, `rmdir`, `mv`, `ln`, `truncate`,
//! `set`, `resize`. SquashFS is a read-only format, so mutations refuse with exit status 3
//! and "SquashFS is read-only": a script moved here from a writable
//! filesystem fails loudly instead of meaning something else.
//!
//! Metadata is JSON (or `--text`); file content is raw bytes. This replaces
//! `lssquashfs`: its `info` is `get`, `cat` is `read`, `readlink` is the
//! `target` of a symlink's `ls` entry, and `ls --recursive` walks a tree
//! within explicit depth and entry bounds.

use std::collections::HashSet;
use std::ffi::OsString;
use std::io::Write;
use std::sync::Arc;

use clap::{value_parser, Arg, ArgAction, ArgMatches, Command as Cmd};

use fs_core::cli::listing::{bound_reached, recursive_args, ListBounds};
use fs_core::cli::{transfer, CliError, Json, Outcome, Tool};
use fs_core::{BlockRead, FileDevice, OwnedSlice};
use fs_squashfs::{CompressorOptions, FileType, Filesystem, Inode};

pub const TOOL: Tool = Tool {
    name: "fs.squashfs",
    verb: "fs",
    section: 1,
    usage_exit: fs_core::cli::output::EXIT_USAGE,
    about: "List, read and inspect a SquashFS image without mounting it",
    command,
    run,
};

/// The canonical keys every `fs.<fs>` answers, in the shared order.
/// SquashFS's own are nested under `squashfs`.
pub const KEYS: &[&str] = &[
    "fs",
    "label",
    "total_bytes",
    "free_bytes",
    "block_size",
    "dirty",
    "squashfs",
];

/// What every verb that would change the image answers.
const READ_ONLY: &str = "SquashFS is read-only";

/// The superblock's flag bits, by the names squashfs-tools gives them.
const FLAGS: &[(u16, &str)] = &[
    (0x0001, "uncompressed_inodes"),
    (0x0002, "uncompressed_data"),
    (0x0004, "check"),
    (0x0008, "uncompressed_fragments"),
    (0x0010, "no_fragments"),
    (0x0020, "always_fragments"),
    (0x0040, "duplicates"),
    (0x0080, "exportable"),
    (0x0100, "uncompressed_xattrs"),
    (0x0200, "no_xattrs"),
    (0x0400, "compressor_options"),
    (0x0800, "uncompressed_ids"),
];

fn command() -> Cmd {
    Cmd::new("fs.squashfs")
        .about("List, read and inspect a SquashFS image without mounting it")
        .long_about(
            "Work inside a SquashFS image directly: no mount, no kernel driver.\n\n\
             An escape hatch for an errand (get a file out, see what is in it, check how \
             it was built), not a place to do real filesystem work: for that, mount it.\n\n\
             Metadata is JSON on stdout (--text for people); `read` and `xattr PATH NAME` \
             write raw bytes. A failure is {\"error\": \"...\", \"code\": N} on stderr, N being the \
             exit status: 1 failed, 2 wrong command line, 3 SquashFS cannot do that (it is \
             read-only).",
        )
        .arg(
            Arg::new("target")
                .value_name("TARGET")
                .help("The image file or device")
                .value_parser(value_parser!(OsString))
                .required(true),
        )
        .arg(
            Arg::new("offset")
                .long("offset")
                .value_name("BYTES")
                .help("Where the filesystem starts in TARGET, for one embedded in a larger image")
                .value_parser(value_parser!(u64))
                .global(true),
        )
        .args(fs_core::cli::format_args().map(|a| a.global(true)))
        .subcommand_required(true)
        .subcommand(
            Cmd::new("ls")
                .about("List a directory: name, type, size, mode, mtime (and a symlink's target)")
                .args(recursive_args())
                .arg(
                    Arg::new("path")
                        .value_name("PATH")
                        .default_value("/")
                        .value_parser(value_parser!(OsString)),
                )
                .after_help(
                    "Examples:\n  fs.squashfs rootfs.sqfs ls /etc\n  \
                     fs.squashfs rootfs.sqfs ls / | jq -r '.[].name'\n  \
                     fs.squashfs rootfs.sqfs ls /bin/sh | jq -r '.[0].target'\n  \
                     fs.squashfs rootfs.sqfs ls --text /\n  \
                     fs.squashfs rootfs.sqfs ls -R --max-depth 8 --limit 1000 /etc\n\n\
                     Recursive entries add volume-absolute path and depth. The starting \
                     directory is omitted; a starting file or symlink has depth 0. A repeated \
                     directory inode is listed with revisited: true and not entered. If another \
                     entry would exceed either bound, or a directory cannot be read, the \
                     collected prefix stays on stdout and an error names the bound or path \
                     on stderr (exit 1). Exact fits succeed; zero allows no entries or depth.",
                ),
        )
        .subcommand(
            Cmd::new("stat")
                .about("Report one path: identity, type, mode, owner, links, sizes and stored time")
                .arg(
                    Arg::new("path")
                        .value_name("PATH")
                        .required(true)
                        .value_parser(value_parser!(OsString)),
                )
                .after_help(
                    "Examples:\n  fs.squashfs rootfs.sqfs stat /etc/hostname\n  \
                     fs.squashfs rootfs.sqfs stat /var/log | jq .nlink\n  \
                     fs.squashfs rootfs.sqfs stat --text /bin/sh\n\n\
                     A symlink is reported, not followed. SquashFS stores only mtime, as \
                     whole seconds since the epoch. Other times, nanoseconds and allocated_bytes \
                     are null: the format stores no per-file allocation total. Raw inode type, \
                     fragment index/offset, block count and xattr index are under squashfs; \
                     inapplicable fields are null.",
                ),
        )
        .subcommand(
            Cmd::new("read")
                .about("Write a file's bytes to stdout, or to a file with -o")
                .arg(
                    Arg::new("path")
                        .value_name("PATH")
                        .required(true)
                        .value_parser(value_parser!(OsString)),
                )
                .arg(
                    Arg::new("output")
                        .short('o')
                        .long("output")
                        .value_name("FILE")
                        .value_parser(value_parser!(OsString))
                        .help("Write here instead of stdout"),
                )
                .after_help(
                    "Examples:\n  fs.squashfs rootfs.sqfs read /etc/hostname\n  \
                     fs.squashfs rootfs.sqfs read /var/log/syslog | grep -i error\n  \
                     fs.squashfs rootfs.sqfs read /backup.tar -o backup.tar",
                ),
        )
        .subcommand(
            Cmd::new("export")
                .about("Copy a regular file, or with --recursive a directory tree")
                .args(transfer::export_args_with_times())
                .after_help(
                    "Examples:\n  fs.squashfs rootfs.sqfs export /backup.tar backup.tar\n  \
                     fs.squashfs rootfs.sqfs export --replace /etc/hostname hostname\n  \
                     fs.squashfs rootfs.sqfs export /backup.tar - | tar tf -\n  \
                     fs.squashfs rootfs.sqfs export --recursive /etc etc\n  \
                     fs.squashfs rootfs.sqfs export --recursive --preserve=links,times /etc etc\n\n\
                     Files are copied in fixed chunks. A local destination is published only \
                     when complete; an existing name is refused unless --replace is given. \
                     The report includes the byte count and SHA-256; DEST - writes only raw \
                     bytes to stdout. Without --recursive directories, symlinks and special \
                     files are refused.\n\n\
                     Recursive export uses the shared tree transfer and reports every item. \
                     Existing directories are merged into; existing files require --replace. \
                     --max-depth bounds the walk. Special files are skipped. Symlinks require \
                     --preserve=links, which recreates their targets without following them \
                     and copies each regular inode once. --preserve=times sets the \
                     modification time SquashFS stores, in whole seconds; it stores no access \
                     time, and the report says so. Symlink times are not set. --verify reads \
                     each staged file back before publication.",
                ),
        )
        .subcommand(
            refused_command(
                "import",
                "fs.squashfs rootfs.sqfs import hostname /etc/hostname\n  \
                 fs.squashfs rootfs.sqfs import - /backup.tar < backup.tar\n  \
                 fs.squashfs rootfs.sqfs import --replace hostname /etc/hostname\n  \
                 fs.squashfs rootfs.sqfs import --verify hostname /etc/hostname",
            )
            .long_about(
                "Refused: SquashFS is read-only. Import answers exit 3 before opening \
                 the image or source file, or reading stdin.",
            )
            .arg(
                Arg::new("source")
                    .value_name("SOURCE")
                    .required(true)
                    .value_parser(value_parser!(OsString))
                    .help("The local source file, or - for stdin; neither is read"),
            )
            .arg(mutation_path())
            .arg(
                Arg::new("replace")
                    .long("replace")
                    .action(ArgAction::SetTrue)
                    .help("Ask to replace PATH; SquashFS still refuses import"),
            )
            .arg(
                Arg::new("verify")
                    .long("verify")
                    .action(ArgAction::SetTrue)
                    .help("Ask to read the import back; SquashFS still refuses import"),
            ),
        )
        .subcommand(
            Cmd::new("xattr")
                .about("List a path's extended attributes, or write one value's raw bytes")
                .arg(mutation_path())
                .arg(
                    Arg::new("name")
                        .value_name("NAME")
                        .value_parser(value_parser!(OsString)),
                )
                .arg(
                    Arg::new("output")
                        .short('o')
                        .long("output")
                        .value_name("FILE")
                        .value_parser(value_parser!(OsString))
                        .requires("name")
                        .help("Write the named attribute's value here instead of stdout"),
                )
                .after_help(
                    "Examples:\n  fs.squashfs rootfs.sqfs xattr /etc/hostname\n  \
                     fs.squashfs rootfs.sqfs xattr --text /etc/hostname\n  \
                     fs.squashfs rootfs.sqfs xattr /bin/tool security.capability -o caps.bin\n\n\
                     Without NAME, report name and size, sorted by name bytes. Non-UTF-8 \
                     names are shown lossily with exact bytes in name_hex. --text lists \
                     size, a tab and name. With NAME, write raw bytes even with --text; \
                     an empty value succeeds, a missing attribute fails (exit 1). A symlink \
                     is inspected without following it. -o uses FILE.partial and renames \
                     on success, as read does. Attributes cannot be set or removed.",
                ),
        )
        .subcommand(
            refused_command(
                "write",
                "fs.squashfs rootfs.sqfs write /etc/hostname < hostname\n  \
                 fs.squashfs rootfs.sqfs write /log --at 1024 < chunk",
            )
            .arg(mutation_path())
            .arg(
                Arg::new("at")
                    .long("at")
                    .value_name("BYTES")
                    .value_parser(value_parser!(u64))
                    .help("Position inside the file, not the filesystem's --offset in TARGET"),
            )
            .arg(
                Arg::new("atomic")
                    .long("atomic")
                    .action(ArgAction::SetTrue)
                    .help("Request atomic replacement (refused because SquashFS is read-only)"),
            ),
        )
        .subcommand(
            refused_command(
                "mkdir",
                "fs.squashfs rootfs.sqfs mkdir /backup\n  \
                 fs.squashfs rootfs.sqfs mkdir --parents /backup/2026",
            )
            .arg(mutation_path())
            .arg(
                Arg::new("parents")
                    .long("parents")
                    .short('p')
                    .action(ArgAction::SetTrue)
                    .help("Create missing parent directories too"),
            ),
        )
        .subcommand(
            refused_command("rm", "fs.squashfs rootfs.sqfs rm /notes.txt").arg(mutation_path()),
        )
        .subcommand(
            refused_command("rmdir", "fs.squashfs rootfs.sqfs rmdir /backup").arg(mutation_path()),
        )
        .subcommand(
            refused_command(
                "mv",
                "fs.squashfs rootfs.sqfs mv /notes.txt /archive/notes.txt",
            )
            .arg(
                Arg::new("source")
                    .value_name("SOURCE")
                    .required(true)
                    .value_parser(value_parser!(OsString)),
            )
            .arg(mutation_path()),
        )
        .subcommand(
            refused_command(
                "ln",
                "fs.squashfs rootfs.sqfs ln /notes.txt /also-notes.txt\n  \
                 fs.squashfs rootfs.sqfs ln -s ../etc/hostname /hostname",
            )
            .arg(
                Arg::new("symbolic")
                    .short('s')
                    .long("symbolic")
                    .action(ArgAction::SetTrue)
                    .help("Make a symbolic link whose target is TARGET, as given"),
            )
            .arg(
                Arg::new("target")
                    .value_name("TARGET")
                    .required(true)
                    .value_parser(value_parser!(OsString)),
            )
            .arg(mutation_path()),
        )
        .subcommand(
            refused_command(
                "truncate",
                "fs.squashfs rootfs.sqfs truncate /log.txt 0\n  \
                 fs.squashfs rootfs.sqfs truncate /sparse.img 1073741824",
            )
            .arg(mutation_path())
            .arg(
                Arg::new("size")
                    .value_name("BYTES")
                    .required(true)
                    .value_parser(value_parser!(u64)),
            ),
        )
        .subcommand(key_command(
            "get",
            "Report the filesystem's properties, or one of them",
        ))
        .subcommand(key_command(
            "info",
            "The same as get: every property, or one of them",
        ))
        .subcommand(
            Cmd::new("set")
                .about("Refused: SquashFS is read-only")
                .arg(Arg::new("key").value_name("KEY").required(true))
                .arg(Arg::new("value").value_name("VALUE").required(true))
                .after_help(
                    "Examples:\n  fs.squashfs rootfs.sqfs set label BACKUP\n\n\
                     Answers `SquashFS is read-only` (exit 3). The format has no label at \
                     all: `get label` is null.",
                ),
        )
        .subcommand(
            Cmd::new("resize")
                .about("Refused: SquashFS is read-only")
                .arg(Arg::new("size").value_name("SIZE").required(true))
                .arg(
                    Arg::new("force")
                        .long("force")
                        .action(ArgAction::SetTrue)
                        .help("Do it without asking"),
                )
                .after_help(
                    "Examples:\n  fs.squashfs rootfs.sqfs resize 1G --force\n\n\
                     Answers `SquashFS is read-only` (exit 3).",
                ),
        )
        .after_help(
            "Examples:\n  fs.squashfs rootfs.sqfs ls /\n  \
             fs.squashfs rootfs.sqfs read /etc/fstab > fstab\n  \
             fs.squashfs rootfs.sqfs get squashfs.compression --text\n  \
             fs.squashfs --offset 1048576 firmware.bin info",
        )
}

fn refused_command(name: &'static str, examples: &'static str) -> Cmd {
    Cmd::new(name)
        .about("Refused: SquashFS is read-only")
        .after_help(format!(
            "Examples:\n  {examples}\n\n\
             Answers `SquashFS is read-only` (exit 3) before opening the image or reading \
             stdin. Rebuild the image with mksquashfs instead."
        ))
}

fn mutation_path() -> Arg {
    Arg::new("path")
        .value_name("PATH")
        .required(true)
        .value_parser(value_parser!(OsString))
}

fn key_command(name: &'static str, about: &'static str) -> Cmd {
    Cmd::new(name)
        .about(about)
        .arg(
            Arg::new("key")
                .value_name("KEY")
                .help(format!("One of: {} (or squashfs.<field>)", KEYS.join(", "))),
        )
        .after_help(format!(
            "Examples:\n  fs.squashfs rootfs.sqfs {name}\n  \
             fs.squashfs rootfs.sqfs {name} block_size --text\n  \
             fs.squashfs rootfs.sqfs {name} squashfs.compression"
        ))
}

fn run(matches: &ArgMatches) -> Result<Outcome, CliError> {
    let target = matches
        .get_one::<OsString>("target")
        .expect("clap requires the target");
    let (verb, sub) = matches.subcommand().expect("clap requires a verb");
    let offset = sub
        .get_one::<u64>("offset")
        .or_else(|| matches.get_one::<u64>("offset"))
        .copied()
        .unwrap_or(0);
    match verb {
        "ls" if sub.get_flag("recursive") => {
            ls_recursive(&open(target, offset)?, path_arg(sub), sub)
        }
        "ls" => ls(&open(target, offset)?, path_arg(sub)),
        "stat" => stat(&open(target, offset)?, path_arg(sub)),
        "read" => {
            let image = ImageGuard::hold(target);
            if let Some(file) = sub.get_one::<OsString>("output") {
                image.refuse(std::path::Path::new(file))?;
            }
            read(
                &open(target, offset)?,
                &image,
                path_arg(sub),
                sub.get_one("output"),
            )
        }
        "export" => {
            let request = transfer::ExportRequest::from_matches(sub)?;
            let tree = transfer::TreeOptions::from_matches(sub)?;
            // A single file is checked here, before anything is staged, and not by
            // naming the image to core: that makes core lock the image and probe the
            // host's mounts first, and a failure of either would stop an export of a
            // readable image, stdout included. (A tree export names it already.)
            let image = ImageGuard::hold(target);
            if !tree.recursive {
                if let transfer::Output::File(dest) = &request.output {
                    image.refuse(dest)?;
                }
            }
            let fs = open(target, offset)?;
            // Export reads each file once, in order: earlier decompressed
            // data blocks are never read again.
            fs.set_data_cache_capacity(0);
            if tree.recursive {
                transfer::export_tree_with_times(
                    &request,
                    &mut TreeExport {
                        fs: &fs,
                        image: std::path::Path::new(target),
                        last: None,
                    },
                    tree,
                    transfer::LinkOptions::from_matches(sub)?,
                    transfer::TimeOptions::from_matches(sub)?,
                )
            } else {
                export(&fs, &request, transfer::ExportOptions::from_matches(sub)?)
            }
        }
        "xattr" => {
            let image = ImageGuard::hold(target);
            if let Some(file) = sub.get_one::<OsString>("output") {
                image.refuse(std::path::Path::new(file))?;
            }
            xattr(&open(target, offset)?, &image, path_arg(sub), sub)
        }
        "get" | "info" => get(
            &open(target, offset)?,
            sub.get_one::<String>("key").map(String::as_str),
        ),
        // Refused before the image or import source is opened, or stdin is
        // read: nothing about the target can change the answer. An image is
        // built, never edited, so import refuses as the mutations do.
        "import" | "write" | "mkdir" | "rm" | "rmdir" | "mv" | "ln" | "truncate" | "set"
        | "resize" => Err(CliError::refused(format!(
            "{verb}: {READ_ONLY}; rebuild the image with mksquashfs instead"
        ))),
        other => unreachable!("clap knows no verb {other}"),
    }
}

fn path_arg(sub: &ArgMatches) -> &[u8] {
    let path = sub
        .get_one::<OsString>("path")
        .expect("clap requires or defaults the path");
    os_bytes(path)
}

#[cfg(unix)]
fn os_bytes(s: &OsString) -> &[u8] {
    use std::os::unix::ffi::OsStrExt;
    s.as_bytes()
}

#[cfg(not(unix))]
fn os_bytes(s: &OsString) -> &[u8] {
    s.to_str().map(str::as_bytes).unwrap_or_default()
}

fn show(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Open `target` read-only, `offset` bytes in, as a SquashFS image.
fn open(target: &OsString, offset: u64) -> Result<Filesystem, CliError> {
    let name = target.to_string_lossy();
    let file = FileDevice::open(std::path::Path::new(target))
        .map_err(|e| CliError::failed(format!("open {name}: {e}")))?;
    let size = file.size_bytes();
    let dev: Arc<dyn BlockRead> = if offset == 0 {
        Arc::new(file)
    } else if offset >= size {
        return Err(CliError::failed(format!(
            "--offset {offset} is past the end of {name} ({size} bytes)"
        )));
    } else {
        Arc::new(OwnedSlice::new(Arc::new(file), offset, size - offset))
    };
    Filesystem::open(dev)
        .map_err(|e| CliError::failed(format!("{name} is not a readable SquashFS image: {e}")))
}

/// A library error about `what`. A name a path lookup does not find is
/// the CLI contract's `not_found` kind, still exit 1, which a script
/// matches whatever the message says; every other error is a plain failure.
fn squashfs_error(what: &[u8], e: fs_squashfs::Error) -> CliError {
    let message = format!("{}: {e}", show(what));
    match e {
        fs_squashfs::Error::NotFound => CliError::not_found(message),
        _ => CliError::failed(message),
    }
}

fn type_name(t: FileType) -> &'static str {
    match t {
        FileType::RegFile => "file",
        FileType::Dir => "dir",
        FileType::Symlink => "symlink",
        FileType::CharDev => "char",
        FileType::BlockDev => "block",
        FileType::Fifo => "fifo",
        FileType::Socket => "socket",
        FileType::Unknown => "unknown",
    }
}

fn type_char(t: &str) -> char {
    match t {
        "file" => '-',
        "dir" => 'd',
        "symlink" => 'l',
        "char" => 'c',
        "block" => 'b',
        "fifo" => 'p',
        "socket" => 's',
        _ => '?',
    }
}

/// One `ls` entry: the fields every `fs.<fs>` reports, typed the same way
/// everywhere -- name (string), type (string), size (number), mode (octal
/// string), mtime (seconds since the epoch, number), inode (number), and
/// target (string) for a symlink. A name that is not UTF-8 is shown
/// lossily, with its exact bytes in `name_hex`. A device carries its
/// `major` and `minor` too, which is what `ls -l` shows in place of a size.
fn entry(name: &[u8], inode: &Inode) -> Json {
    let kind = inode.file_type();
    let mut fields = vec![("name", Json::from(show(name)))];
    if std::str::from_utf8(name).is_err() {
        fields.push((
            "name_hex",
            Json::from(name.iter().map(|b| format!("{b:02x}")).collect::<String>()),
        ));
    }
    fields.extend([
        ("type", Json::from(type_name(kind))),
        ("size", Json::from(inode.file_size)),
        (
            "mode",
            Json::from(format!("{:04o}", inode.permissions & 0o7777)),
        ),
        ("mtime", Json::from(inode.mtime)),
        ("inode", Json::from(inode.inode_number)),
    ]);
    match kind {
        FileType::Symlink => fields.push(("target", Json::from(show(&inode.symlink_target)))),
        FileType::CharDev | FileType::BlockDev => fields.extend([
            ("major", Json::from(inode.rdev_major())),
            ("minor", Json::from(inode.rdev_minor())),
        ]),
        _ => {}
    }
    Json::object(fields)
}

fn entry_text(e: &Json) -> String {
    let field = |k: &str| e.get(k).map(Json::to_text).unwrap_or_default();
    let mut line = format!(
        "{}{} {:>12} {}",
        type_char(&field("type")),
        field("mode"),
        field("size"),
        e.get("path")
            .map(Json::to_text)
            .unwrap_or_else(|| field("name"))
    );
    if let Some(target) = e.get("target") {
        line.push_str(&format!(" -> {}", target.to_text()));
    }
    if e.get("revisited") == Some(&Json::Bool(true)) {
        line.push_str(" [revisited]");
    }
    line
}

fn ls(fs: &Filesystem, path: &[u8]) -> Result<Outcome, CliError> {
    let inode = fs
        .lookup_path_bytes(path)
        .map_err(|e| squashfs_error(path, e))?;
    let entries = if inode.is_dir() {
        let mut listed = Vec::new();
        for d in fs.read_dir(&inode).map_err(|e| squashfs_error(path, e))? {
            let child = fs.read_inode(d.inode_ref).map_err(|e| {
                let mut full = path.to_vec();
                if !full.ends_with(b"/") {
                    full.push(b'/');
                }
                full.extend_from_slice(&d.name);
                squashfs_error(&full, e)
            })?;
            listed.push(entry(&d.name, &child));
        }
        listed
    } else {
        let name = path
            .rsplit(|b| *b == b'/')
            .find(|s| !s.is_empty())
            .unwrap_or(path);
        vec![entry(name, &inode)]
    };
    let text = entries
        .iter()
        .map(entry_text)
        .collect::<Vec<_>>()
        .join("\n");
    Ok(Outcome::report(Json::Arr(entries)).with_text(text))
}

fn recursive_entry(path: &[u8], depth: u64, inode: &Inode, revisited: bool) -> Json {
    let name = path.rsplit(|b| *b == b'/').next().unwrap_or(path);
    let Json::Obj(mut fields) = entry(name, inode) else {
        unreachable!()
    };
    fields.push(("path".into(), Json::from(show(path))));
    if std::str::from_utf8(path).is_err() {
        fields.push((
            "path_hex".into(),
            Json::from(path.iter().map(|b| format!("{b:02x}")).collect::<String>()),
        ));
    }
    fields.push(("depth".into(), Json::from(depth)));
    if revisited {
        fields.push(("revisited".into(), Json::from(true)));
    }
    Json::Obj(fields)
}

/// The stack holds directory iterators, not Rust call frames, so even a
/// caller-supplied large depth bound cannot overflow the process stack.
fn ls_recursive(fs: &Filesystem, path: &[u8], sub: &ArgMatches) -> Result<Outcome, CliError> {
    let inode = fs
        .lookup_path_bytes(path)
        .map_err(|e| squashfs_error(path, e))?;
    let ListBounds { max_depth, limit } = ListBounds::from_matches(sub);
    let mut full = Vec::new();
    for component in path.split(|b| *b == b'/').filter(|c| !c.is_empty()) {
        full.push(b'/');
        full.extend_from_slice(component);
    }
    if full.is_empty() {
        full.push(b'/');
    }
    let mut entries = Vec::new();
    let result = (|| {
        if !inode.is_dir() {
            if limit == 0 {
                return Err(bound_reached("--limit", limit, &show(&full)));
            }
            entries.push(recursive_entry(&full, 0, &inode, false));
            return Ok(());
        }
        let children = |node: &Inode, at: &[u8]| {
            let mut children = fs.read_dir(node).map_err(|e| squashfs_error(at, e))?;
            children.sort_by(|a, b| a.name.cmp(&b.name));
            Ok::<_, CliError>(children.into_iter())
        };
        let mut visited = HashSet::from([inode.inode_number]);
        let first = children(&inode, &full)?;
        let mut stack = vec![(full, 0u64, first)];
        while let Some((parent, parent_depth, children_iter)) = stack.last_mut() {
            let Some(child) = children_iter.next() else {
                stack.pop();
                continue;
            };
            let mut full = parent.clone();
            if !full.ends_with(b"/") {
                full.push(b'/');
            }
            full.extend_from_slice(&child.name);
            let depth = *parent_depth + 1;
            if entries.len() as u64 >= limit {
                return Err(bound_reached("--limit", limit, &show(&full)));
            }
            if depth > max_depth {
                return Err(bound_reached("--max-depth", max_depth, &show(&full)));
            }
            let inode = fs
                .read_inode(child.inode_ref)
                .map_err(|e| squashfs_error(&full, e))?;
            let revisited = inode.is_dir() && !visited.insert(inode.inode_number);
            entries.push(recursive_entry(&full, depth, &inode, revisited));
            if inode.is_dir() && !revisited {
                let next = children(&inode, &full)?;
                stack.push((full, depth, next));
            }
        }
        Ok(())
    })();
    let text = entries
        .iter()
        .map(entry_text)
        .collect::<Vec<_>>()
        .join("\n");
    let report = Outcome::report(Json::Arr(entries)).with_text(text);
    match result {
        Ok(()) => Ok(report),
        Err(error) => {
            // Outcome carries one stream; emit the partial report through
            // the shared renderer, then let the caller render the error.
            let format = fs_core::cli::Format::of(sub, &std::env::args_os().collect::<Vec<_>>());
            let partial = fs_core::cli::output::render("fs.squashfs", format, Ok(report));
            std::io::stdout()
                .lock()
                .write_all(partial.stdout.as_bytes())
                .map_err(|e| CliError::failed(format!("write: {e}")))?;
            Err(error)
        }
    }
}

/// The shared stat fields, then the inode's SquashFS layout. Fragments
/// can be shared and compressed: no per-file allocation total is stored.
/// Neither that total nor unstored times or nanoseconds are invented.
fn stat(fs: &Filesystem, path: &[u8]) -> Result<Outcome, CliError> {
    let inode = fs
        .lookup_path_bytes(path)
        .map_err(|e| squashfs_error(path, e))?;
    let uid = fs
        .resolve_uid(inode.uid_idx)
        .map_err(|e| squashfs_error(path, e))?;
    let gid = fs
        .resolve_gid(inode.gid_idx)
        .map_err(|e| squashfs_error(path, e))?;
    let kind = inode.file_type();
    let mut fields = vec![("path", Json::from(show(path)))];
    if std::str::from_utf8(path).is_err() {
        fields.push((
            "path_hex",
            Json::from(path.iter().map(|b| format!("{b:02x}")).collect::<String>()),
        ));
    }
    fields.extend([
        ("inode", Json::from(inode.inode_number)),
        ("type", Json::from(type_name(kind))),
        (
            "mode",
            Json::from(format!("{:04o}", inode.permissions & 0o7777)),
        ),
        ("uid", Json::from(uid)),
        ("gid", Json::from(gid)),
        ("nlink", Json::from(inode.nlink)),
        ("size", Json::from(inode.file_size)),
        ("allocated_bytes", Json::Null),
        ("atime", Json::Null),
        ("atime_nsec", Json::Null),
        ("mtime", Json::from(i64::from(inode.mtime))),
        ("mtime_nsec", Json::Null),
        ("ctime", Json::Null),
        ("ctime_nsec", Json::Null),
        ("btime", Json::Null),
        ("btime_nsec", Json::Null),
    ]);
    match kind {
        FileType::Symlink => fields.push(("target", Json::from(show(&inode.symlink_target)))),
        FileType::CharDev | FileType::BlockDev => fields.extend([
            ("major", Json::from(inode.rdev_major())),
            ("minor", Json::from(inode.rdev_minor())),
        ]),
        _ => {}
    }
    fields.push((
        "squashfs",
        Json::object([
            ("inode_type", Json::from(inode.inode_type)),
            (
                "fragment_index",
                Json::from(inode.has_fragment().then_some(inode.fragment_index)),
            ),
            (
                "fragment_offset",
                Json::from(inode.has_fragment().then_some(inode.fragment_offset)),
            ),
            (
                "block_count",
                Json::from(
                    inode
                        .is_regular_file()
                        .then_some(inode.block_sizes.len() as u64),
                ),
            ),
            (
                "xattr_index",
                Json::from(inode.has_xattrs().then_some(inode.xattr_index)),
            ),
        ]),
    ));
    Ok(Outcome::report(Json::object(fields)))
}

/// Stream a regular file's bytes. Each chunk is read before it is
/// written, so a file whose blocks turn out unreadable part-way stops with
/// status 1; everything that can be refused up front (no such path, a
/// directory, a symlink, a device) is refused before a byte is written.
/// `-o FILE` writes `FILE.partial` and renames it, so FILE is never left
/// half written.
fn read(
    fs: &Filesystem,
    image: &ImageGuard,
    path: &[u8],
    output: Option<&OsString>,
) -> Result<Outcome, CliError> {
    let inode = fs
        .lookup_path_bytes(path)
        .map_err(|e| squashfs_error(path, e))?;
    match inode.file_type() {
        FileType::RegFile => {}
        FileType::Dir => {
            return Err(CliError::failed(format!("{}: is a directory", show(path))));
        }
        FileType::Symlink => {
            return Err(CliError::failed(format!(
                "{}: is a symlink to {}; read the target instead",
                show(path),
                show(&inode.symlink_target)
            )));
        }
        _ => {
            return Err(CliError::failed(format!(
                "{}: not a regular file",
                show(path)
            )));
        }
    }
    const CHUNK: usize = 1 << 20;
    let size = inode.file_size;
    let mut buf = vec![0u8; CHUNK.min(size.try_into().unwrap_or(CHUNK))];
    let mut copy = |sink: &mut dyn Write| -> Result<(), CliError> {
        let mut offset = 0u64;
        while offset < size {
            let want = buf
                .len()
                .min((size - offset).try_into().unwrap_or(usize::MAX));
            let got = fs
                .read_file(&inode, offset, &mut buf[..want])
                .map_err(|e| squashfs_error(path, e))?;
            if got == 0 {
                return Err(CliError::failed(format!(
                    "{}: short read at byte {offset} of {size}",
                    show(path)
                )));
            }
            sink.write_all(&buf[..got])
                .map_err(|e| CliError::failed(format!("write: {e}")))?;
            offset += got as u64;
        }
        sink.flush()
            .map_err(|e| CliError::failed(format!("write: {e}")))
    };
    match output {
        None => copy(&mut std::io::stdout().lock())?,
        Some(file) => {
            let dest = std::path::Path::new(file);
            let (mut f, partial) = create_staging(dest)?;
            if let Err(e) = copy(&mut f) {
                drop(f);
                let _ = std::fs::remove_file(&partial);
                return Err(e);
            }
            // Once more, just before the name is taken: the check at the start was
            // a while ago. A staged file never outlives a refusal or a failed rename.
            let renamed = image.refuse(dest).and_then(|()| {
                std::fs::rename(&partial, dest)
                    .map_err(|e| CliError::failed(format!("rename to {}: {e}", dest.display())))
            });
            if let Err(e) = renamed {
                let _ = std::fs::remove_file(&partial);
                return Err(e);
            }
        }
    }
    Ok(Outcome::done())
}

/// The image, held open from before the driver opens it, so that what a destination
/// is compared with is the identity of an open handle (device and inode), not a path
/// that can be swapped for a link afterwards. A destination that is the image, under
/// its own name, through a symlink or hard link, or by another spelling, is refused
/// with core's wording and exit 1, before anything is created or truncated, and
/// again just before a staged file is renamed into place.
///
/// NOT COVERED: the image path itself being swapped between this open and the
/// driver's own open of it, a destination swapped in the instant between the second
/// check and the rename, and another process changing the image or the directory
/// while this one runs.
struct ImageGuard {
    shown: std::path::PathBuf,
    held: Option<(std::fs::File, std::fs::Metadata)>,
}

impl ImageGuard {
    /// Open the image read-only and keep it. An image that cannot be opened is
    /// reported by the driver's own open, so nothing is refused here.
    fn hold(image: &OsString) -> ImageGuard {
        let shown = std::path::PathBuf::from(image);
        let held = std::fs::File::open(&shown)
            .and_then(|file| file.metadata().map(|meta| (file, meta)))
            .ok();
        ImageGuard { shown, held }
    }

    fn refuse(&self, dest: &std::path::Path) -> Result<(), CliError> {
        let Some((_, image)) = &self.held else {
            return Ok(());
        };
        let Ok(local) = std::fs::metadata(dest) else {
            // Not there yet: a file that does not exist cannot be the image.
            return Ok(());
        };
        // By the file, not by its spelling: a hard link has another canonical path, and
        // core compares the files themselves.
        #[cfg(not(unix))]
        {
            let _ = (image, &local);
            transfer::refuse_image_alias(&self.shown, dest)
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::{FileTypeExt, MetadataExt};
            let device_kind = (image.file_type().is_block_device()
                && local.file_type().is_block_device())
                || (image.file_type().is_char_device() && local.file_type().is_char_device());
            let same = (image.dev() == local.dev() && image.ino() == local.ino())
                || (device_kind && image.rdev() == local.rdev());
            if same {
                return Err(CliError::failed(format!(
                    "image {} and local path {} identify the same file or device",
                    self.shown.display(),
                    dest.display()
                )));
            }
            // A named pipe, socket or device node is not a file to publish over: the
            // rename would replace the node itself.
            let kind = local.file_type();
            if kind.is_fifo() || kind.is_socket() || kind.is_block_device() || kind.is_char_device()
            {
                return Err(CliError::failed(format!(
                    "{}: is a named pipe, socket or device, not a regular file, so it is not \
                     replaced; give another destination",
                    dest.display()
                )));
            }
            Ok(())
        }
    }
}

/// Create `DEST.partial` for the bytes of an `-o`, exclusively: a name that is
/// already there, a file, a symlink or a hard link to anything, is left as it is
/// and the command stops, so the staging file can never be one that empties
/// another file.
fn create_staging(dest: &std::path::Path) -> Result<(std::fs::File, std::path::PathBuf), CliError> {
    let mut partial = dest.as_os_str().to_owned();
    partial.push(".partial");
    let partial = std::path::PathBuf::from(partial);
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&partial)
    {
        Ok(file) => Ok((file, partial)),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(CliError::failed(format!(
            "{}: already exists, so it is not overwritten; remove it if it is a leftover, \
             and run again",
            partial.display()
        ))),
        Err(e) => Err(CliError::failed(format!(
            "create {}: {e}",
            partial.display()
        ))),
    }
}

/// SquashFS supplies positioned reads; core owns copying and publication.
struct ExportSource<'a> {
    fs: &'a Filesystem,
    inode: Inode,
    path: &'a [u8],
}

impl transfer::FileSource for ExportSource<'_> {
    fn size(&self) -> u64 {
        self.inode.file_size
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<usize, CliError> {
        self.fs
            .read_file(&self.inode, offset, buf)
            .map_err(|e| squashfs_error(self.path, e))
    }
}

fn export(
    fs: &Filesystem,
    request: &transfer::ExportRequest,
    options: transfer::ExportOptions,
) -> Result<Outcome, CliError> {
    let path = os_bytes(&request.path);
    let inode = fs
        .lookup_path_bytes(path)
        .map_err(|e| squashfs_error(path, e))?;
    if !inode.is_regular_file() {
        return Err(CliError::failed(format!(
            "{}: not a regular file; directories, symlinks and special files cannot be exported \
             without --recursive",
            show(path)
        )));
    }
    transfer::export_with_options(request, &mut ExportSource { fs, inode, path }, options)
}

/// SquashFS supplies lookups, listings, symlink targets and positioned
/// reads. Core owns traversal, the depth bound, safe names, destination
/// merging, publication and the per-item report (#195).
struct TreeExport<'a> {
    fs: &'a Filesystem,
    image: &'a std::path::Path,
    /// The file `read_file_at` read last, by path. Core reads a file in
    /// chunks, and resolving its path again for each one would walk every
    /// directory above it every time.
    last: Option<(std::path::PathBuf, Vec<u8>, Inode)>,
}

impl TreeExport<'_> {
    fn resolve(&self, path: &std::path::Path) -> Result<(Vec<u8>, Inode), CliError> {
        let bytes = os_bytes(&path.as_os_str().to_owned()).to_vec();
        let inode = self
            .fs
            .lookup_path_bytes(&bytes)
            .map_err(|e| squashfs_error(&bytes, e))?;
        Ok((bytes, inode))
    }

    /// What core needs of an inode. The inode number is its identity, so
    /// the names of one hard-linked inode share it. SquashFS stores one
    /// time, the modification time in whole seconds, and no access time:
    /// none is invented.
    fn metadata_for(inode: &Inode) -> transfer::TreeMetadata {
        transfer::TreeMetadata {
            kind: match inode.file_type() {
                FileType::RegFile => transfer::TreeKind::File,
                FileType::Dir => transfer::TreeKind::Directory,
                _ => transfer::TreeKind::Other,
            },
            size: if inode.is_regular_file() {
                inode.file_size
            } else {
                0
            },
            inode: u64::from(inode.inode_number),
            accessed: None,
            modified: std::time::UNIX_EPOCH
                .checked_add(std::time::Duration::from_secs(u64::from(inode.mtime))),
        }
    }
}

#[cfg(unix)]
fn os_name(name: Vec<u8>) -> OsString {
    use std::os::unix::ffi::OsStringExt;
    OsString::from_vec(name)
}

#[cfg(not(unix))]
fn os_name(name: Vec<u8>) -> OsString {
    OsString::from(String::from_utf8_lossy(&name).into_owned())
}

impl transfer::TreeSource for TreeExport<'_> {
    fn image_path(&self) -> Option<&std::path::Path> {
        Some(self.image)
    }

    fn symbolic_link(
        &mut self,
        path: &std::path::Path,
    ) -> Result<Option<transfer::SymbolicLink>, CliError> {
        let (bytes, inode) = self.resolve(path)?;
        if !inode.is_symlink() {
            return Ok(None);
        }
        let target = self
            .fs
            .read_symlink_target(&inode)
            .map_err(|e| squashfs_error(&bytes, e))?;
        Ok(Some(transfer::SymbolicLink {
            target: os_name(target).into(),
            // SquashFS stores no directory bit for a symlink. Never resolve
            // the target to guess one, even when it happens to exist.
            target_is_directory: false,
        }))
    }

    fn metadata(&mut self, path: &std::path::Path) -> Result<transfer::TreeMetadata, CliError> {
        let (_, inode) = self.resolve(path)?;
        Ok(Self::metadata_for(&inode))
    }

    fn read_dir(&mut self, path: &std::path::Path) -> Result<Vec<transfer::TreeEntry>, CliError> {
        let (bytes, inode) = self.resolve(path)?;
        // `.` and `..` are implicit in SquashFS and never listed.
        self.fs
            .read_dir(&inode)
            .map_err(|e| squashfs_error(&bytes, e))?
            .into_iter()
            .map(|entry| {
                let child = self.fs.read_inode(entry.inode_ref).map_err(|e| {
                    let mut full = bytes.clone();
                    if !full.ends_with(b"/") {
                        full.push(b'/');
                    }
                    full.extend_from_slice(&entry.name);
                    squashfs_error(&full, e)
                })?;
                Ok(transfer::TreeEntry {
                    name: os_name(entry.name),
                    metadata: Self::metadata_for(&child),
                })
            })
            .collect()
    }

    fn read_file_at(
        &mut self,
        path: &std::path::Path,
        offset: u64,
        buf: &mut [u8],
    ) -> Result<usize, CliError> {
        if !matches!(&self.last, Some((last, _, _)) if last == path) {
            let (bytes, inode) = self.resolve(path)?;
            if !inode.is_regular_file() {
                return Err(CliError::failed(format!(
                    "{}: not a regular file",
                    show(&bytes)
                )));
            }
            self.last = Some((path.to_path_buf(), bytes, inode));
        }
        let (_, bytes, inode) = self.last.as_ref().expect("resolved above");
        self.fs
            .read_file(inode, offset, buf)
            .map_err(|e| squashfs_error(bytes, e))
    }
}

fn xattr(
    fs: &Filesystem,
    image: &ImageGuard,
    path: &[u8],
    sub: &ArgMatches,
) -> Result<Outcome, CliError> {
    let inode = fs
        .lookup_path_bytes(path)
        .map_err(|e| squashfs_error(path, e))?;
    if let Some(name) = sub.get_one::<OsString>("name") {
        let value = fs
            .get_xattr(&inode, os_bytes(name))
            .map_err(|e| squashfs_error(path, e))?
            .ok_or_else(|| {
                CliError::failed(format!(
                    "{}: no attribute {}",
                    show(path),
                    show(os_bytes(name))
                ))
            })?;
        match sub.get_one::<OsString>("output") {
            None => {
                let mut stdout = std::io::stdout().lock();
                stdout
                    .write_all(&value)
                    .and_then(|()| stdout.flush())
                    .map_err(|e| CliError::failed(format!("write: {e}")))?;
            }
            Some(file) => {
                let dest = std::path::Path::new(file);
                let (mut f, partial) = create_staging(dest)?;
                let result = f.write_all(&value);
                drop(f);
                let result = match result {
                    Ok(()) => image.refuse(dest).and_then(|()| {
                        std::fs::rename(&partial, dest)
                            .map_err(|e| CliError::failed(format!("write {}: {e}", dest.display())))
                    }),
                    Err(e) => Err(CliError::failed(format!("write {}: {e}", dest.display()))),
                };
                if let Err(e) = result {
                    let _ = std::fs::remove_file(&partial);
                    return Err(e);
                }
            }
        }
        return Ok(Outcome::done());
    }
    let mut attrs = fs
        .list_xattrs(&inode)
        .map_err(|e| squashfs_error(path, e))?;
    attrs.sort_by(|a, b| a.name.cmp(&b.name));
    let mut entries = Vec::new();
    let mut text = Vec::new();
    for attr in attrs {
        let mut fields = vec![("name", Json::from(show(&attr.name)))];
        if std::str::from_utf8(&attr.name).is_err() {
            fields.push((
                "name_hex",
                Json::from(
                    attr.name
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect::<String>(),
                ),
            ));
        }
        fields.push(("size", Json::from(attr.value.len() as u64)));
        entries.push(Json::object(fields));
        text.push(format!("{}\t{}", attr.value.len(), show(&attr.name)));
    }
    Ok(Outcome::report(Json::Arr(entries)).with_text(text.join("\n")))
}

fn flag_names(bits: u16) -> Json {
    let mut names: Vec<Json> = FLAGS
        .iter()
        .filter(|(bit, _)| bits & bit != 0)
        .map(|(_, name)| Json::from(*name))
        .collect();
    let unknown = FLAGS.iter().fold(bits, |rest, (bit, _)| rest & !bit);
    if unknown != 0 {
        names.push(Json::from(format!("0x{unknown:04x}")));
    }
    Json::Arr(names)
}

/// The envelope: the shared keys first, SquashFS's own under `squashfs`.
/// The format has no label, so `label` is null; an image is written once
/// and never modified, so nothing is free and nothing is dirty.
pub fn envelope(fs: &Filesystem) -> Json {
    let sb = &fs.sb;
    Json::object([
        ("fs", Json::from("squashfs")),
        ("label", Json::Null),
        ("total_bytes", Json::from(sb.bytes_used)),
        ("free_bytes", Json::from(0u64)),
        ("block_size", Json::from(sb.block_size)),
        ("dirty", Json::from(false)),
        (
            "squashfs",
            Json::object([
                ("compression", Json::from(fs.compressor().name())),
                (
                    "version",
                    Json::from(format!("{}.{}", sb.version_major, sb.version_minor)),
                ),
                ("inode_count", Json::from(sb.inode_count)),
                ("fragment_count", Json::from(sb.fragment_entry_count)),
                ("id_count", Json::from(sb.id_count)),
                ("bytes_used", Json::from(sb.bytes_used)),
                ("mkfs_time", Json::from(sb.modification_time)),
                ("flags", flag_names(sb.flags)),
                ("exportable", Json::from(fs.is_exportable())),
                (
                    "compressor_options",
                    compressor_options_json(fs.compressor_options()),
                ),
            ]),
        ),
    ])
}

fn names(names: &[&'static str]) -> Json {
    Json::Arr(names.iter().map(|n| Json::from(*n)).collect())
}

fn compressor_options_json(options: Option<&CompressorOptions>) -> Json {
    let Some(options) = options else {
        return Json::Null;
    };
    match options {
        CompressorOptions::Gzip(o) => Json::object([
            ("compressor", Json::from("gzip")),
            ("compression_level", Json::from(o.compression_level)),
            ("window_size", Json::from(o.window_size)),
            ("strategy_mask", Json::from(o.strategy_mask)),
            ("strategies", names(&o.strategies)),
        ]),
        CompressorOptions::Lzo(o) => Json::object([
            ("compressor", Json::from("lzo")),
            ("algorithm", Json::from(o.algorithm)),
            ("algorithm_id", Json::from(o.algorithm_id)),
            ("compression_level", Json::from(o.compression_level)),
        ]),
        CompressorOptions::Lz4(o) => Json::object([
            ("compressor", Json::from("lz4")),
            ("version", Json::from(o.version)),
            ("flags", Json::from(o.flags)),
            ("high_compression", Json::from(o.high_compression)),
        ]),
        CompressorOptions::Xz(o) => Json::object([
            ("compressor", Json::from("xz")),
            ("dictionary_size", Json::from(o.dictionary_size)),
            ("filter_mask", Json::from(o.filter_mask)),
            ("filters", names(&o.filters)),
        ]),
        CompressorOptions::Zstd(o) => Json::object([
            ("compressor", Json::from("zstd")),
            ("compression_level", Json::from(o.compression_level)),
        ]),
    }
}

fn get(fs: &Filesystem, key: Option<&str>) -> Result<Outcome, CliError> {
    let all = envelope(fs);
    let Some(key) = key else {
        return Ok(Outcome::report(all));
    };
    let mut value = Some(&all);
    for part in key.split('.') {
        value = value.and_then(|v| v.get(part));
    }
    let Some(value) = value else {
        return Err(CliError::usage(format!(
            "no key {key:?}; the keys are {} (and squashfs.<field>)",
            KEYS.join(", ")
        )));
    };
    let text = value.to_text();
    Ok(Outcome::report(Json::object([(key, value.clone())])).with_text(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `kind` the JSON error carries, as compact JSON.
    fn json_kind(e: &CliError) -> Option<String> {
        e.to_json().get("kind").map(Json::to_compact)
    }

    #[test]
    fn a_missing_path_is_the_not_found_kind() {
        // What a path lookup answers for a name that is not there, or for
        // one under a parent that is not there.
        let e = squashfs_error(b"/missing/f", fs_squashfs::Error::NotFound);
        let json = e.to_json().to_compact();
        assert_eq!(e.code, fs_core::cli::output::EXIT_FAILED, "{json}");
        assert_eq!(json_kind(&e).as_deref(), Some("\"not_found\""), "{json}");
        assert!(e.message.starts_with("/missing/f: "), "{json}");
    }

    #[test]
    fn damage_and_a_file_on_the_path_carry_no_kind() {
        for e in [
            fs_squashfs::Error::NotADirectory,
            fs_squashfs::Error::BadDirent("name past the block"),
            fs_squashfs::Error::OutOfRange,
        ] {
            let e = squashfs_error(b"/f", e);
            assert_eq!(json_kind(&e), None, "{}", e.to_json().to_compact());
        }
    }
}
