//! File migration between lifecycle steps.
//!
//! Mirrors `craft_parts/executor/migration.py`: `migrate_files`, the
//! clean_shared_area/clean_backstage/clean_shared_overlay family, the
//! whiteout filters, and `already_distributed`. OCI whiteout helpers
//! mirror `craft_parts/overlays/overlays.py` (pure path logic; mount
//! machinery stays Python).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::file_utils;
use crate::lifecycle_error::PartsError;
use crate::permissions::{Permissions, filter_permissions};

// ---------------------------------------------------------------------------
// OCI whiteout helpers (mirrors overlays.py pure functions)
// ---------------------------------------------------------------------------

/// Whether the path is an OCI whiteout file name (starts with `.wh.`).
pub fn is_oci_whiteout(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with(".wh."))
}

/// Whether the path is an OCI whiteout hiding a file (excludes the opaque
/// marker).
pub fn is_oci_whiteout_file(path: &Path) -> bool {
    is_oci_whiteout(path) && path.file_name().and_then(|n| n.to_str()) != Some(".wh..wh..opq")
}

/// Convert a path to its OCI whiteout file name.
pub fn oci_whiteout(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|n| format!(".wh.{}", n.to_string_lossy()))
        .unwrap_or_default();
    path.with_file_name(name)
}

/// The whited-out file corresponding to a whiteout file.
pub fn oci_whited_out_file(whiteout_file: &Path) -> Result<PathBuf, String> {
    let name = whiteout_file
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("argument is not an OCI whiteout file")?;
    if !name.starts_with(".wh.") {
        return Err("argument is not an OCI whiteout file".to_string());
    }
    Ok(whiteout_file.with_file_name(&name[4..]))
}

/// The OCI opaque directory marker path.
pub fn oci_opaque_dir(path: &Path) -> PathBuf {
    path.join(".wh..wh..opq")
}

/// Whether the path is an OCI opaque directory (a directory containing
/// the marker).
pub fn is_oci_opaque_dir(path: &Path) -> bool {
    if !path.is_dir() || path.is_symlink() {
        return false;
    }
    oci_opaque_dir(path).exists()
}

/// Whether `path` is an overlayfs whiteout (char device 0/0).
pub fn is_whiteout_file(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    if let Ok(meta) = fs::metadata(path) {
        let is_char = (meta.mode() & 0o170000) == 0o020000;
        return is_char && meta.rdev() == 0;
    }
    false
}

/// Whether `path` is an overlayfs opaque directory (trusted.overlay.opaque
/// xattr is "y").
pub fn is_opaque_dir(path: &Path) -> bool {
    if !path.is_dir() || path.is_symlink() {
        return false;
    }
    xattr::get(path, "trusted.overlay.opaque")
        .ok()
        .flatten()
        .is_some_and(|v| v == b"y")
}

/// Determine the files and directories that are visible in a layer.
///
/// Mirrors `overlays.visible_in_layer`: entries in the lower dir that are
/// not blocked by an entry (or OCI whiteout/opaque marker) in the upper.
pub fn visible_in_layer(
    lower_dir: &Path,
    upper_dir: &Path,
) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut visible_files: BTreeSet<String> = BTreeSet::new();
    let mut visible_dirs: BTreeSet<String> = BTreeSet::new();

    // If the upper dir is opaque everything is hidden.
    if is_oci_opaque_dir(upper_dir) {
        return (visible_files, visible_dirs);
    }

    for entry in walkdir::WalkDir::new(lower_dir)
        .min_depth(1)
        .follow_links(false)
    {
        let entry = match entry {
            Ok(e) => e,
            Err(_) => continue,
        };
        let rel = match entry.path().strip_prefix(lower_dir) {
            Ok(r) => r.to_path_buf(),
            Err(_) => continue,
        };
        let rel_str = rel.to_string_lossy().into_owned();
        if !is_path_visible(upper_dir, &rel) {
            continue;
        }
        let upper_path = upper_dir.join(&rel);
        let is_symlink_entry = entry.file_type().is_symlink();
        if entry.file_type().is_dir() && !is_symlink_entry {
            if !upper_path.exists() {
                visible_dirs.insert(rel_str);
            } else if is_oci_opaque_dir(&upper_path) {
                // Don't descend into overridden dirs: prune by not offering
                // recursion (single-pass walk already covers children; a
                // deeper prune isn't representable in walkdir's API, so
                // child entries check their own prefix visibility below).
            }
        } else if !upper_path.exists() && !oci_whiteout(&upper_path).exists() {
            // Files and symlinked dirs: visible unless whited out.
            visible_files.insert(rel_str);
        }
        // Directories need prefix visibility; each entry checks its own
        // full path, which subsumes _is_path_visible for children.
    }
    (visible_files, visible_dirs)
}

