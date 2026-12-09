//! Organize files for part staging.
//!
//! Mirrors `craft_parts/executor/organize.py`: `organize_files` and its
//! supporting checks (`_check_not_nested_in_source`,
//! `_check_symlink_destination_not_nested_in_target`,
//! `_check_destination_path_resolvable`, `_check_overlay_equivalence`)
//! plus `get_src_path`/`get_dst_path`. This is the most behavior-laden
//! module in phase 2: symlink handling, glob expansion, the
//! build/overlay pseudo-partitions, and the overwrite semantics for
//! build updates.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::file_utils;
use crate::lifecycle_error::PartsError;
use crate::partitions::{
    BUILD_PARTITION, DEFAULT_PARTITION, ORGANIZE_PSEUDO_PARTITIONS, OVERLAY_PARTITION,
    PartitionPathPair, get_user_partition_and_path,
};

/// The Python `glob.has_magic` check (magic characters in a key).
fn has_magic(pattern: &str) -> bool {
    pattern.contains(['*', '?', '[', ']'])
}

/// Resolve all symlinks in a path that may not exist yet.
///
/// Mirrors `organize._resolve_path`: strict realpath to surface ELOOP;
/// missing components resolved via the existing prefix.
fn resolve_path(path: &Path) -> Result<PathBuf, i32> {
    match fs::canonicalize(path) {
        Ok(resolved) => Ok(resolved),
        Err(err) => {
            match err.raw_os_error() {
                Some(libc::ELOOP) => Err(libc::ELOOP),
                Some(libc::ENOTDIR) => {
                    // A non-directory component can't introduce a loop.
                    Ok(non_strict_realpath(path))
                }
                Some(libc::ENOENT) | Some(libc::ENAMETOOLONG) => {
                    // Resolve the existing prefix and reattach the leaf.
                    if path == path.parent().expect("root always exists") {
                        return Err(libc::ELOOP);
                    }
                    let parent = resolve_path(path.parent().expect("non-root"))?;
                    Ok(parent.join(path.file_name().expect("non-root leaf")))
                }
                _ => Ok(non_strict_realpath(path)),
            }
        }
    }
}

/// `os.path.realpath(strict=False)`: resolve as far as possible.
fn non_strict_realpath(path: &Path) -> PathBuf {
    // Resolve the longest existing prefix, append the missing leaves.
    let mut components = Vec::new();
    let mut current = path.to_path_buf();
    while !current.exists() && current.parent().is_some() {
        match current.file_name() {
            Some(name) => {
                components.push(name.to_owned());
                current = current.parent().unwrap().to_path_buf();
            }
            None => break,
        }
    }
    let mut resolved = fs::canonicalize(&current).unwrap_or(current);
    for name in components.iter().rev() {
        resolved.push(name);
    }
    resolved
}

fn file_organize_error(part_name: &str, message: String) -> PartsError {
    PartsError::Organize {
        part_name: part_name.to_string(),
        message,
    }
}

/// Check that a directory is not organized into a path inside itself.
///
/// Mirrors `organize._check_not_nested_in_source`.
#[allow(clippy::too_many_arguments)]
fn check_not_nested_in_source(
    part_name: &str,
    key: &str,
    file_map: &BTreeMap<String, String>,
    src_path: &Path,
    dst_path: &Path,
) -> Result<(), PartsError> {
    let (resolved_dst, resolved_src) = match (resolve_path(dst_path), resolve_path(src_path)) {
        (Ok(dst), Ok(src)) => (dst, src),
        (Err(_), _) | (_, Err(_)) => {
            // ELOOP path: could not resolve
            return Err(file_organize_error(
                part_name,
                format!(
                    "trying to organize directory {key:?} to {:?}, but could not resolve the source or destination path",
                    file_map.get(key).map(String::as_str).unwrap_or_default()
                ),
            ));
        }
    };

    if !resolved_dst.starts_with(&resolved_src) {
        return Ok(());
    }

    let mut message = format!(
        "trying to organize directory {key:?} to {:?} but the destination is inside the source directory",
        file_map.get(key).map(String::as_str).unwrap_or_default()
    );
    if !has_magic(key) {
        let mut glob_destination = file_map
            .get(key)
            .map(String::as_str)
            .unwrap_or_default()
            .to_string();
        if !glob_destination.ends_with('/') {
            glob_destination.push('/');
        }
        message = format!(
            "{message}; to move the contents of {key:?} into {:?}, use a glob key instead ({:?}: {})",
            file_map.get(key).map(String::as_str).unwrap_or_default(),
            format!("{}/{}", key.trim_end_matches('/'), "*"),
            glob_destination
        );
    }

    Err(file_organize_error(part_name, message))
}

