//! Stage collision detection.
//!
//! Mirrors `craft_parts/executor/collisions.py`: `check_for_stage_collisions`
//! driven over snapshot-style part data, the candidate model
//! (`StageCandidate`), layer visibility, and `paths_collide` with its
//! symlink / pkgconfig / permissions special cases. Python `Part`
//! objects don't cross the boundary; candidates are precomputed by the
//! caller from the snapshot.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::filesets::{Fileset, migratable_filesets};
use crate::lifecycle_error::PartsError;
use crate::migration::{is_whiteout_file, visible_in_layer};
use crate::permissions::{Permissions, filter_permissions, permissions_are_compatible};

/// A set of files and directories that want to be staged.
///
/// Mirrors `collisions.StageCandidate`.
#[derive(Debug, Clone)]
pub struct StageCandidate {
    pub part_name: String,
    pub contents: BTreeSet<String>,
    pub source_dir: PathBuf,
    pub permissions: Vec<Permissions>,
    pub is_overlay: bool,
}

/// A part projection for collision checking (from the snapshot).
#[derive(Debug, Clone)]
pub struct CollisionPart {
    pub name: String,
    pub stage_files: Vec<String>,
    pub install_dirs: std::collections::BTreeMap<String, PathBuf>,
    pub layer_dirs: std::collections::BTreeMap<String, PathBuf>,
    pub default_partition: String,
    pub permissions: Vec<Permissions>,
    pub has_overlay: bool,
}

/// Verify whether parts have conflicting files to stage.
///
/// Mirrors `collisions.check_for_stage_collisions`. `partitions` should
/// be the normalized partition list; `overlay_enabled` comes from the
/// snapshot.
pub fn check_for_stage_collisions(
    part_list: &[CollisionPart],
    partitions: &[String],
    overlay_enabled: bool,
    partitions_enabled: bool,
) -> Result<(), PartsError> {
    let report_partition = partitions.len() > 1;
    for partition in partitions {
        check_for_stage_collisions_per_partition(
            part_list,
            Some(partition),
            report_partition,
            overlay_enabled,
            partitions_enabled,
        )?;
    }
    Ok(())
}

fn candidate_from_install_dir(
    part: &CollisionPart,
    partition: Option<&str>,
    partitions_enabled: bool,
) -> Result<Option<StageCandidate>, PartsError> {
    if part.stage_files.is_empty() {
        return Ok(None);
    }
    let fileset = Fileset::new(
        &part
            .stage_files
            .iter()
            .map(String::as_str)
            .collect::<Vec<&str>>(),
        "stage",
        &part.default_partition,
        partitions_enabled,
    )?;
    let resolved_partition = match partition {
        Some(p) => p.to_string(),
        None => part.default_partition.clone(),
    };
    let srcdir = part
        .install_dirs
        .get(&resolved_partition)
        .or_else(|| part.install_dirs.get(&part.default_partition))
        .ok_or_else(|| PartsError::CopyIo {
            message: format!("missing install dir for part {:?}", part.name),
        })?;
    let partition_filter = partition.unwrap_or(&part.default_partition);
    let (part_files, part_directories) =
        migratable_filesets(&fileset, srcdir, &part.default_partition, partition_filter).map_err(
            |message| PartsError::Fileset {
                name: "stage".to_string(),
                message,
            },
        )?;
    let contents: BTreeSet<String> = part_files.into_iter().chain(part_directories).collect();

    Ok(Some(StageCandidate {
        part_name: part.name.clone(),
        contents,
        source_dir: srcdir.clone(),
        permissions: part.permissions.clone(),
        is_overlay: false,
    }))
}

/// Get the files and directories from a directory, relative to it.
///
/// Mirrors `collisions._get_overlay_layer_contents`: whiteouts don't
/// conflict; symlinked directories count as files.
fn overlay_layer_contents(source: &Path) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut concrete_files: BTreeSet<PathBuf> = BTreeSet::new();
    let mut concrete_dirs: BTreeSet<PathBuf> = BTreeSet::new();
    for entry in walkdir::WalkDir::new(source)
        .min_depth(1)
        .follow_links(false)
    {
        let entry = match entry {
            Ok(e) => e,
            Err(_) => continue,
        };
        let path = entry.path();
        if entry.file_type().is_dir() && !entry.path().is_symlink() {
            if !is_whiteout_file(path) {
                concrete_dirs.insert(path.to_path_buf());
            }
        } else if !is_whiteout_file(path) {
            concrete_files.insert(path.to_path_buf());
        }
    }
    let files = concrete_files
        .iter()
        .filter_map(|p| p.strip_prefix(source).ok())
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let dirs = concrete_dirs
        .iter()
        .filter_map(|p| p.strip_prefix(source).ok())
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    (files, dirs)
}