/// Whether no element of the path is whited out in the root.
fn is_path_visible(root: &Path, relpath: &Path) -> bool {
    let mut prefix = root.to_path_buf();
    for component in relpath.components() {
        prefix.push(component);
        if oci_whiteout(&prefix).exists() || is_oci_opaque_dir(&prefix) {
            return false;
        }
    }
    true
}

// ---------------------------------------------------------------------------
// migrate_files
// ---------------------------------------------------------------------------

/// The fixup callback type for migrate_files.
pub type FixupFn<'a> = &'a dyn Fn(&Path);

/// Copy or link files from a directory to another.
///
/// Mirrors `migration.migrate_files`.
#[allow(clippy::too_many_arguments)]
pub fn migrate_files(
    files: &BTreeSet<String>,
    dirs: &BTreeSet<String>,
    srcdir: &Path,
    destdir: &Path,
    missing_ok: bool,
    follow_symlinks: bool,
    oci_translation: bool,
    fixup_func: Option<FixupFn>,
    permissions: &[Permissions],
) -> Result<(BTreeSet<String>, BTreeSet<String>), PartsError> {
    let mut migrated_files: BTreeSet<String> = BTreeSet::new();
    let mut migrated_dirs: BTreeSet<String> = BTreeSet::new();

    for dirname in dirs {
        let mut src = srcdir.join(dirname);
        let mut dst = destdir.join(dirname);

        // If migrating a whited out directory from stage (OCI) using layer
        // (overlayfs) as reference, use the OCI whiteout file names.
        if !src.exists() && oci_whiteout(&src).exists() {
            src = oci_whiteout(&src);
            dst = oci_whiteout(&dst);
        }

        file_utils::create_similar_directory(
            &src,
            &dst,
            &filter_permissions(dirname, permissions),
            true,
        );
        migrated_dirs.insert(dirname.clone());

        // If source is an opaque dir (overlayfs or OCI), create an OCI
        // opaque directory marker file in destination.
        if oci_translation && (is_opaque_dir(&src) || is_oci_opaque_dir(&src)) {
            let oci_opaque_marker = oci_opaque_dir(Path::new(dirname));
            let oci_dst = destdir.join(&oci_opaque_marker);
            fs::write(&oci_dst, b"").map_err(io_error)?;
            migrated_files.insert(oci_opaque_marker.to_string_lossy().into_owned());
        }
    }

    for filename in files {
        let mut src = srcdir.join(filename);
        let mut dst = destdir.join(filename);

        if !src.exists() {
            // Whited-out file: migrate the OCI whiteout name instead.
            if oci_whiteout(&src).exists() {
                src = oci_whiteout(&src);
                dst = oci_whiteout(&dst);
            } else if missing_ok {
                continue;
            }
        }

        // If the file is already here and it's a symlink, leave it alone.
        if dst.is_symlink() {
            continue;
        }

        // Otherwise, remove and re-link it.
        if dst.symlink_metadata().is_ok() {
            let _ = fs::remove_file(&dst);
        }

        // Whiteout sources become OCI whiteout files in destination.
        if oci_translation && (is_whiteout_file(&src) || is_oci_whiteout_file(&src)) {
            let oci_whiteout = oci_whiteout(Path::new(filename));
            let oci_dst = destdir.join(&oci_whiteout);
            fs::write(&oci_dst, b"").map_err(io_error)?;
            migrated_files.insert(oci_whiteout.to_string_lossy().into_owned());
        } else {
            file_utils::link_or_copy(
                &src,
                &dst,
                follow_symlinks,
                &filter_permissions(filename, permissions),
            )?;
            if let Some(fixup) = fixup_func {
                fixup(&dst);
            }
            migrated_files.insert(filename.clone());
        }
    }

    Ok((migrated_files, migrated_dirs))
}

fn io_error(err: std::io::Error) -> PartsError {
    PartsError::CopyIo {
        message: format!("{err}"),
    }
}