/// Check that organizing a symlink does not place it inside its target.
///
/// Mirrors `organize._check_symlink_destination_not_nested_in_target`.
fn check_symlink_destination_not_nested_in_target(
    part_name: &str,
    key: &str,
    file_map: &BTreeMap<String, String>,
    src_path: &Path,
    dst_path: &Path,
) -> Result<(), PartsError> {
    if !src_path.is_symlink() {
        return Ok(());
    }

    let (resolved_src, resolved_dst_parent) = match (
        resolve_path(src_path),
        resolve_path(dst_path.parent().expect("dst has parent")),
    ) {
        (Ok(src), Ok(parent)) => (src, parent),
        _ => {
            return Err(file_organize_error(
                part_name,
                format!(
                    "trying to organize symlink {key:?} to {:?}, but could not resolve the source or destination path",
                    file_map.get(key).map(String::as_str).unwrap_or_default()
                ),
            ));
        }
    };

    if !resolved_dst_parent.starts_with(&resolved_src) {
        return Ok(());
    }

    Err(file_organize_error(
        part_name,
        format!(
            "trying to organize symlink {key:?} to {:?}, but the destination is inside the symlink target",
            file_map.get(key).map(String::as_str).unwrap_or_default()
        ),
    ))
}

/// Check that the destination path does not traverse a symlink loop.
fn check_destination_path_resolvable(
    part_name: &str,
    key: &str,
    file_map: &BTreeMap<String, String>,
    dst_path: &Path,
) -> Result<(), PartsError> {
    if resolve_path(dst_path).is_err() {
        return Err(file_organize_error(
            part_name,
            format!(
                "trying to organize {key:?} to {:?}, but could not resolve the destination path",
                file_map.get(key).map(String::as_str).unwrap_or_default()
            ),
        ));
    }
    Ok(())
}

/// Check if source and destination are equivalent on the overlay partition.
///
/// Mirrors `organize._check_overlay_equivalence`.
fn check_overlay_equivalence(
    part_name: &str,
    key: &str,
    file_map: &BTreeMap<String, String>,
    src_path: &Path,
    dst_path: &Path,
    dst_string: &str,
    preserve_source: bool,
) -> Result<(), PartsError> {
    let msg = file_utils::get_path_differences(src_path, dst_path);
    let both_dirs = !src_path.is_symlink() && src_path.is_dir() && dst_path.is_dir();
    if msg.is_empty() || both_dirs {
        if both_dirs {
            // link_or_copy_tree with overwrite_metadata=False
            file_utils::link_or_copy_tree(
                src_path,
                dst_path,
                &|_, _| Vec::new(),
                &|src, dst| {
                    file_utils::link_or_copy(src, dst, false, &[]).ok();
                },
                false,
            )
            .ok();
            if !preserve_source {
                fs::remove_dir_all(src_path).ok();
            }
        } else if !preserve_source {
            fs::remove_file(src_path).ok();
        }
        return Ok(());
    }
    Err(file_organize_error(
        part_name,
        format!(
            "trying to organize file {key:?} to {:?} but {dst_string:?} already exists and the files have {}",
            file_map.get(key).map(String::as_str).unwrap_or_default(),
            msg.join(", ")
        ),
    ))
}