fn candidates_from_overlay(
    part_list: &[CollisionPart],
    partition: Option<&str>,
) -> Vec<StageCandidate> {
    let mut candidates = Vec::new();
    let parts_with_overlay: Vec<&CollisionPart> =
        part_list.iter().filter(|p| p.has_overlay).collect();
    for (i, part) in parts_with_overlay.iter().enumerate() {
        let resolved_partition = partition
            .unwrap_or(part.default_partition.as_str())
            .to_string();
        let Some(part_layer_dir) = part.layer_dirs.get(&resolved_partition) else {
            continue;
        };

        let (mut files, mut dirs) = overlay_layer_contents(part_layer_dir);

        // Remove items hidden by higher layers.
        for upper_part in &parts_with_overlay[i + 1..] {
            let upper_resolved = partition.unwrap_or(upper_part.default_partition.as_str());
            let Some(upper_layer_dir) = upper_part.layer_dirs.get(upper_resolved) else {
                continue;
            };
            let (visible_files, visible_dirs) = visible_in_layer(part_layer_dir, upper_layer_dir);
            files = files.intersection(&visible_files).cloned().collect();
            dirs = dirs.intersection(&visible_dirs).cloned().collect();
        }

        candidates.push(StageCandidate {
            part_name: part.name.clone(),
            contents: files.into_iter().chain(dirs).collect(),
            source_dir: part_layer_dir.clone(),
            permissions: Vec::new(),
            is_overlay: true,
        });
    }
    candidates
}

fn check_for_stage_collisions_per_partition(
    part_list: &[CollisionPart],
    partition: Option<&str>,
    report_partition: bool,
    overlay_enabled: bool,
    partitions_enabled: bool,
) -> Result<(), PartsError> {
    let mut all_candidates: Vec<StageCandidate> = if overlay_enabled {
        candidates_from_overlay(part_list, partition)
    } else {
        Vec::new()
    };

    for part in part_list {
        let Some(candidate) = candidate_from_install_dir(part, partition, partitions_enabled)?
        else {
            continue;
        };

        for other_candidate in &all_candidates {
            let common: Vec<String> = candidate
                .contents
                .intersection(&other_candidate.contents)
                .cloned()
                .collect();

            let mut conflict_files: Vec<String> = Vec::new();
            for item in &common {
                let this = candidate.source_dir.join(item);
                let other = other_candidate.source_dir.join(item);

                let permissions_this = filter_permissions(item, &candidate.permissions);
                let permissions_other = filter_permissions(item, &other_candidate.permissions);

                if paths_collide(
                    &this,
                    &other,
                    Some(&permissions_this),
                    Some(&permissions_other),
                    parent_of(item),
                    candidate.is_overlay,
                    other_candidate.is_overlay,
                ) {
                    conflict_files.push(item.clone());
                }
            }

            if !conflict_files.is_empty() {
                let partition_arg = if report_partition { partition } else { None };
                if other_candidate.is_overlay {
                    return Err(PartsError::OverlayStageConflict {
                        part_name: candidate.part_name.clone(),
                        overlay_part_name: other_candidate.part_name.clone(),
                        conflicting_files: conflict_files,
                        partition: partition_arg.map(str::to_string),
                    });
                }
                return Err(PartsError::PartFilesConflict {
                    part_name: candidate.part_name.clone(),
                    other_part_name: other_candidate.part_name.clone(),
                    conflicting_files: conflict_files,
                    partition: partition_arg.map(str::to_string),
                });
            }
        }

        all_candidates.push(candidate);
    }

    Ok(())
}

fn parent_of(item: &str) -> Option<String> {
    match item.rfind('/') {
        Some(index) => Some(item[..index].to_string()),
        None => Some(".".to_string()),
    }
}