/// Remove files and directories migrated from part install to a common
/// directory. Mirrors `migration._clean_migrated_files` (missing entries
/// are logged and skipped, empty directories removed in reverse order).
pub fn clean_migrated_files(files: &BTreeSet<String>, dirs: &BTreeSet<String>, directory: &Path) {
    for each_file in files {
        if let Err(err) = fs::remove_file(directory.join(each_file))
            && err.kind() == std::io::ErrorKind::NotFound
        {
            eprintln!(
                "Attempted to remove file {:?}, but it didn't exist. Skipping...",
                each_file
            );
        }
    }

    // Subdirectories before parents.
    for each_dir in dirs.iter().rev() {
        let migrated_directory = directory.join(each_dir);
        match fs::read_dir(&migrated_directory) {
            Ok(mut entries) => {
                if entries.next().is_none() {
                    let _ = fs::remove_dir(&migrated_directory);
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                eprintln!(
                    "Attempted to remove directory '{each_dir}', but it didn't exist. Skipping...",
                );
            }
            Err(_) => {}
        }
    }
}

/// Remove dangling whiteout file and directory names.
///
/// Mirrors `migration.filter_dangling_whiteouts`; mutates `files` in place
/// and returns the removed whiteouts.
pub fn filter_dangling_whiteouts(
    files: &mut BTreeSet<String>,
    dirs: &BTreeSet<String>,
    base_dir: Option<&Path>,
) -> BTreeSet<String> {
    let mut whiteouts = BTreeSet::new();
    let Some(base_dir) = base_dir else {
        return BTreeSet::new();
    };

    // Remove whiteout files if no backing file exists in the base dir.
    let current: Vec<String> = files.iter().cloned().collect();
    for file in current {
        let file_path = Path::new(&file);
        if is_oci_whiteout_file(file_path) {
            let backing_file = base_dir
                .join(oci_whited_out_file(file_path).expect("checked is_oci_whiteout_file"));
            if !backing_file.exists() {
                files.remove(&file);
                whiteouts.insert(file);
            }
        }
    }

    // Do the same for opaque directory markers.
    for directory in dirs {
        let opaque_marker = oci_opaque_dir(Path::new(directory));
        let marker_str = opaque_marker.to_string_lossy().into_owned();
        if files.contains(&marker_str) {
            let backing_file = base_dir.join(directory);
            if !backing_file.exists() {
                files.remove(&marker_str);
                whiteouts.insert(marker_str);
            }
        }
    }

    whiteouts
}

/// List and filter all whiteout files from a set.
///
/// Mirrors `migration.filter_all_whiteouts`.
pub fn filter_all_whiteouts(files: &mut BTreeSet<String>) -> BTreeSet<String> {
    let mut whiteouts = BTreeSet::new();
    let current: Vec<String> = files.iter().cloned().collect();
    for file in current {
        if is_oci_whiteout(Path::new(&file)) {
            files.remove(&file);
            whiteouts.insert(file);
        }
    }
    whiteouts
}

/// Check if a file/dir is or is under a subpath already distributed to
/// another partition. Mirrors `migration.already_distributed`.
pub fn already_distributed(item: &Path, sub_path: &Path) -> bool {
    item != sub_path && item.starts_with(sub_path)
}

// ---------------------------------------------------------------------------
// clean_shared_area / clean_backstage / clean_shared_overlay
// ---------------------------------------------------------------------------

/// The part-level contents data the cleaning functions consume — files,
/// directories and per-partition contents from a MigrationState.
#[derive(Debug, Clone, Default)]
pub struct MigrationContentsData {
    pub partition: Option<String>,
    pub files: BTreeSet<String>,
    pub directories: BTreeSet<String>,
    pub partitions_contents: BTreeMap<String, (BTreeSet<String>, BTreeSet<String>)>,
}

impl MigrationContentsData {
    /// Mirrors `MigrationState.contents(partition)`.
    pub fn contents(
        &self,
        partition: Option<&str>,
    ) -> Option<(BTreeSet<String>, BTreeSet<String>)> {
        if partition.is_none() || partition == self.partition.as_deref() {
            return Some((self.files.clone(), self.directories.clone()));
        }
        self.partitions_contents
            .get(partition.expect("checked"))
            .cloned()
    }
}

/// Clean files added by a part to a shared directory.
///
/// Mirrors `migration.clean_shared_area`.
pub fn clean_shared_area(
    part_name: &str,
    shared_dir: &Path,
    part_states: &BTreeMap<String, MigrationContentsData>,
    overlay_migration_state: Option<&MigrationContentsData>,
    partition: Option<&str>,
) {
    let Some(state) = part_states.get(part_name) else {
        return;
    };

    let contents = state.contents(partition);
    let mut files = contents
        .as_ref()
        .map(|(f, _)| f.clone())
        .unwrap_or_default();
    let mut directories = contents
        .as_ref()
        .map(|(_, d)| d.clone())
        .unwrap_or_default();

    // Leave entries in use by other parts alone.
    for (other_name, other_state) in part_states {
        if other_name == part_name {
            continue;
        }
        if let Some((other_files, other_directories)) = other_state.contents(partition) {
            for f in other_files {
                files.remove(&f);
            }
            for d in other_directories {
                directories.remove(&d);
            }
        }
    }

    // If overlay has been migrated, also take overlay files into account.
    if let Some(overlay_state) = overlay_migration_state {
        let mut overlay_contents = overlay_state.contents(partition);
        // Older overlay state files did not record their partition; the
        // state file's top-level contents still belong to the partition
        // being cleaned.
        if overlay_contents.is_none() && overlay_state.partition.is_none() {
            overlay_contents = overlay_state.contents(None);
        }
        if let Some((overlay_files, overlay_directories)) = overlay_contents {
            for f in overlay_files {
                files.remove(&f);
            }
            for d in overlay_directories {
                directories.remove(&d);
            }
        }
    }

    clean_migrated_files(&files, &directories, shared_dir);
}

/// Clean files added by a part to the backstage directory.
///
/// Mirrors `migration.clean_backstage`.
pub fn clean_backstage(
    part_name: &str,
    shared_dir: &Path,
    part_states: &BTreeMap<String, (BTreeSet<String>, BTreeSet<String>)>,
) {
    let Some((files, directories)) = part_states.get(part_name) else {
        return;
    };
    let mut files = files.clone();
    let mut directories = directories.clone();

    for (other_name, (other_files, other_directories)) in part_states {
        if other_name == part_name {
            continue;
        }
        for f in other_files {
            files.remove(f);
        }
        for d in other_directories {
            directories.remove(d);
        }
    }

    clean_migrated_files(&files, &directories, shared_dir);
}

/// Remove migrated overlay files from a shared directory.
///
/// Mirrors `migration.clean_shared_overlay`.
pub fn clean_shared_overlay(
    shared_dir: &Path,
    part_states: &BTreeMap<String, MigrationContentsData>,
    overlay_migration_state: Option<&MigrationContentsData>,
    partition: Option<&str>,
) {
    let Some(overlay_migration_state) = overlay_migration_state else {
        return;
    };

    // This overlay migration state comes from a partition: content is in
    // top-level files/directories keys.
    let Some((mut files, mut directories)) = overlay_migration_state.contents(None) else {
        return;
    };

    // Don't remove entries that also belong to a part in this partition.
    for other_state in part_states.values() {
        if let Some((other_files, other_directories)) = other_state.contents(partition) {
            for f in other_files {
                files.remove(&f);
            }
            for d in other_directories {
                directories.remove(&d);
            }
        }
    }

    clean_migrated_files(&files, &directories, shared_dir);
}

// ---------------------------------------------------------------------------
// Layer squashing (_Squasher from part_handler.py)
// ---------------------------------------------------------------------------

/// Migrates layered content, mirroring `part_handler._Squasher`.
/// Content from the default partition can be distributed to other
/// partitions per the filesystem mounts.
pub struct Squasher {
    pub partition: String,
    default_partition: Option<String>,
    filesystem_mount: Option<FilesystemMountSpec>,
    pub migrated_files: BTreeMap<String, BTreeMap<String, String>>,
    pub migrated_directories: BTreeMap<String, BTreeMap<String, String>>,
    distributed_paths: BTreeSet<String>,
}

/// A filesystem-mounts entry: (mount, device-partition).
#[derive(Debug, Clone)]
pub struct FilesystemMountSpec {
    pub mounts: Vec<(String, String)>,
}

impl Squasher {
    pub fn new(
        partition: &str,
        default_partition: Option<&str>,
        filesystem_mount: Option<FilesystemMountSpec>,
    ) -> Squasher {
        Squasher {
            partition: partition.to_string(),
            default_partition: default_partition.map(str::to_string),
            filesystem_mount,
            migrated_files: BTreeMap::new(),
            migrated_directories: BTreeMap::new(),
            distributed_paths: BTreeSet::new(),
        }
    }

    /// Migrate layered content from srcdir to the destination directories.
    /// Layers are processed by the caller in reverse (top to bottom).
    pub fn migrate(
        &mut self,
        srcdir: &Path,
        destdirs: &BTreeMap<String, PathBuf>,
    ) -> Result<(), crate::lifecycle_error::PartsError> {
        if Some(self.partition.as_str()) == self.default_partition.as_deref() {
            let Some(fs_mount) = self.filesystem_mount.clone() else {
                return Ok(());
            };
            // Mirrors `for entry in reversed(self._filesystem_mount)`:
            // process entries bottom-up.
            for (mount, dst_partition) in fs_mount.mounts.iter().rev() {
                let sub_path = mount.trim_start_matches('/');
                let destdir = destdirs.get(dst_partition).cloned().ok_or(
                    crate::lifecycle_error::PartsError::CopyIo {
                        message: format!("missing dest dir for partition {dst_partition:?}"),
                    },
                )?;
                self.migrate_one(srcdir, &destdir, sub_path, dst_partition)?;
                if !sub_path.is_empty() {
                    self.distributed_paths.insert(sub_path.to_string());
                }
            }
        } else {
            // Same-partition migration, ignoring the filesystem mounts.
            let partition = self.partition.clone();
            if let Some(destdir) = destdirs.get(&partition).cloned() {
                self.migrate_one(srcdir, &destdir, "", &partition)?;
            }
        }
        Ok(())
    }

    fn migrate_one(
        &mut self,
        srcdir: &Path,
        destdir: &Path,
        sub_path: &str,
        dst_partition: &str,
    ) -> Result<(), crate::lifecycle_error::PartsError> {
        let src_with_sub = if sub_path.is_empty() {
            srcdir.to_path_buf()
        } else {
            srcdir.join(sub_path)
        };
        let (visible_files, visible_dirs) =
            crate::migration::visible_in_layer(&src_with_sub, destdir);

        let files = self.filter_already_distributed(visible_files);
        let dirs = self.filter_already_distributed(visible_dirs);

        // Python: migrate_files(..., oci_translation=True) — converts
        // overlayfs whiteouts/opaque dirs to OCI markers.
        let (layer_files, layer_dirs) = crate::migration::migrate_files(
            &files,
            &dirs,
            &src_with_sub,
            destdir,
            false, // missing_ok
            false, // follow_symlinks
            true,  // oci_translation
            None,
            &[],
        )?;

        // Record migrated content under the destination partition, keyed
        // by source-relative path.
        let file_map = self
            .migrated_files
            .entry(dst_partition.to_string())
            .or_default();
        for f in layer_files {
            let src_path = if sub_path.is_empty() {
                f.clone()
            } else {
                format!("{sub_path}/{f}")
            };
            file_map.insert(src_path, f);
        }
        let dir_map = self
            .migrated_directories
            .entry(dst_partition.to_string())
            .or_default();
        for d in layer_dirs {
            let src_path = if sub_path.is_empty() {
                d.clone()
            } else {
                format!("{sub_path}/{d}")
            };
            dir_map.insert(src_path, d);
        }
        Ok(())
    }

    fn filter_already_distributed(&self, visible: BTreeSet<String>) -> BTreeSet<String> {
        if self.distributed_paths.is_empty() {
            return visible;
        }
        visible
            .into_iter()
            .filter(|content| {
                !self.distributed_paths.iter().any(|dp| {
                    crate::migration::already_distributed(Path::new(content), Path::new(dp))
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    fn tree(dir: &Path, entries: &[(&str, &str)]) -> BTreeSet<String> {
        let mut set = BTreeSet::new();
        for (name, content) in entries {
            let path = dir.join(name);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(path, content).unwrap();
            set.insert(name.to_string());
        }
        set
    }

    #[test]
    fn migrate_basic_files() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        let dst = tmp.path().join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();
        tree(&src, &[("a", "1"), ("b", "2")]);

        let files = BTreeSet::from(["a".to_string(), "b".to_string()]);
        let dirs = BTreeSet::new();
        let (migrated_files, migrated_dirs) =
            migrate_files(&files, &dirs, &src, &dst, false, false, false, None, &[]).unwrap();
        assert_eq!(migrated_files, files);
        assert!(migrated_dirs.is_empty());
        assert_eq!(fs::read(dst.join("a")).unwrap(), b"1");
        // hard-linked
        let src_meta = fs::metadata(src.join("a")).unwrap();
        let dst_meta = fs::metadata(dst.join("a")).unwrap();
        assert_eq!(
            (src_meta.dev(), src_meta.ino()),
            (dst_meta.dev(), dst_meta.ino())
        );
    }

    #[test]
    fn migrate_missing_file_errors_or_skips() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        let dst = tmp.path().join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();

        let files = BTreeSet::from(["nope".to_string()]);
        let dirs = BTreeSet::new();
        // missing_ok=false: link_or_copy fails
        assert!(migrate_files(&files, &dirs, &src, &dst, false, false, false, None, &[]).is_err());
        // missing_ok=true: skipped
        let (migrated, _) =
            migrate_files(&files, &dirs, &src, &dst, true, false, false, None, &[]).unwrap();
        assert!(migrated.is_empty());
    }

    #[test]
    fn migrate_symlink_dst_left_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        let dst = tmp.path().join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();
        tree(&src, &[("a", "1")]);
        std::os::unix::fs::symlink("elsewhere", dst.join("a")).unwrap();

        let files = BTreeSet::from(["a".to_string()]);
        let dirs = BTreeSet::new();
        let (migrated, _) =
            migrate_files(&files, &dirs, &src, &dst, false, false, false, None, &[]).unwrap();
        // Python: symlink destination is skipped entirely (continue) and
        // NOT recorded as migrated
        assert!(migrated.is_empty());
        assert_eq!(
            fs::read_link(dst.join("a")).unwrap(),
            std::path::Path::new("elsewhere")
        );
    }

    #[test]
    fn oci_whiteout_helpers() {
        let p = Path::new("dir/file");
        assert_eq!(oci_whiteout(p), Path::new("dir/.wh.file"));
        assert!(is_oci_whiteout(Path::new("dir/.wh.file")));
        assert!(!is_oci_whiteout_file(Path::new("dir/.wh..wh..opq")));
        assert!(is_oci_whiteout_file(Path::new("dir/.wh.file")));
        assert_eq!(
            oci_whited_out_file(Path::new("dir/.wh.file")).unwrap(),
            Path::new("dir/file")
        );
        assert_eq!(
            oci_opaque_dir(Path::new("dir")),
            Path::new("dir/.wh..wh..opq")
        );
    }

    #[test]
    fn filter_whiteouts() {
        let mut files = BTreeSet::from([
            ".wh.foo".to_string(),
            "bar".to_string(),
            "sub/.wh.baz".to_string(),
        ]);
        let whiteouts = filter_all_whiteouts(&mut files);
        assert_eq!(
            whiteouts,
            BTreeSet::from([".wh.foo".to_string(), "sub/.wh.baz".to_string()])
        );
        assert_eq!(files, BTreeSet::from(["bar".to_string()]));
    }

    #[test]
    fn already_distributed_check() {
        let item = Path::new("default/usr/lib");
        let sub = Path::new("default/usr");
        assert!(already_distributed(item, sub));
        assert!(!already_distributed(sub, sub));
        assert!(!already_distributed(Path::new("default/other"), sub));
    }

    #[test]
    fn clean_shared_area_leaves_shared_files() {
        let tmp = tempfile::tempdir().unwrap();
        let shared = tmp.path().join("shared");
        fs::create_dir_all(&shared).unwrap();
        fs::write(shared.join("only-p1"), b"x").unwrap();
        fs::write(shared.join("both"), b"x").unwrap();
        fs::create_dir_all(shared.join("p1dir")).unwrap();

        let p1 = MigrationContentsData {
            partition: None,
            files: BTreeSet::from(["only-p1".to_string(), "both".to_string()]),
            directories: BTreeSet::from(["p1dir".to_string()]),
            partitions_contents: BTreeMap::new(),
        };
        let p2 = MigrationContentsData {
            partition: None,
            files: BTreeSet::from(["both".to_string()]),
            directories: BTreeSet::new(),
            partitions_contents: BTreeMap::new(),
        };
        let states = BTreeMap::from([("p1".to_string(), p1), ("p2".to_string(), p2)]);
        clean_shared_area("p1", &shared, &states, None, None);

        assert!(!shared.join("only-p1").exists());
        assert!(shared.join("both").exists());
        assert!(!shared.join("p1dir").exists());
    }
}
