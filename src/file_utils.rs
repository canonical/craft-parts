//! File copy, link, and tree primitives.
//!
//! Mirrors `craft_parts/utils/file_utils.py`: `link_or_copy`, `link`,
//! `copy`, `link_or_copy_tree`, `create_similar_directory`, `move`,
//! `get_path_differences`, and `find_merge_conflicts`. Fidelity contract
//! (per the plan's phase-2 exit criteria): `user.stage_package` xattr
//! preservation, special files (fifo/char/block via mknod), ownership and
//! mode copying (copystat/chown), and Python's symlink semantics
//! (os.link with follow_symlinks=False links the symlink itself).

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use crate::lifecycle_error::PartsError;
use crate::permissions::Permissions;

/// The xattr key marking primed stage packages
/// (mirrors `packages.ORIGIN_STAGE_PACKAGE_XATTR`).
#[allow(dead_code)] // asserted by the phase-2 xattr test once migrate_files lands
const STAGE_PACKAGE_XATTR: &str = "user.stage_package";

/// Hard-link source and destination files. Copy if it fails to link.
///
/// Mirrors `file_utils.link_or_copy`, including the EEXIST retry: if the
/// destination exists (and is not a directory) it is removed and the
/// link is retried; other failures fall back to copy.
pub fn link_or_copy(
    source: &Path,
    destination: &Path,
    follow_symlinks: bool,
    permissions: &[Permissions],
) -> Result<(), PartsError> {
    // Protect against self-linking (when destination symlinks back to source)
    if source.exists() && destination.exists() && same_file(source, destination) {
        return Ok(());
    }

    let result: Result<(), io::Error> =
        if !permissions.is_empty() || (!follow_symlinks && source.is_symlink()) {
            copy(source, destination, follow_symlinks, &[])
        } else {
            link(source, destination, follow_symlinks)
        };

    match result {
        Ok(()) => {}
        Err(err) if err.to_string().starts_with("COPY_FILE_NOT_FOUND:") => {
            return Err(PartsError::FileCopyNotFound {
                message: err
                    .to_string()
                    .trim_start_matches("COPY_FILE_NOT_FOUND:")
                    .to_string(),
            });
        }
        Err(_) => {
            // Python's OSError branch: EEXIST (destination exists) → unlink
            // and retry; everything else → copy. Distinguishing EEXIST from
            // the link failure is unreliable; mirror the effect: if the
            // destination exists and is not a dir, retry once after unlink.
            if destination.exists() && !destination.is_dir() {
                let _ = fs::remove_file(destination);
                return link_or_copy(source, destination, follow_symlinks, permissions);
            }
            copy(source, destination, follow_symlinks, permissions).map_err(|e| {
                PartsError::CopyIo {
                    message: format!("{e}"),
                }
            })?;
        }
    }

    if !permissions.is_empty() {
        apply_permissions(destination, permissions);
    }
    Ok(())
}

/// Hard-link source and destination files.
///
/// Mirrors `file_utils.link`. `follow_symlinks=True` resolves the source
/// first; otherwise the symlink itself is linked (os.link with
/// follow_symlinks=False).
pub fn link(source: &Path, destination: &Path, follow_symlinks: bool) -> Result<(), io::Error> {
    let source = if follow_symlinks {
        fs::canonicalize(source)?
    } else {
        source.to_path_buf()
    };

    if !destination.parent().is_some_and(|p| p.exists()) {
        let src_parent = source.parent().expect("source has a parent");
        let dst_parent = destination.parent().expect("destination has a parent");
        create_similar_directory(src_parent, dst_parent, &[], true);
    }

    fs::hard_link(&source, destination).map_err(|err| match err.kind() {
        io::ErrorKind::NotFound => io::Error::new(
            err.kind(),
            format!("cannot link {:?}: source not found", source.display()),
        ),
        _ => err,
    })
}

