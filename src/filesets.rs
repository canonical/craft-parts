//! Fileset filtering and migratable-file listing.
//!
//! Mirrors `craft_parts/executor/filesets.py`: `Fileset` entry
//! normalization and combination, and `migratable_filesets` — the
//! selection of files/dirs from a source tree for stage/prime migration.

use std::collections::{BTreeSet, HashSet};
use std::path::{MAIN_SEPARATOR, Path, PathBuf};

use crate::lifecycle_error::PartsError;

/// A list of filepath strings to include or exclude.
///
/// Mirrors `filesets.Fileset`. Entries are normalized to begin with a
/// partition: `foo` becomes `(default)/foo`. Excluded entries are those
/// beginning with a hyphen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fileset {
    name: String,
    list: Vec<String>,
    default_partition: String,
    partitions_enabled: bool,
}

impl Fileset {
    pub fn new(
        entries: &[&str],
        name: &str,
        default_partition: &str,
        partitions_enabled: bool,
    ) -> Result<Fileset, PartsError> {
        Fileset::validate_entries(entries, name)?;
        Ok(Fileset {
            name: name.to_string(),
            default_partition: default_partition.to_string(),
            partitions_enabled,
            list: entries
                .iter()
                .map(|e| normalize_entry(e, default_partition, true, partitions_enabled))
                .collect(),
        })
    }

    /// The fileset name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The normalized entry list.
    pub fn entries(&self) -> &[String] {
        &self.list
    }

    /// Entries that do not begin with a hyphen.
    pub fn includes(&self) -> Vec<String> {
        self.list
            .iter()
            .filter(|x| !x.starts_with('-'))
            .cloned()
            .collect()
    }

    /// Entries whose leading hyphen has been stripped.
    pub fn excludes(&self) -> Vec<String> {
        self.list
            .iter()
            .filter(|x| x.starts_with('-'))
            .map(|x| x[1..].to_string())
            .collect()
    }

    /// Remove an entry (normalized the same way as construction).
    pub fn remove(&mut self, item: &str) {
        let normalized =
            normalize_entry(item, &self.default_partition, true, self.partitions_enabled);
        if let Some(index) = self.list.iter().position(|x| *x == normalized) {
            self.list.remove(index);
        }
    }

    /// Combine this fileset with another, mirroring `Fileset.combine`
    /// including its in-place set semantics.
    pub fn combine(&mut self, other: &Fileset) -> Result<(), FilesetConflict> {
        let mut to_combine = false;
        let wildcard = normalize_entry("*", &self.default_partition, false, true);
        if self.entries().contains(&wildcard) {
            to_combine = true;
            self.remove("*");
        }

        let other_excludes: HashSet<String> = other.excludes().into_iter().collect();
        let my_includes: HashSet<String> = self.includes().into_iter().collect();

        let contradicting: Vec<String> =
            other_excludes.intersection(&my_includes).cloned().collect();
        if !contradicting.is_empty() {
            return Err(FilesetConflict { contradicting });
        }

        // combine if the fileset is only excludes (an empty fileset is
        // NOT only-excludes: Python's `{x[0] for x in []} == {"-"}` is False)
        if !self.list.is_empty() && self.list.iter().all(|x| x.starts_with('-')) {
            to_combine = true;
        }

        if to_combine {
            let mut combined: HashSet<String> = self.list.iter().cloned().collect();
            for entry in &other.list {
                combined.insert(entry.clone());
            }
            self.list = combined.into_iter().collect();
        }

        Ok(())
    }
}

/// The contradiction sets `Fileset.combine` reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilesetConflict {
    pub contradicting: Vec<String>,
}

impl std::fmt::Display for FilesetConflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "contradictory filesets: {:?}", self.contradicting)
    }
}

fn fileset_error(name: String, message: String) -> PartsError {
    PartsError::Fileset { name, message }
}

impl Fileset {
    /// Validate entries are not absolute filepaths. Mirrors
    /// `_validate_entries`: the hyphen is stripped by `_split_entry`
    /// before the check, and the message uses Python's `repr` (single
    /// quotes).
    fn validate_entries(entries: &[&str], name: &str) -> Result<(), PartsError> {
        for entry in entries {
            let filepath = entry.strip_prefix('-').unwrap_or(entry);
            if filepath.starts_with('/') {
                return Err(fileset_error(
                    name.to_string(),
                    format!("path '{filepath}' must be relative."),
                ));
            }
        }
        Ok(())
    }
}