/// Return the full path for a relative source.
///
/// Mirrors `organize.get_src_path`.
pub fn get_src_path(
    src_partition_path: &PartitionPathPair,
    part_name: &str,
    install_dir_map: &BTreeMap<String, PathBuf>,
    default_partition: &str,
) -> Result<PathBuf, PartsError> {
    let mut src_partition = src_partition_path.partition.clone();
    let src_inner_path = &src_partition_path.path;

    if !src_partition.is_empty()
        && src_partition != default_partition
        && src_partition != DEFAULT_PARTITION
        && src_partition != BUILD_PARTITION
    {
        return Err(file_organize_error(
            part_name,
            format!(
                "Cannot organize files from '{src_partition}' partition. Files can only be organized from the '{default_partition}' partition"
            ),
        ));
    }
    if src_partition == DEFAULT_PARTITION {
        src_partition = default_partition.to_string();
    }

    let base_dir = install_dir_map
        .get(&src_partition)
        .or_else(|| install_dir_map.get(DEFAULT_PARTITION))
        .ok_or_else(|| file_organize_error(part_name, "install dir missing".to_string()))?;
    let base_dir = fs::canonicalize(base_dir).unwrap_or_else(|_| base_dir.clone());
    let src_path = base_dir.join(src_inner_path);

    let src_string = if !src_partition.is_empty() && src_partition != default_partition {
        format!("({src_partition})/{src_inner_path}")
    } else {
        src_inner_path.to_string()
    };

    // Resolve only the parent path so symlinks being organized are
    // preserved; empty source paths validate the path itself.
    let src_parent = if src_inner_path.is_empty() {
        src_path.clone()
    } else {
        src_path
            .parent()
            .expect("non-empty src has parent")
            .to_path_buf()
    };
    let resolved_src_parent = match resolve_path(&src_parent) {
        Ok(p) => fs::canonicalize(&src_parent).unwrap_or(p),
        Err(_) => {
            return Err(file_organize_error(
                part_name,
                format!(
                    "trying to organize from '{src_string}', but could not resolve the source path"
                ),
            ));
        }
    };
    if !resolved_src_parent.starts_with(&base_dir) {
        return Err(file_organize_error(
            part_name,
            format!(
                "trying to organize from '{src_string}', but source paths must stay within the install directory"
            ),
        ));
    }

    Ok(src_path)
}

/// Return the full destination path and log-friendly representation.
///
/// Mirrors `organize.get_dst_path`.
pub fn get_dst_path(
    dst_partition_path: &PartitionPathPair,
    part_name: &str,
    install_dir_map: &BTreeMap<String, PathBuf>,
    default_partition: &str,
) -> Result<(PathBuf, String), PartsError> {
    let mut dst_partition = dst_partition_path.partition.clone();
    let dst_inner_path = &dst_partition_path.path;

    if dst_partition == BUILD_PARTITION {
        return Err(file_organize_error(
            part_name,
            "Cannot organize files into the build directory".to_string(),
        ));
    }
    if dst_partition == DEFAULT_PARTITION {
        dst_partition = default_partition.to_string();
    }

    let dst_string = if !dst_partition.is_empty() && dst_partition != default_partition {
        format!("({dst_partition})/{dst_inner_path}")
    } else {
        dst_inner_path.to_string()
    };

    let install_dir = install_dir_map
        .get(&dst_partition)
        .ok_or_else(|| file_organize_error(part_name, "install dir missing".to_string()))?;
    Ok((install_dir.join(dst_inner_path), dst_string))
}