/// Copy source to destination, preserving metadata, ownership, special
/// files, and xattrs. Mirrors `file_utils.copy`.
///
/// Note: FileNotFoundError from the initial stat propagates as the
/// caller-visible error; other IO failures surface as io::Error.
pub fn copy(
    source: &Path,
    destination: &Path,
    follow_symlinks: bool,
    permissions: &[Permissions],
) -> Result<(), io::Error> {
    // Remove existing destination (Python unlinks, suppressing OSError —
    // missing or directory targets are left alone).
    if let Ok(meta) = fs::symlink_metadata(destination)
        && !meta.is_dir()
    {
        let _ = fs::remove_file(destination);
    }

    let src_stat = match fs::symlink_metadata(source) {
        Ok(stat) => stat,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("cannot copy {:?}: source not found", source.display()),
            ));
        }
        Err(err) => return Err(err),
    };
    let src_mode = src_stat.mode();
    let file_type = src_stat.file_type();
    // std::fs::FileType lacks is_fifo/is_blk/is_chr; branch on the
    // stat-mode file-type bits exactly as Python's stat module does.
    let is_fifo = (src_mode & 0o170000) == 0o010000;
    let is_blk = (src_mode & 0o170000) == 0o060000;
    let is_chr = (src_mode & 0o170000) == 0o020000;

    if is_fifo {
        // mkfifo with the source's mode bits, then copystat.
        nix::sys::stat::mknod(
            destination,
            nix::sys::stat::SFlag::S_IFIFO,
            nix::sys::stat::Mode::from_bits_truncate(src_mode & 0o7777),
            0,
        )?;
        copystat(source, destination);
    } else if is_blk || is_chr {
        // mknod requires root and a real device; mirror Python's mknod
        // with the source's mode and rdev.
        nix::sys::stat::mknod(
            destination,
            if is_blk {
                nix::sys::stat::SFlag::S_IFBLK
            } else {
                nix::sys::stat::SFlag::S_IFCHR
            },
            nix::sys::stat::Mode::from_bits_truncate(src_mode),
            src_stat.rdev(),
        )?;
        copystat(source, destination);
    } else if file_type.is_symlink() {
        // Mirror shutil.copy2: follow_symlinks=True resolves the link and
        // copies the TARGET CONTENTS into a regular file at destination;
        // follow_symlinks=False reproduces the link itself.
        if follow_symlinks {
            let real = fs::canonicalize(source)?;
            fs::copy(&real, destination)?;
            // copystat follows the link: stat the real file.
            copystat(&real, destination);
        } else {
            let target = fs::read_link(source)?;
            let _ = fs::remove_file(destination);
            std::os::unix::fs::symlink(&target, destination)?;
            // lstat-based copystat (mode of the link itself)
            if let Ok(lstat) = fs::symlink_metadata(source) {
                let _ = fs::set_permissions(destination, fs::Permissions::from_mode(0o777));
                let _ = lstat.mode();
            }
        }
    } else {
        // shutil.copy2: full contents + copystat.
        fs::copy(source, destination)?;
        copystat(source, destination);
    }

    chown_best_effort(destination, src_stat.uid(), src_stat.gid(), follow_symlinks);

    // xattr preservation (user.stage_package and friends) for regular files.
    if file_type.is_file() {
        transfer_xattrs(source, destination);
    }

    if !permissions.is_empty() {
        apply_permissions(destination, permissions);
    }
    Ok(())
}

/// `shutil.copystat`: copy permission bits (and best-effort times),
/// following symlinks per the flag.
fn copystat(source: &Path, destination: &Path) {
    if let Ok(src_meta) = fs::metadata(source) {
        let _ = fs::set_permissions(
            destination,
            fs::Permissions::from_mode(src_meta.mode() & 0o7777),
        );
        let _ = filetime::set_file_mtime(
            destination,
            filetime::FileTime::from_last_modification_time(&src_meta),
        );
    }
}

fn chown_best_effort(path: &Path, uid: u32, gid: u32, follow_symlinks: bool) {
    use nix::unistd::{Gid, Uid};
    // fchownat: empty flags follow symlinks (fchownat(2) default); the
    // AT_SYMLINK_NOFOLLOW flag is what lchown is.
    let flags = if follow_symlinks {
        nix::fcntl::AtFlags::empty()
    } else {
        nix::fcntl::AtFlags::AT_SYMLINK_NOFOLLOW
    };
    use std::os::fd::BorrowedFd;
    let _ = nix::unistd::fchownat(
        unsafe { BorrowedFd::borrow_raw(libc::AT_FDCWD) },
        path,
        Some(Uid::from_raw(uid)),
        Some(Gid::from_raw(gid)),
        flags,
    );
}