/// Check whether the provided paths conflict with each other.
///
/// Mirrors `collisions.paths_collide`.
#[allow(clippy::too_many_arguments)]
pub fn paths_collide(
    path1: &Path,
    path2: &Path,
    permissions_path1: Option<&[Permissions]>,
    permissions_path2: Option<&[Permissions]>,
    rel_dirname: Option<String>,
    path1_is_overlay: bool,
    path2_is_overlay: bool,
) -> bool {
    let path1_exists = path1.symlink_metadata().is_ok();
    let path2_exists = path2.symlink_metadata().is_ok();
    if !(path1_exists && path2_exists) {
        return false;
    }

    let path1_is_link = path1.is_symlink();
    let path2_is_link = path2.is_symlink();

    // Both symlinks: collide if they point to different places.
    if path1_is_link && path2_is_link {
        let path1_target = fs::read_link(path1).unwrap_or_default();
        let path2_target = fs::read_link(path2).unwrap_or_default();

        let mut p1 = path1_target.clone();
        let mut p2 = path2_target.clone();
        if !p1.is_absolute() && p2.is_absolute() && path2_is_overlay {
            p1 = normalize_symlink(&p1, rel_dirname.as_deref());
        }
        if !p2.is_absolute() && p1.is_absolute() && path1_is_overlay {
            p2 = normalize_symlink(&p2, rel_dirname.as_deref());
        }
        return p1 != p2;
    }

    // One is a symlink, the other is not.
    if path1_is_link || path2_is_link {
        return true;
    }

    // One is a directory, the other is not.
    let path1_is_dir = path1.is_dir();
    let path2_is_dir = path2.is_dir();
    if path1_is_dir != path2_is_dir {
        return true;
    }

    // Non-directories: different contents.
    if !(path1_is_dir && path2_is_dir) && file_collides(path1, path2) {
        return true;
    }

    !permissions_are_compatible(permissions_path1, permissions_path2)
}

/// Mirrors `collisions._file_collides`: full byte comparison, except
/// pkgconfig files where only the prefix line may differ.
fn file_collides(file_this: &Path, file_other: &Path) -> bool {
    let is_pc = |p: &Path| p.extension().map(|e| e == "pc").unwrap_or(false);
    if !is_pc(file_this) {
        return !files_equal(file_this, file_other);
    }

    // pkgconfig: prefix lines may differ.
    let (Ok(a), Ok(b)) = (fs::read(file_this), fs::read(file_other)) else {
        return true;
    };
    let a_lines: Vec<&[u8]> = a.split(|c| *c == b'\n').collect();
    let b_lines: Vec<&[u8]> = b.split(|c| *c == b'\n').collect();
    for (la, lb) in a_lines.iter().zip(b_lines.iter()) {
        let a_is_prefix = la.starts_with(b"prefix=");
        let b_is_prefix = lb.starts_with(b"prefix=");
        if a_is_prefix && b_is_prefix {
            continue;
        }
        if la != lb {
            return true;
        }
    }
    false
}