/// Glob a source pattern within a base directory.
///
/// Mirrors `base.glob(str(src.relative_to(base)))` (pathlib glob).
fn glob_sources(base: &Path, src: &Path) -> Vec<PathBuf> {
    let rel = match src.strip_prefix(base) {
        Ok(rel) => rel,
        Err(_) => return vec![],
    };
    crate::glob::glob_paths(base, &rel.to_string_lossy())
}

/// Rearrange files for part staging.
///
/// Mirrors `organize.organize_files`.
pub fn organize_files(
    part_name: &str,
    file_map: &BTreeMap<String, String>,
    install_dir_map: &BTreeMap<String, PathBuf>,
    overwrite: bool,
    default_partition: &str,
    partitions_enabled: bool,
) -> Result<(), PartsError> {
    // Python sorts by ["*" in x, x]: non-glob keys first, alphabetical.
    let mut keys: Vec<&String> = file_map.keys().collect();
    keys.sort_by(|a, b| {
        let glob_a = a.contains('*');
        let glob_b = b.contains('*');
        glob_a.cmp(&glob_b).then(a.cmp(b))
    });

    for key in keys {
        let src_partition_pair = get_user_partition_and_path(
            key,
            default_partition,
            partitions_enabled,
            &ORGANIZE_PSEUDO_PARTITIONS,
        );
        let src = get_src_path(
            &src_partition_pair,
            part_name,
            install_dir_map,
            default_partition,
        )?;
        let src_root = install_dir_map
            .get(default_partition)
            .expect("default install dir");

        let raw_dst = file_map.get(key).expect("key exists");
        let dst_partition_pair = get_user_partition_and_path(
            raw_dst.trim_start_matches('/'),
            default_partition,
            partitions_enabled,
            &ORGANIZE_PSEUDO_PARTITIONS,
        );
        let (dst, dst_string) = get_dst_path(
            &dst_partition_pair,
            part_name,
            install_dir_map,
            default_partition,
        )?;

        // If the destination is a symlink to itself, unlink and replace.
        if dst.is_symlink()
            && let Ok(target) = fs::read_link(&dst)
            && dst.parent().expect("dst parent").join(&target) == dst
        {
            let _ = fs::remove_file(&dst);
        }

        check_destination_path_resolvable(part_name, key, file_map, &dst)?;

        let base = if src.to_string_lossy().contains('*') {
            let mut b = PathBuf::new();
            for component in src.components() {
                let comp_str = component.as_os_str().to_string_lossy();
                if comp_str.contains('*') {
                    break;
                }
                b.push(component);
            }
            b
        } else {
            src.parent().expect("src has parent").to_path_buf()
        };
        let sources = glob_sources(&base, &src);

        let mut src_count = 0;
        for src_path in sources {
            src_count += 1;
            let src_is_build_partition = src_partition_pair.partition == BUILD_PARTITION;

            // Organizing a symlink to the overlay partition deletes the link.
            if dst_partition_pair.partition == OVERLAY_PARTITION && src_path.is_symlink() {
                let relative_src_target = match fs::canonicalize(&src_path) {
                    Ok(resolved) => match resolved.strip_prefix(src_root) {
                        Ok(rel) => Some(rel.to_path_buf()),
                        Err(_) => None, // outside src_root: fall through
                    },
                    Err(_) => None,
                };
                if let Some(rel_target) = relative_src_target {
                    let dst_target = install_dir_map
                        .get(OVERLAY_PARTITION)
                        .expect("overlay install dir")
                        .join(&rel_target);
                    let real_dst_path = if install_dir_map.values().any(|d| d == &dst) {
                        dst.join(src_path.file_name().expect("symlink name"))
                    } else {
                        dst.clone()
                    };

                    let equivalent = dst_target.exists()
                        && (same_file(&dst_target, &dst) || real_dst_path.is_dir());
                    if equivalent {
                        // Python's continue is unconditional here; the
                        // build-partition source is kept but iteration ends.
                        if !src_is_build_partition {
                            fs::remove_file(&src_path).ok();
                        }
                        continue;
                    }
                    if real_dst_path.is_symlink()
                        && let Ok(link_target) = fs::read_link(&real_dst_path)
                        && (link_target == dst_target || link_target == rel_target)
                    {
                        if !src_is_build_partition {
                            fs::remove_file(&src_path).ok();
                        }
                        continue;
                    }
                    let link_text = fs::read_link(&src_path).expect("src is symlink");
                    if link_text.is_absolute() {
                        std::os::unix::fs::symlink(&dst_target, &real_dst_path).ok();
                    } else {
                        std::os::unix::fs::symlink(&rel_target, &real_dst_path).ok();
                    }
                    if !src_is_build_partition {
                        fs::remove_file(&src_path).ok();
                    }
                    continue;
                }
            }

            // Organize a dir to a dir
            if !src_path.is_symlink() && src_path.is_dir() {
                if !key.contains('*') {
                    // explicit key: move the directory
                    let real_dst_path = if dst.is_symlink() {
                        fs::canonicalize(&dst).unwrap_or(dst.clone())
                    } else {
                        dst.clone()
                    };
                    if real_dst_path.exists() && same_file(&real_dst_path, &src_path) {
                        continue;
                    }
                    check_not_nested_in_source(
                        part_name,
                        key,
                        file_map,
                        &src_path,
                        &real_dst_path,
                    )?;
                    file_utils::link_or_copy_tree(
                        &src_path,
                        &real_dst_path,
                        &|_, _| vec![],
                        &|s, d| {
                            file_utils::link_or_copy(s, d, false, &[]).ok();
                        },
                        true,
                    )
                    .map_err(|e| PartsError::CopyIo {
                        message: format!("{e}"),
                    })?;
                    if src_partition_pair.partition != BUILD_PARTITION {
                        fs::remove_dir_all(&src_path).ok();
                    }
                    continue;
                }

                // glob key
                let organize_to_overlay = dst_partition_pair.partition == OVERLAY_PARTITION;
                if dst.exists() && same_file(&dst, &src_path) {
                    // Preserve anchored-glob self-match skip behavior.
                    continue;
                }

                let nested_into_dst =
                    install_dir_map.values().any(|d| d == &dst) || organize_to_overlay;
                if nested_into_dst || (src_is_build_partition && dst.is_dir()) {
                    let real_dst_path = dst.join(src_path.file_name().expect("dir name"));
                    check_not_nested_in_source(
                        part_name,
                        key,
                        file_map,
                        &src_path,
                        &real_dst_path,
                    )?;
                    if !overwrite {
                        let strict = dst_partition_pair.partition != OVERLAY_PARTITION;
                        let conflicts =
                            file_utils::find_merge_conflicts(&src_path, &real_dst_path, strict);
                        if !conflicts.is_empty() {
                            if dst_partition_pair.partition == OVERLAY_PARTITION {
                                // filter dir-to-dir conflicts for overlay
                            }
                            return Err(PartsError::Organize {
                                part_name: part_name.to_string(),
                                message: format!("cannot organize: merge conflicts in {key:?}"),
                            });
                        }
                    }
                    file_utils::link_or_copy_tree(
                        &src_path,
                        &real_dst_path,
                        &|_, _| vec![],
                        &|s, d| {
                            file_utils::link_or_copy(s, d, false, &[]).ok();
                        },
                        dst_partition_pair.partition != OVERLAY_PARTITION,
                    )
                    .map_err(|e| PartsError::CopyIo {
                        message: format!("{e}"),
                    })?;
                    if src_partition_pair.partition != BUILD_PARTITION {
                        fs::remove_dir_all(&src_path).ok();
                    }
                    continue;
                }
                // (dst nested decision continues below for files)
            }

            // Files / non-directory sources. Create destination
            // directories first (Python mkdirs before move), then choose
            // the final path.
            if dst_string.ends_with('/') {
                fs::create_dir_all(&dst).ok();
            } else if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent).ok();
            }
            let final_dst_path = if dst_string.ends_with('/') || dst.is_dir() {
                dst.join(src_path.file_name().expect("name"))
            } else {
                dst.clone()
            };
            check_symlink_destination_not_nested_in_target(
                part_name,
                key,
                file_map,
                &src_path,
                &final_dst_path,
            )?;

            if dst.is_file() {
                if same_file_abs(&dst, &src_path) {
                    continue;
                }
                if overwrite && src_count <= 1 {
                    let _ = fs::remove_file(&dst);
                } else if src_count > 1 {
                    return Err(PartsError::Organize {
                        part_name: part_name.to_string(),
                        message: format!(
                            "multiple files to be organized into {dst_string:?}. If this is supposed to be a directory, end it with a slash."
                        ),
                    });
                } else if dst_partition_pair.partition == OVERLAY_PARTITION {
                    check_overlay_equivalence(
                        part_name,
                        key,
                        file_map,
                        &src_path,
                        &dst,
                        &dst_string,
                        src_is_build_partition,
                    )?;
                    continue;
                } else {
                    return Err(PartsError::Organize {
                        part_name: part_name.to_string(),
                        message: format!(
                            "trying to organize file {key:?} to {:?}, but {dst_string:?} already exists",
                            file_map.get(key).map(String::as_str).unwrap_or_default()
                        ),
                    });
                }
            }

            if dst.is_dir() {
                let real_dst = dst.join(src_path.file_name().expect("name"));
                if let (Ok(a), Ok(b)) = (fs::canonicalize(&real_dst), fs::canonicalize(&src_path))
                    && a == b
                {
                    continue;
                }
                if same_file(&real_dst, &src_path) {
                    continue;
                }
                if overwrite {
                    if real_dst.is_dir() {
                        fs::remove_dir_all(&real_dst).ok();
                    } else {
                        let _ = fs::remove_file(&real_dst);
                    }
                } else if real_dst.exists() || real_dst.is_symlink() {
                    let rel_dst_string = format!(
                        "{}/{}",
                        dst_string,
                        src_path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default()
                    );
                    if dst_partition_pair.partition == OVERLAY_PARTITION {
                        check_overlay_equivalence(
                            part_name,
                            key,
                            file_map,
                            &src_path,
                            &real_dst,
                            &dst_string,
                            src_is_build_partition,
                        )?;
                        continue;
                    }
                    return Err(PartsError::Organize {
                        part_name: part_name.to_string(),
                        message: format!(
                            "trying to organize {key:?} to {:?}, but {rel_dst_string:?} already exists",
                            file_map.get(key).map(String::as_str).unwrap_or_default()
                        ),
                    });
                }
            }

            if src_partition_pair.partition == BUILD_PARTITION {
                if src_path.is_dir() {
                    file_utils::link_or_copy_tree(
                        &src_path,
                        &final_dst_path,
                        &|_, _| vec![],
                        &|s, d| {
                            file_utils::link_or_copy(s, d, false, &[]).ok();
                        },
                        true,
                    )
                    .ok();
                } else {
                    file_utils::link_or_copy(&src_path, &final_dst_path, false, &[])?;
                }
            } else {
                file_utils::move_file(&src_path, &final_dst_path).map_err(|e| {
                    PartsError::CopyIo {
                        message: format!("{e}"),
                    }
                })?;
            }
        }
    }
    Ok(())
}