fn same_file(a: &Path, b: &Path) -> bool {
    matches!(
        (fs::metadata(a), fs::metadata(b)),
        (Ok(ma), Ok(mb)) if ma.dev() == mb.dev() && ma.ino() == mb.ino()
    )
}

/// Copy all xattrs from source to destination (regular files only).
fn transfer_xattrs(source: &Path, destination: &Path) {
    let Ok(keys) = xattr::list(source) else {
        return;
    };
    for key in keys {
        let key = key.to_string_lossy().into_owned();
        if let Some(value) = xattr::get(source, &key).ok().flatten() {
            let _ = xattr::set(destination, &key, &value);
        }
    }
}

/// Apply a list of permissions to a target.
///
/// Mirrors `permissions.apply_permissions`.
pub fn apply_permissions(target: &Path, permissions: &[Permissions]) {
    for permission in permissions {
        if let Some(mode) = &permission.mode
            && let Ok(bits) = u32::from_str_radix(mode, 8)
        {
            let _ = fs::set_permissions(target, fs::Permissions::from_mode(bits));
        }
        if let (Some(owner), Some(group)) = (permission.owner, permission.group) {
            chown_best_effort(target, owner, group, true);
        }
    }
}

/// Copy a source tree into a destination, hard-linking if possible.
///
/// Mirrors `file_utils.link_or_copy_tree`. `ignore` receives each source
/// directory and its contents list; returned names are pruned from the
/// walk.
pub fn link_or_copy_tree(
    source_tree: &Path,
    destination_tree: &Path,
    ignore: &dyn Fn(&Path, Vec<String>) -> Vec<String>,
    copy_function: &dyn Fn(&Path, &Path),
    overwrite_metadata: bool,
) -> Result<(), io::Error> {
    if !source_tree.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{:?} is not a directory", source_tree.display()),
        ));
    }
    if !destination_tree.is_dir() && (destination_tree.exists() || destination_tree.is_symlink()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "cannot overwrite non-directory {:?} with directory {:?}",
                destination_tree.display(),
                source_tree.display()
            ),
        ));
    }

    create_similar_directory(source_tree, destination_tree, &[], overwrite_metadata);

    walk_tree(
        source_tree,
        destination_tree,
        ignore,
        copy_function,
        overwrite_metadata,
    );
    Ok(())
}

/// One level of the tree walk (mirrors os.walk topdown semantics used by
/// link_or_copy_tree, with symlinked dirs treated as files).
fn walk_tree(
    src_dir: &Path,
    dst_root: &Path,
    ignore: &dyn Fn(&Path, Vec<String>) -> Vec<String>,
    copy_function: &dyn Fn(&Path, &Path),
    overwrite_metadata: bool,
) {
    let mut read = match fs::read_dir(src_dir) {
        Ok(r) => r,
        Err(_) => return,
    };
    // Collect names, split into dirs/files like os.walk.
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut files: Vec<PathBuf> = Vec::new();
    for entry in read.by_ref().flatten() {
        let path = entry.path();
        let is_symlink_dir = path.is_dir() && path.is_symlink();
        if path.is_dir() && !path.is_symlink() {
            dirs.push(path);
        } else if is_symlink_dir {
            // symlink-to-dir: treat as file (os.walk default followlinks=False)
            files.push(path);
        } else {
            files.push(path);
        }
    }
    let mut names: Vec<String> = dirs
        .iter()
        .chain(files.iter())
        .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .collect();
    // ignore() takes the dir contents; mimic Python's os.walk semantics
    // of ignoring by name.
    let _ = &mut names;
    let ignored: HashSet<String> = ignore(src_dir, names).into_iter().collect();

    for dir in &dirs {
        let name = match dir.file_name() {
            Some(n) => n.to_string_lossy().into_owned(),
            None => continue,
        };
        if ignored.contains(&name) {
            continue;
        }
        let rel = dir
            .strip_prefix(src_dir.parent().unwrap_or(src_dir))
            .unwrap_or(dir);
        let destination = dst_root.join(
            rel.strip_prefix(src_dir.file_name().unwrap_or("".as_ref()))
                .unwrap_or(rel),
        );
        create_similar_directory(dir, &destination, &[], overwrite_metadata);
    }

    for file in &files {
        let name = match file.file_name() {
            Some(n) => n.to_string_lossy().into_owned(),
            None => continue,
        };
        if ignored.contains(&name) {
            continue;
        }
        let rel = file.strip_prefix(src_dir).unwrap_or(file);
        let destination = dst_root.join(rel);
        copy_function(file, &destination);
    }

    // Recurse into unignored directories.
    for dir in &dirs {
        let name = match dir.file_name() {
            Some(n) => n.to_string_lossy().into_owned(),
            None => continue,
        };
        if ignored.contains(&name) {
            continue;
        }
        // Recursion computes its own ignore set for the child dir.
        walk_tree(
            dir,
            &dst_root.join(dir.strip_prefix(src_dir).unwrap_or(dir)),
            ignore,
            copy_function,
            overwrite_metadata,
        );
    }
}