/// Normalize an entry to begin with a partition.
///
/// Mirrors `filesets.normalize_entry`. `foo` becomes `(default)/foo`. A
/// leading `\` escape marker is kept before the generated partition
/// prefix. For user entries, a parenthesised name that isn't a valid
/// special partition is a regular path component (partitions disabled).
pub fn normalize_entry(
    entry: &str,
    default_partition: &str,
    user_entry: bool,
    partitions_enabled: bool,
) -> String {
    normalize_entry_full(
        entry,
        default_partition,
        user_entry,
        partitions_enabled,
        &[],
    )
}

pub fn normalize_entry_full(
    entry: &str,
    default_partition: &str,
    user_entry: bool,
    partitions_enabled: bool,
    special_partitions: &[&str],
) -> String {
    // Escaped entries keep the marker before the generated partition
    // prefix and skip hyphen-prefix splitting: Python's normalize_entry
    // short-circuits to prefix="" for a leading backslash, so the escape
    // marker protects the whole entry, including any hyphen.
    let (escape, entry_body) = match entry.strip_prefix('\\') {
        Some(rest) => ("\\", rest),
        None => ("", entry),
    };
    let (prefix, file) = if escape.is_empty() && entry_body.starts_with('-') {
        ("-", &entry_body[1..])
    } else {
        ("", entry_body)
    };

    // With partitions disabled a user entry's parenthesised name is a
    // regular path component; non-user entries (internal) always parse
    // partition prefixes.
    let pair = crate::partitions::get_user_partition_and_path(
        file,
        default_partition,
        !user_entry || partitions_enabled,
        special_partitions,
    );

    format!("{escape}{prefix}({})/{}", pair.partition, pair.path)
}

/// Determine the files to migrate from a directory based on a fileset.
///
/// Mirrors `filesets.migratable_filesets`.
pub fn migratable_filesets(
    fileset: &Fileset,
    srcdir: &Path,
    default_partition: &str,
    partition: &str,
) -> Result<(BTreeSet<String>, BTreeSet<String>), String> {
    let (includes, excludes) = get_file_list(fileset, partition, default_partition);

    let include_files = generate_include_set(srcdir, &includes);
    let (exclude_files, exclude_dirs) = generate_exclude_set(srcdir, &excludes);

    let mut files: BTreeSet<String> = include_files;
    for exclude in exclude_files {
        files.remove(&exclude);
    }
    // Remove files inside excluded directories (file parents checked
    // against the exclude-dir set).
    if !exclude_dirs.is_empty() {
        files.retain(|file| {
            let mut parent = Path::new(file)
                .parent()
                .map(|p| p.to_string_lossy().into_owned());
            while let Some(current) = parent {
                if current != "." && exclude_dirs.contains(&current) {
                    return false;
                }
                parent = Path::new(&current)
                    .parent()
                    .map(|p| p.to_string_lossy().into_owned());
            }
            !exclude_dirs.contains(file)
        });
    }

    // Separate dirs from files (dirs are symlinks-to-dirs excluded).
    let dirs: BTreeSet<String> = files
        .iter()
        .filter(|f| {
            let p = srcdir.join(f);
            p.is_dir() && !p.is_symlink()
        })
        .cloned()
        .collect();

    let files: BTreeSet<String> = files.difference(&dirs).cloned().collect();

    let all_dirs: BTreeSet<String> = dirs;
    // Mirror Python: resolve each FILE first, then collect the parents of
    // the resolved paths. Resolving the file first follows symlinked
    // parents so a top-level symlink dir contributes its target's path.
    let mut resolved_files: BTreeSet<String> = BTreeSet::new();
    for file in &files {
        resolved_files.insert(get_resolved_relative_path(file, srcdir)?);
    }
    // Parent directories of each resolved file: ALL ancestors up to
    // the base (Python: while dirname != Path('.')).
    let mut resolved_file_parents: BTreeSet<String> = BTreeSet::new();
    for f in &resolved_files {
        let mut dirname = Path::new(f)
            .parent()
            .map(|d| d.to_string_lossy().into_owned())
            .unwrap_or_default();
        while !dirname.is_empty() && dirname != "." {
            resolved_file_parents.insert(dirname.clone());
            dirname = match Path::new(&dirname).parent() {
                Some(p) => p.to_string_lossy().into_owned(),
                None => break,
            };
        }
    }
    let resolved_dirs: BTreeSet<String> = all_dirs
        .iter()
        .chain(resolved_file_parents.iter())
        .map(|d| get_resolved_relative_path(d, srcdir))
        .collect::<Result<BTreeSet<String>, String>>()?;

    Ok((resolved_files, resolved_dirs))
}

