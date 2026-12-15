//! Source outdatedness checks.
//!
//! Ports the `LocalSource.check_if_outdated` walk
//! (`craft_parts/sources/local_source.py`) to Rust: walk the source tree,
//! lstat each entry against the pull state file's mtime, and collect the
//! relative paths of anything newer. Ignore patterns are glob patterns
//! applied at the source root (and the process cwd, matching the Python
//! `_ignore` helper, which only patterns at those two directories).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The result of a source outdatedness check.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OutdatedContents {
    pub files: Vec<String>,
    pub dirs: Vec<String>,
}

/// Compute whether the source tree at `source` contains entries newer than
/// the state file at `state_file`, mirroring `LocalSource.check_if_outdated`.
///
/// `ignore_patterns` are the patterns to apply at the source root, matching
/// the Python-side `_ignore` helper: every basename globbed under the source
/// root (and under the process cwd, if the walk ever reaches it) is excluded
/// from the walk by *name*, mirroring `os.walk` pruning.
pub fn check_source_outdated(
    source: &Path,
    state_file: &Path,
    ignore_patterns: &[String],
) -> OutdatedContents {
    let mut result = OutdatedContents::default();

    let target_mtime = match state_file.metadata() {
        Ok(metadata) => match metadata.modified() {
            Ok(mtime) => mtime,
            Err(_) => return result,
        },
        // No state file: nothing to compare against, same as Python
        // (FileNotFoundError -> False).
        Err(_) => return result,
    };

    // Names ignored at the source root (Python's `_ignore` semantics).
    let ignored_names = root_ignored_names(source, ignore_patterns);

    // Python also re-globs the patterns when the walk reaches the process
    // cwd (the `_ignore` helper matches the current directory against both
    // bindings); usually the cwd is outside the source tree and this is
    // never hit.
    let cwd = std::env::current_dir().ok();

    walk_tree(
        source,
        source,
        &ignored_names,
        ignore_patterns,
        cwd.as_deref(),
        target_mtime,
        &mut result,
    );
    result.files.sort();
    result.dirs.sort();
    result
}

/// Collect the basenames matched by any ignore pattern under `root`.
fn ignored_names_under(root: &Path, patterns: &[String]) -> BTreeSet<String> {
    let mut ignored = BTreeSet::new();
    for pattern in patterns {
        // Python: `[f.name for f in directory.glob(pattern)]`, where the
        // matched basenames are then excluded by name at every walk level.
        for path in crate::glob::glob_paths(root, pattern) {
            if let Some(name) = path.file_name() {
                ignored.insert(name.to_string_lossy().to_string());
            }
        }
    }
    ignored
}

/// Names ignored at the source root (Python's `_ignore` semantics).
fn root_ignored_names(source: &Path, patterns: &[String]) -> BTreeSet<String> {
    ignored_names_under(source, patterns)
}

#[allow(clippy::too_many_arguments)]
fn walk_tree(
    source_root: &Path,
    current: &Path,
    ignored_names: &BTreeSet<String>,
    patterns: &[String],
    cwd: Option<&Path>,
    target_mtime: std::time::SystemTime,
    result: &mut OutdatedContents,
) {
    let Ok(entries) = std::fs::read_dir(current) else {
        return;
    };
    // Python re-globs the patterns against the process cwd when the walk
    // reaches it (see `_ignore`).
    let mut ignored = ignored_names.clone();
    if Some(current) == cwd {
        ignored.extend(ignored_names_under(current, patterns));
    }
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy().to_string();
        if ignored.contains(&name_str) {
            continue;
        }
        let path = entry.path();
        let metadata = match entry.metadata() {
            Ok(metadata) => metadata,
            Err(_) => continue,
        };
        let is_symlink = path.is_symlink();
        let mtime = match metadata.modified() {
            Ok(mtime) => mtime,
            Err(_) => continue,
        };

        if metadata.is_dir() && !is_symlink {
            if mtime >= target_mtime {
                // Don't descend into directories newer than the state file:
                // they're copied entirely (matches Python's behavior).
                result.dirs.push(rel_path(source_root, &path));
            } else {
                walk_tree(
                    source_root,
                    &path,
                    &ignored,
                    patterns,
                    cwd,
                    target_mtime,
                    result,
                );
            }
        } else if mtime >= target_mtime {
            // Files, and symlinks to directories, are treated as files.
            result.files.push(rel_path(source_root, &path));
        }
    }
}