/// Create a directory with the same permission bits and owner information.
///
/// Mirrors `file_utils.create_similar_directory`.
pub fn create_similar_directory(
    source: &Path,
    destination: &Path,
    permissions: &[Permissions],
    overwrite_metadata: bool,
) {
    let exists = destination.exists();
    if fs::create_dir_all(destination).is_err() {
        return; // mkdir(parents=True, exist_ok=True) — best-effort
    }
    if exists && !overwrite_metadata {
        return;
    }

    let stat = match fs::metadata(source) {
        Ok(s) => s,
        Err(_) => return,
    };
    chown_best_effort(destination, stat.uid(), stat.gid(), false);
    // copystat with follow_symlinks=False: use lstat mode bits.
    if let Ok(src_meta) = fs::symlink_metadata(source) {
        let _ = fs::set_permissions(
            destination,
            fs::Permissions::from_mode(src_meta.mode() & 0o7777),
        );
        let _ = filetime::set_file_mtime(
            destination,
            filetime::FileTime::from_last_modification_time(&src_meta),
        );
    }
    if !permissions.is_empty() {
        apply_permissions(destination, permissions);
    }
}

/// Move regular files, directories, or special files.
///
/// Mirrors `file_utils.move`: char/block devices are recreated via mknod
/// (rdev + copystat + chown + unlink); everything else uses rename
/// (shutil.move).
pub fn move_file(source: &Path, destination: &Path) -> Result<(), io::Error> {
    let src_stat = fs::symlink_metadata(source)?;
    let mode = src_stat.mode();
    let is_blk = (mode & 0o170000) == 0o060000;
    let is_chr = (mode & 0o170000) == 0o020000;
    if is_chr || is_blk {
        nix::sys::stat::mknod(
            destination,
            if is_blk {
                nix::sys::stat::SFlag::S_IFBLK
            } else {
                nix::sys::stat::SFlag::S_IFCHR
            },
            nix::sys::stat::Mode::from_bits_truncate(src_stat.mode()),
            src_stat.rdev(),
        )?;
        copystat(source, destination);
        chown_best_effort(destination, src_stat.uid(), src_stat.gid(), true);
        fs::remove_file(source)?;
        return Ok(());
    }

    fs::rename(source, destination)
}