/// Split a fileset into include/exclude lists filtered for a partition.
///
/// Mirrors `filesets._get_file_list`.
fn get_file_list(
    fileset: &Fileset,
    partition: &str,
    default_partition: &str,
) -> (Vec<String>, Vec<String>) {
    let mut includes = Vec::new();
    let mut excludes = Vec::new();

    for item in fileset.entries() {
        if let Some(exclude) = item.strip_prefix('-') {
            excludes.push(exclude.to_string());
        } else if let Some(escaped) = item.strip_prefix('\\') {
            includes.push(escaped.to_string());
        } else {
            includes.push(item.clone());
        }
    }

    let process = |list: Vec<String>| -> Vec<String> {
        list.into_iter()
            .map(|file| crate::partitions::get_partition_and_path(&file, default_partition))
            .filter(|pair| pair.partition == partition)
            .map(|pair| pair.path)
            .collect()
    };
    let processed_includes = process(includes);
    let processed_excludes = process(excludes);

    (
        if processed_includes.is_empty() {
            vec!["*".to_string()]
        } else {
            processed_includes
        },
        processed_excludes,
    )
}

/// Expand include filters against the source tree.
///
/// Mirrors `filesets._generate_include_set`. Globs are evaluated by the
/// `glob` module's pathlib semantics (see module docs there).
fn generate_include_set(directory: &Path, includes: &[String]) -> BTreeSet<String> {
    use crate::glob;
    let mut include_files: HashSet<PathBuf> = HashSet::new();

    for include in includes {
        if include.contains('*') {
            let matches = glob::glob_paths(directory, include);
            include_files.extend(matches);
            if !include.starts_with('.') {
                for hidden_file in glob::glob_paths(directory, &format!(".{include}")) {
                    include_files.remove(&hidden_file);
                    for sub in glob::glob_paths(&hidden_file, include) {
                        include_files.remove(&sub);
                    }
                }
            }
        } else {
            include_files.insert(directory.join(include));
        }
    }

    let base_str = format!("{}{}", directory.to_string_lossy(), MAIN_SEPARATOR);
    let mut relative_include_files: HashSet<String> = include_files
        .iter()
        .map(|x| strip_base(&base_str, x))
        .collect();

    // Expand include dirs so an exclude like '*/*.so' matches files from
    // an include like 'lib'.
    for include_dir in include_files
        .iter()
        .filter(|x| x.is_dir() && !x.is_symlink())
    {
        for entry in walkdir::WalkDir::new(include_dir).min_depth(1) {
            match entry {
                Ok(entry) => {
                    relative_include_files.insert(strip_base(&base_str, entry.path()));
                }
                Err(_) => continue,
            }
        }
    }

    relative_include_files.into_iter().collect()
}

/// Expand exclude filters against the source tree.
///
/// Mirrors `filesets._generate_exclude_set`.
fn generate_exclude_set(
    directory: &Path,
    excludes: &[String],
) -> (BTreeSet<String>, BTreeSet<String>) {
    use crate::glob;
    let mut absolute_exclude_files: HashSet<PathBuf> = HashSet::new();

    for exclude in excludes {
        let matches = glob::glob_paths(directory, exclude);
        absolute_exclude_files.extend(matches);
    }

    let base_str = format!("{}{}", directory.to_string_lossy(), MAIN_SEPARATOR);
    let exclude_dirs: BTreeSet<String> = absolute_exclude_files
        .iter()
        .filter(|x| x.is_dir())
        .map(|x| strip_base(&base_str, x))
        .collect();
    let exclude_files: BTreeSet<String> = absolute_exclude_files
        .iter()
        .map(|x| strip_base(&base_str, x))
        .collect();

    (exclude_files, exclude_dirs)
}

/// Strip the base path prefix, mirroring `filesets._strip_base`.
fn strip_base(base_str: &str, path: &Path) -> String {
    let path_str = path.to_string_lossy();
    if let Some(stripped) = path_str.strip_prefix(base_str) {
        return stripped.to_string();
    }
    // os.path.relpath(path, base) — for our inputs this is the identity
    // on in-tree paths; the prefix case above covers the normal path.
    path_str.to_string()
}