fn rel_path(source_root: &Path, path: &Path) -> String {
    path.strip_prefix(source_root)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

/// A source description for the outdatedness check, sent from Python.
///
/// Mirrors the fields `get_source_handler` dispatches on: the source
/// string and its declared/inferred type. Only `local` sources get the
/// tree walk; every other type returns "unsupported" like the Python
/// base class.
#[derive(Debug, Clone)]
pub struct SourceSpec {
    pub part_name: String,
    pub source: String,
    pub source_type: Option<String>,
    pub ignore_patterns: Vec<String>,
}

/// Compute source outdatedness for one part, mirroring the dispatch in
/// `craft_parts.sources.get_source_handler` + `StateManager.check_if_outdated`.
///
/// Returns `Ok(None)` when the source handler doesn't support update checks
/// (`SourceUpdateUnsupported`) or the source tree/state file can't be
/// examined; `Ok(Some(...))` carries the outdated files/dirs when the source
/// changed.
pub fn source_outdated_for_part(work_dir: &Path, spec: &SourceSpec) -> Option<OutdatedContents> {
    if spec.source.is_empty() {
        return None;
    }

    // Python's `_get_source_handler_class`: an explicit source-type wins,
    // otherwise the type is inferred from the URI shape. Patterns ported
    // from each source model.
    let source_type = spec
        .source_type
        .clone()
        .unwrap_or_else(|| infer_source_type(&spec.source));

    // Only the local source handler supports `check_if_outdated`; every
    // other handler raises SourceUpdateUnsupported (base.py:164).
    if source_type != "local" {
        return None;
    }

    // Python's LocalSource resolves the source relative to cwd.
    let source_path = PathBuf::from(&spec.source);
    let source_path = if source_path.is_absolute() {
        source_path
    } else {
        std::env::current_dir().ok()?.join(source_path)
    };

    let state_file = work_dir
        .join("parts")
        .join(&spec.part_name)
        .join("state")
        .join("pull");

    Some(check_source_outdated(
        &source_path,
        &state_file,
        &spec.ignore_patterns,
    ))
}

/// Infer the source type from a source URI, mirroring the patterns in
/// `craft_parts/sources/*.py` (`get_source_type_from_uri`).
fn infer_source_type(source: &str) -> String {
    // Order matters: these are checked in registration order in Python
    // (_MANDATORY_SOURCES insertion order: local, tar, git, snap, zip,
    // deb, file, rpm, 7z — "local" has no pattern so it never matches
    // here).
    let patterns: &[(&str, &str)] = &[
        ("tar", r"\.(tar(\.[a-z0-9]+)?|tgz)$"),
        ("git", r"(^git(\+.+:|[@:])|\.git$)"),
        ("snap", r"\.snap$"),
        ("zip", r"\.zip$"),
        ("deb", r"\.deb$"),
        ("rpm", r"\.rpm$"),
        ("7z", r"\.7z$"),
    ];
    for (name, pattern) in patterns {
        if let Ok(re) = regex::Regex::new(pattern)
            && re.is_match(source)
        {
            return (*name).to_string();
        }
    }
    // Special case for the "local" source (sources.py:227): a path to an
    // existing directory.
    if Path::new(source).is_dir() {
        return "local".to_string();
    }
    // Python raises InvalidSourceType here; the StateManager call path
    // never reaches this for validated projects, and the planner treats
    // unknown types as unsupported.
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write(path: &Path, contents: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("mkdir");
        }
        fs::write(path, contents).expect("write");
    }

    #[test]
    fn unchanged_tree_is_not_outdated() {
        let dir = tempfile::tempdir().expect("tempdir");
        let source = dir.path().join("src");
        write(&source.join("a.txt"), "a");
        let state = dir.path().join("state");
        write(&state, "");

        // Ensure the state file is newer than the source.
        let state_mtime = state.metadata().expect("meta").modified().expect("mtime");
        filetime::set_file_mtime(
            source.join("a.txt"),
            filetime::FileTime::from_system_time(state_mtime - std::time::Duration::from_secs(10)),
        )
        .expect("touch");

        let result = check_source_outdated(&source, &state, &[]);
        assert!(result.files.is_empty(), "{:?}", result.files);
        assert!(result.dirs.is_empty(), "{:?}", result.dirs);
    }

    #[test]
    fn newer_file_is_outdated() {
        let dir = tempfile::tempdir().expect("tempdir");
        let source = dir.path().join("src");
        write(&source.join("a.txt"), "a");
        let state = dir.path().join("state");
        write(&state, "");

        // Make the source newer than the state file.
        let st = state.metadata().expect("meta");
        let old_mtime = st.modified().expect("mtime");
        filetime::set_file_mtime(
            source.join("a.txt"),
            filetime::FileTime::from_system_time(old_mtime + std::time::Duration::from_secs(10)),
        )
        .expect("touch");

        let result = check_source_outdated(&source, &state, &[]);
        assert_eq!(result.files, vec!["a.txt"]);
        assert!(result.dirs.is_empty());
    }

    #[test]
    fn missing_state_file_is_not_outdated() {
        let dir = tempfile::tempdir().expect("tempdir");
        let source = dir.path().join("src");
        write(&source.join("a.txt"), "a");
        let result = check_source_outdated(&source, &dir.path().join("no-state"), &[]);
        assert!(result.files.is_empty());
        assert!(result.dirs.is_empty());
    }

    #[test]
    fn ignore_patterns_exclude_names() {
        let dir = tempfile::tempdir().expect("tempdir");
        let source = dir.path().join("src");
        write(&source.join("skipme.txt"), "s");
        write(&source.join("keep.txt"), "k");
        let state = dir.path().join("state");
        write(&state, "");
        let st_mtime = state.metadata().expect("meta").modified().expect("mtime");
        filetime::set_file_mtime(
            source.join("skipme.txt"),
            filetime::FileTime::from_system_time(st_mtime + std::time::Duration::from_secs(10)),
        )
        .expect("touch");
        filetime::set_file_mtime(
            source.join("keep.txt"),
            filetime::FileTime::from_system_time(st_mtime + std::time::Duration::from_secs(10)),
        )
        .expect("touch");

        let result = check_source_outdated(&source, &state, &["skipme.txt".to_string()]);
        assert_eq!(result.files, vec!["keep.txt"]);
    }

    #[test]
    fn newer_directory_not_descended() {
        let dir = tempfile::tempdir().expect("tempdir");
        let source = dir.path().join("src");
        write(&source.join("sub").join("inner.txt"), "i");
        let state = dir.path().join("state");
        write(&state, "");
        let st_mtime = state.metadata().expect("meta").modified().expect("mtime");
        filetime::set_file_mtime(
            source.join("sub"),
            filetime::FileTime::from_system_time(st_mtime + std::time::Duration::from_secs(10)),
        )
        .expect("touch");

        let result = check_source_outdated(&source, &state, &[]);
        assert!(result.files.is_empty());
        assert_eq!(result.dirs, vec!["sub"]);
    }

    #[test]
    fn relative_paths_reported() {
        let dir = tempfile::tempdir().expect("tempdir");
        let source = dir.path().join("src");
        write(&source.join("deep").join("nested").join("f.txt"), "f");
        let state = dir.path().join("state");
        write(&state, "");
        let st_mtime = state.metadata().expect("meta").modified().expect("mtime");
        // Explicit mtimes for everything in the tree: tmpfs mtime granularity
        // quantizes creations in the same call to identical values, making
        // "same mtime" compare as outdated.
        filetime::set_file_mtime(
            source.join("deep").join("nested"),
            filetime::FileTime::from_system_time(st_mtime - std::time::Duration::from_secs(10)),
        )
        .expect("touch");
        filetime::set_file_mtime(
            source.join("deep"),
            filetime::FileTime::from_system_time(st_mtime - std::time::Duration::from_secs(10)),
        )
        .expect("touch");
        filetime::set_file_mtime(
            source.join("deep").join("nested").join("f.txt"),
            filetime::FileTime::from_system_time(st_mtime + std::time::Duration::from_secs(10)),
        )
        .expect("touch");

        let result = check_source_outdated(&source, &state, &[]);
        assert_eq!(result.files, vec!["deep/nested/f.txt"]);
    }

    #[test]
    fn unchanged_subtree_not_outdated() {
        let dir = tempfile::tempdir().expect("tempdir");
        let source = dir.path().join("src");
        write(&source.join("deep").join("nested").join("f.txt"), "f");
        let state = dir.path().join("state");
        write(&state, "");
        let st_mtime = state.metadata().expect("meta").modified().expect("mtime");
        filetime::set_file_mtime(
            source.join("deep").join("nested"),
            filetime::FileTime::from_system_time(st_mtime - std::time::Duration::from_secs(10)),
        )
        .expect("touch");
        filetime::set_file_mtime(
            source.join("deep"),
            filetime::FileTime::from_system_time(st_mtime - std::time::Duration::from_secs(10)),
        )
        .expect("touch");
        filetime::set_file_mtime(
            source.join("deep").join("nested").join("f.txt"),
            filetime::FileTime::from_system_time(st_mtime - std::time::Duration::from_secs(10)),
        )
        .expect("touch");

        let result = check_source_outdated(&source, &state, &[]);
        assert!(result.files.is_empty(), "{:?}", result.files);
        assert!(result.dirs.is_empty(), "{:?}", result.dirs);
    }
}