/// filecmp.cmp with shallow=False.
fn files_equal(a: &Path, b: &Path) -> bool {
    match (fs::read(a), fs::read(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Simulate a symlink resolution (only one level).
///
/// Mirrors `collisions.normalize_symlink`.
pub fn normalize_symlink(path: &Path, rel_dirname: Option<&str>) -> PathBuf {
    let rel = rel_dirname.unwrap_or(".");
    // normpath(Path("/", rel_dirname, path))
    let joined = format!("/{}/{}", rel.trim_matches('/'), path.display());
    let mut parts: Vec<&str> = Vec::new();
    for component in joined.split('/') {
        match component {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    PathBuf::from(parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_tree(dir: &Path, entries: &[(&str, &[u8])]) {
        for (name, content) in entries {
            let path = dir.join(name);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(path, content).unwrap();
        }
    }

    #[test]
    fn no_collision_when_disjoint() {
        let tmp = tempfile::tempdir().unwrap();
        let install1 = tmp.path().join("p1");
        let install2 = tmp.path().join("p2");
        fs::create_dir_all(&install1).unwrap();
        fs::create_dir_all(&install2).unwrap();
        write_tree(&install1, &[("a", b"1")]);
        write_tree(&install2, &[("b", b"2")]);

        let parts = [
            CollisionPart {
                name: "p1".to_string(),
                stage_files: vec!["*".to_string()],
                install_dirs: [("default".to_string(), install1)].into(),
                layer_dirs: Default::default(),
                default_partition: "default".to_string(),
                permissions: vec![],
                has_overlay: false,
            },
            CollisionPart {
                name: "p2".to_string(),
                stage_files: vec!["*".to_string()],
                install_dirs: [("default".to_string(), install2)].into(),
                layer_dirs: Default::default(),
                default_partition: "default".to_string(),
                permissions: vec![],
                has_overlay: false,
            },
        ];
        check_for_stage_collisions(&parts, &["default".to_string()], false, false).unwrap();
    }

    #[test]
    fn identical_files_do_not_collide() {
        let tmp = tempfile::tempdir().unwrap();
        let install1 = tmp.path().join("p1");
        let install2 = tmp.path().join("p2");
        fs::create_dir_all(&install1).unwrap();
        fs::create_dir_all(&install2).unwrap();
        write_tree(&install1, &[("shared", b"same")]);
        write_tree(&install2, &[("shared", b"same")]);

        let parts = [
            CollisionPart {
                name: "p1".to_string(),
                stage_files: vec!["*".to_string()],
                install_dirs: [("default".to_string(), install1)].into(),
                layer_dirs: Default::default(),
                default_partition: "default".to_string(),
                permissions: vec![],
                has_overlay: false,
            },
            CollisionPart {
                name: "p2".to_string(),
                stage_files: vec!["*".to_string()],
                install_dirs: [("default".to_string(), install2)].into(),
                layer_dirs: Default::default(),
                default_partition: "default".to_string(),
                permissions: vec![],
                has_overlay: false,
            },
        ];
        check_for_stage_collisions(&parts, &["default".to_string()], false, false).unwrap();
    }

    #[test]
    fn differing_files_collide() {
        let tmp = tempfile::tempdir().unwrap();
        let install1 = tmp.path().join("p1");
        let install2 = tmp.path().join("p2");
        fs::create_dir_all(&install1).unwrap();
        fs::create_dir_all(&install2).unwrap();
        write_tree(&install1, &[("shared", b"v1")]);
        write_tree(&install2, &[("shared", b"v2")]);

        let parts = [
            CollisionPart {
                name: "p1".to_string(),
                stage_files: vec!["*".to_string()],
                install_dirs: [("default".to_string(), install1)].into(),
                layer_dirs: Default::default(),
                default_partition: "default".to_string(),
                permissions: vec![],
                has_overlay: false,
            },
            CollisionPart {
                name: "p2".to_string(),
                stage_files: vec!["*".to_string()],
                install_dirs: [("default".to_string(), install2)].into(),
                layer_dirs: Default::default(),
                default_partition: "default".to_string(),
                permissions: vec![],
                has_overlay: false,
            },
        ];
        let err = check_for_stage_collisions(&parts, &["default".to_string()], false, false)
            .expect_err("should collide");
        assert!(matches!(err, PartsError::PartFilesConflict { .. }), "{err}");
    }

    #[test]
    fn pkgconfig_prefix_differences_dont_collide() {
        let tmp = tempfile::tempdir().unwrap();
        let file1 = tmp.path().join("a.pc");
        let file2 = tmp.path().join("b.pc");
        fs::write(&file1, "prefix=/p1\nlibname=x\n").unwrap();
        fs::write(&file2, "prefix=/p2\nlibname=x\n").unwrap();
        assert!(!paths_collide(
            &file1, &file2, None, None, None, false, false
        ));

        let file3 = tmp.path().join("c.pc");
        fs::write(&file3, "prefix=/p1\nlibname=y\n").unwrap();
        assert!(paths_collide(
            &file1, &file3, None, None, None, false, false
        ));
    }

    #[test]
    fn symlink_collision_rules() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        fs::write(base.join("target1"), b"x").unwrap();
        fs::write(base.join("target2"), b"x").unwrap();
        std::os::unix::fs::symlink("target1", base.join("linkA")).unwrap();
        std::os::unix::fs::symlink("target2", base.join("linkB")).unwrap();
        std::os::unix::fs::symlink("target1", base.join("linkA2")).unwrap();

        // same target: no collision
        assert!(!paths_collide(
            &base.join("linkA"),
            &base.join("linkA2"),
            None,
            None,
            None,
            false,
            false
        ));
        // different targets: collision
        assert!(paths_collide(
            &base.join("linkA"),
            &base.join("linkB"),
            None,
            None,
            None,
            false,
            false
        ));
        // symlink vs regular file: collision
        assert!(paths_collide(
            &base.join("linkA"),
            &base.join("target1"),
            None,
            None,
            None,
            false,
            false
        ));
    }
}