/// Resolve a relative path against the base directory, following symlinks
/// in parent components only. Mirrors `filesets._get_resolved_relative_path`.
/// Errors when the resolved path escapes the base directory (Python raises
/// ValueError there).
fn get_resolved_relative_path(
    relative_path: &str,
    base_directory: &Path,
) -> Result<String, String> {
    let (parent, filename) = match relative_path.rsplit_once('/') {
        Some((parent, filename)) if !parent.is_empty() && parent != "." => (parent, filename),
        _ => return Ok(filename_of(relative_path).to_string()),
    };

    let base_key =
        std::fs::canonicalize(base_directory).unwrap_or_else(|_| base_directory.to_path_buf());
    let parent_real = std::fs::canonicalize(base_key.join(parent))
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| base_key.join(parent).to_string_lossy().into_owned());
    let rel = pathdiff(
        &format!("{parent_real}/{filename}"),
        &base_key.to_string_lossy(),
    );
    if rel == ".." || rel.starts_with("../") {
        return Err(format!(
            "'{filename}' not in the subpath of '{}'",
            base_key.to_string_lossy()
        ));
    }
    Ok(rel)
}

/// Relative path between two absolute strings (simple pathdiff).
fn pathdiff(path: &str, start: &str) -> String {
    let path_parts: Vec<&str> = path.split('/').collect();
    let start_parts: Vec<&str> = start.split('/').collect();
    let mut i = 0;
    while i < path_parts.len() && i < start_parts.len() && path_parts[i] == start_parts[i] {
        i += 1;
    }
    let mut parts: Vec<String> = Vec::new();
    for _ in i..start_parts.len() {
        parts.push("..".to_string());
    }
    for part in &path_parts[i..] {
        parts.push(part.to_string());
    }
    parts.join("/")
}

fn filename_of(path: &str) -> &str {
    match path.rfind('/') {
        Some(index) => &path[index + 1..],
        None => path,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fileset_normalization_and_split() {
        let fs = Fileset::new(&["foo", "-bar", "\\-baz"], "stage", "default", false).unwrap();
        assert_eq!(
            fs.entries(),
            &[
                "(default)/foo".to_string(),
                "-(default)/bar".to_string(),
                r"\(default)/-baz".to_string(),
            ]
        );
        assert_eq!(
            fs.includes(),
            vec!["(default)/foo".to_string(), r"\(default)/-baz".to_string()]
        );
        assert_eq!(fs.excludes(), vec!["(default)/bar".to_string()]);
    }

    #[test]
    fn fileset_remove_normalizes() {
        let mut fs = Fileset::new(&["foo", "bar"], "", "default", false).unwrap();
        fs.remove("bar");
        assert_eq!(fs.entries(), &["(default)/foo".to_string()]);
    }

    #[test]
    fn fileset_combine_wildcard() {
        let mut a = Fileset::new(&["*"], "", "default", false).unwrap();
        let b = Fileset::new(&["-usr/docs", "bin"], "", "default", false).unwrap();
        a.combine(&b).expect("combines");
        // wildcard dropped, other entries merged, dedup via set; matches
        // Python's sorted(entries) output.
        let mut entries = a.entries().to_vec();
        entries.sort();
        assert_eq!(entries, vec!["(default)/bin", "-(default)/usr/docs"]);
    }

    #[test]
    fn fileset_combine_conflict() {
        let mut a = Fileset::new(&["bin"], "", "default", false).unwrap();
        let b = Fileset::new(&["-bin"], "", "default", false).unwrap();
        let err = a.combine(&b).expect_err("conflict");
        assert_eq!(err.contradicting, vec!["(default)/bin".to_string()]);
    }

    #[test]
    fn normalize_entry_partitions() {
        assert_eq!(
            normalize_entry("foo", "default", false, true),
            "(default)/foo"
        );
        assert_eq!(
            normalize_entry("-x", "default", false, true),
            "-(default)/x"
        );
        // user entry with partitions disabled: (etc) stays a path component
        assert_eq!(
            normalize_entry("(etc)/foo", "default", true, false),
            "(default)/(etc)/foo"
        );
        // escaped hyphen entry keeps the marker before the partition
        assert_eq!(
            normalize_entry("\\-foo", "default", false, true),
            r"\(default)/-foo"
        );
    }

    #[test]
    fn get_file_list_defaults() {
        let fs = Fileset::new(&["foo", "-bar"], "", "default", true).unwrap();
        let (includes, excludes) = get_file_list(&fs, "default", "default");
        assert_eq!(includes, vec!["foo".to_string()]);
        assert_eq!(excludes, vec!["bar".to_string()]);
    }

    #[test]
    fn get_file_list_partition_filtering() {
        let fs = Fileset::new(&["foo", "(mypart)/x", "-(mypart)/y"], "", "default", true).unwrap();
        let (includes, excludes) = get_file_list(&fs, "mypart", "default");
        assert_eq!(includes, vec!["x".to_string()]);
        assert_eq!(excludes, vec!["y".to_string()]);
    }
}