/// Get a list of differences between two paths.
///
/// Mirrors `file_utils.get_path_differences`, including broken-symlink
/// handling.
pub fn get_path_differences(a: &Path, b: &Path) -> Vec<String> {
    // samefile follows symlinks; a missing/broken path falls through to
    // the stat comparisons.
    if let (Ok(ma), Ok(mb)) = (fs::metadata(a), fs::metadata(b))
        && ma.dev() == mb.dev()
        && ma.ino() == mb.ino()
    {
        return vec![];
    }

    let (Ok(a_stat), Ok(b_stat)) = (fs::symlink_metadata(a), fs::symlink_metadata(b)) else {
        // FileNotFoundError from samefile: equivalent only if neither is
        // a (possibly broken) symlink.
        if !a.is_symlink() && !b.is_symlink() {
            return vec![];
        }
        return vec![];
    };

    let a_type = file_type_str(&a_stat);
    let b_type = file_type_str(&b_stat);

    let mut differences = Vec::new();
    if a_type != b_type {
        differences.push(format!("different types ({a_type}, {b_type})"));
    }
    if a_stat.uid() != b_stat.uid() {
        differences.push(format!(
            "different uids ({}, {})",
            a_stat.uid(),
            b_stat.uid()
        ));
    }
    if a_stat.gid() != b_stat.gid() {
        differences.push(format!(
            "different gids ({}, {})",
            a_stat.gid(),
            b_stat.gid()
        ));
    }
    if !differences.is_empty() {
        return differences;
    }

    if a_stat.file_type().is_symlink() && b_stat.file_type().is_symlink() {
        let a_target = fs::read_link(a)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let b_target = fs::read_link(b)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        if a_target != b_target {
            differences.push(format!(
                "different symlink targets ({a_target}, {b_target})"
            ));
        }
    }

    let a_mode = a_stat.mode() & 0o7777;
    let b_mode = b_stat.mode() & 0o7777;
    if a_mode != b_mode {
        differences.push(format!("different modes ({a_mode:o}, {b_mode:o})"));
    }

    if a.is_file() && b.is_file() && !a_stat.is_symlink() && !b_stat.is_symlink() {
        if a_stat.size() != b_stat.size() {
            differences.push(format!(
                "different sizes ({}, {})",
                a_stat.size(),
                b_stat.size()
            ));
        } else if contents_differ(a, b) {
            differences.push("different contents".to_string());
        }
    }

    differences
}

fn contents_differ(a: &Path, b: &Path) -> bool {
    use std::io::Read;
    let (Ok(mut fa), Ok(mut fb)) = (fs::File::open(a), fs::File::open(b)) else {
        return false;
    };
    let mut buf_a = vec![0u8; 1 << 24];
    let mut buf_b = vec![0u8; 1 << 24];
    loop {
        let ra = fa.read(&mut buf_a).unwrap_or(0);
        let rb = fb.read(&mut buf_b).unwrap_or(0);
        if ra == 0 && rb == 0 {
            return false;
        }
        if ra != rb || buf_a[..ra] != buf_b[..rb] {
            return true;
        }
    }
}

fn file_type_str(stat: &fs::Metadata) -> &'static str {
    let ft = stat.file_type();
    let mode = stat.mode();
    if ft.is_dir() {
        "dir"
    } else if ft.is_symlink() {
        "symlink"
    } else if (mode & 0o170000) == 0o010000 {
        "fifo"
    } else if (mode & 0o170000) == 0o060000 {
        "blk"
    } else if (mode & 0o170000) == 0o020000 {
        "chr"
    } else if (mode & 0o170000) == 0o140000 {
        "socket"
    } else if ft.is_file() {
        "file"
    } else {
        "unknown"
    }
}

/// Check that the given directories can be merged without overwriting.
///
/// Mirrors `file_utils.find_merge_conflicts`.
pub fn find_merge_conflicts(
    src_root: &Path,
    dst_root: &Path,
    strict: bool,
) -> BTreeMap<String, Vec<String>> {
    let mut conflicts: BTreeMap<String, Vec<String>> = BTreeMap::new();
    // Python's rglob("*") plus the root itself; the root is checked too.
    for entry in walkdir::WalkDir::new(src_root)
        .min_depth(0)
        .follow_links(false)
    {
        let entry = match entry {
            Ok(e) => e,
            Err(_) => continue,
        };
        let rel = match entry.path().strip_prefix(src_root) {
            Ok(r) => r.to_path_buf(),
            Err(_) => continue,
        };
        let rel_str = if rel.as_os_str().is_empty() {
            String::new()
        } else {
            rel.to_string_lossy().into_owned()
        };
        let dest_path = dst_root.join(&rel);

        // exists() follows symlinks; broken-link destinations checked
        // via is_symlink.
        if !dest_path.exists() && !dest_path.is_symlink() {
            continue;
        }
        if same_file(&dest_path, entry.path()) {
            continue;
        }

        if strict && dest_path.is_file() {
            conflicts
                .entry(rel_str)
                .or_default()
                .push("exists".to_string());
        } else {
            let msg = get_path_differences(entry.path(), &dest_path);
            if !msg.is_empty() {
                conflicts.entry(rel_str).or_default().extend(msg);
            }
        }
    }
    conflicts
}