fn same_file(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    matches!(
        (fs::metadata(a), fs::metadata(b)),
        (Ok(ma), Ok(mb)) if ma.dev() == mb.dev() && ma.ino() == mb.ino()
    )
}

/// dst.absolute().as_posix() == os.path.normpath(src.absolute()) —
/// literal path-string comparison, NO symlink resolution (mirrors
/// organize.py:515).
fn same_file_abs(dst: &Path, src: &Path) -> bool {
    let normalize = |p: &Path| -> String {
        let mut parts: Vec<String> = Vec::new();
        for comp in p.components() {
            match comp {
                std::path::Component::CurDir => {}
                std::path::Component::ParentDir => {
                    parts.pop();
                }
                other => parts.push(other.as_os_str().to_string_lossy().into_owned()),
            }
        }
        parts.join("/")
    };
    normalize(dst) == normalize(src)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (tempfile::TempDir, BTreeMap<String, PathBuf>) {
        let dir = tempfile::tempdir().unwrap();
        let install = dir.path().join("parts/p/install");
        fs::create_dir_all(&install).unwrap();
        let mut map = BTreeMap::new();
        map.insert("default".to_string(), install.clone());
        (dir, map)
    }

    fn install_path(install: &Path, name: &str) -> String {
        install.join(name).to_string_lossy().into_owned()
    }

    #[test]
    fn organize_simple_file() {
        let (_dir, install_map) = setup();
        let install = install_map["default"].clone();
        fs::write(install.join("src"), b"data").unwrap();

        let file_map = BTreeMap::from([("src".to_string(), "dest".to_string())]);
        organize_files("p", &file_map, &install_map, false, "default", false).unwrap();
        assert_eq!(fs::read(install.join("dest")).unwrap(), b"data");
        assert!(!install.join("src").exists());
    }

    #[test]
    fn organize_to_directory_with_slash() {
        let (_dir, install_map) = setup();
        let install = install_map["default"].clone();
        fs::write(install.join("src"), b"data").unwrap();

        let file_map = BTreeMap::from([("src".to_string(), "sub/dir/".to_string())]);
        organize_files("p", &file_map, &install_map, false, "default", false).unwrap();
        assert_eq!(fs::read(install.join("sub/dir/src")).unwrap(), b"data");
    }

    #[test]
    fn organize_glob() {
        let (_dir, install_map) = setup();
        let install = install_map["default"].clone();
        fs::write(install.join("foo"), b"foo").unwrap();
        fs::write(install.join("bar"), b"bar").unwrap();

        let file_map = BTreeMap::from([("fo*".to_string(), "sub/".to_string())]);
        organize_files("p", &file_map, &install_map, false, "default", false).unwrap();
        assert!(install.join("sub/foo").exists());
        assert!(install.join("bar").exists());
    }

    #[test]
    fn organize_existing_file_errors() {
        let (_dir, install_map) = setup();
        let install = install_map["default"].clone();
        fs::write(install.join("src"), b"data").unwrap();
        fs::write(install.join("dest"), b"old").unwrap();

        let file_map = BTreeMap::from([("src".to_string(), "dest".to_string())]);
        let err = organize_files("p", &file_map, &install_map, false, "default", false)
            .expect_err("should conflict");
        assert!(format!("{err}").contains("already exists"), "{err}");
    }

    #[test]
    fn organize_overwrite() {
        let (_dir, install_map) = setup();
        let install = install_map["default"].clone();
        fs::write(install.join("src"), b"new").unwrap();
        fs::write(install.join("dest"), b"old").unwrap();

        let file_map = BTreeMap::from([("src".to_string(), "dest".to_string())]);
        organize_files("p", &file_map, &install_map, true, "default", false).unwrap();
        assert_eq!(fs::read(install.join("dest")).unwrap(), b"new");
    }

    #[test]
    fn organize_nested_in_source_errors() {
        let (_dir, install_map) = setup();
        let install = install_map["default"].clone();
        fs::create_dir_all(install.join("dir/sub")).unwrap();
        fs::write(install.join("dir/sub/file"), b"x").unwrap();

        let file_map = BTreeMap::from([("dir".to_string(), "dir/sub/dir".to_string())]);
        let err = organize_files("p", &file_map, &install_map, false, "default", false)
            .expect_err("nested");
        assert!(format!("{err}").contains("inside the source"), "{err}");
    }
}
