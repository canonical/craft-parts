//! Partition constants, naming, and path helpers.
//!
//! Mirrors `craft_parts/utils/partition_utils.py` and the partition-path
//! parsing in `craft_parts/utils/path_utils.py` for the lifecycle logic
//! the Rust engine owns.

/// The default partition name.
pub const DEFAULT_PARTITION: &str = "default";
/// Pseudo-partition targeting the overlay.
pub const OVERLAY_PARTITION: &str = "overlay";
/// Pseudo-partition pointing to the part build directory.
pub const BUILD_PARTITION: &str = "build";

/// Pseudo-partitions that can be used in organize even if partitions are
/// disabled.
pub const ORGANIZE_PSEUDO_PARTITIONS: [&str; 2] = [OVERLAY_PARTITION, BUILD_PARTITION];

/// Return the canonical partition list for a project.
///
/// Mirrors `normalize_partition_names`.
pub fn normalize_partition_names(partitions: Option<&[String]>) -> Vec<String> {
    match partitions {
        None | Some(&[]) => vec![DEFAULT_PARTITION.to_string()],
        Some(list) => list.to_vec(),
    }
}

/// Check if a partition is the default one in the given partition list.
pub fn is_default_partition(partitions: &[String], partition: Option<&str>) -> bool {
    match partition {
        None => true,
        Some(name) => {
            name == DEFAULT_PARTITION || Some(name) == partitions.first().map(String::as_str)
        }
    }
}

/// Whether a string is a valid (non-namespaced) partition name.
///
/// Mirrors `VALID_PARTITION_REGEX`: lowercase alphanumerics, plus, hyphen
/// and slash; must not start or end with plus/hyphen/slash. Implemented
/// manually to match the Python regex exactly:
/// `(?![-/+])[a-z0-9/+-]+(?<![-/+])`.
pub fn is_valid_partition_name(partition: &str) -> bool {
    if partition.is_empty() {
        return false;
    }
    let valid_char =
        |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '+' | '-' | '/');
    if !partition.chars().all(valid_char) {
        return false;
    }
    // The lookahead (?![-/+]) rejects a leading -/+, and the lookbehind a
    // trailing one. The regex engine can match a shorter prefix, but the
    // fullmatch anchoring in Python (_is_valid_partition_name uses
    // re.fullmatch) means the whole string must be consumed by one match,
    // which can't start or end with the rejected characters.
    let first = partition.chars().next().expect("non-empty");
    let last = partition.chars().last().expect("non-empty");
    !(matches!(first, '-' | '/' | '+') || matches!(last, '-' | '/' | '+'))
}

/// Whether a string is a valid namespaced partition name
/// (`<namespace>/<partition>`), mirroring
/// `VALID_NAMESPACED_PARTITION_REGEX`.
pub fn is_valid_namespaced_partition_name(partition: &str) -> bool {
    let Some((namespace, rest)) = partition.split_once('/') else {
        return false;
    };
    let valid_ns = !namespace.is_empty()
        && namespace
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    valid_ns && is_valid_partition_name(rest)
}

/// A path split into its partition and inner path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartitionPathPair {
    pub partition: String,
    pub path: String,
}

/// Break a partition path into the partition and the child path.
///
/// Mirrors `get_partition_and_path`: if the path begins with a valid
/// `(partition)` prefix, that partition is used; otherwise the default.
pub fn get_partition_and_path(path: &str, default_partition: &str) -> PartitionPathPair {
    if let Some((partition, inner)) = split_partition_and_inner_path(path) {
        return PartitionPathPair {
            partition: partition
                .trim_start_matches('(')
                .trim_end_matches(')')
                .to_string(),
            path: inner.trim_start_matches('/').to_string(),
        };
    }
    PartitionPathPair {
        partition: default_partition.to_string(),
        path: path.to_string(),
    }
}

/// Break a user-provided path into partition and child path.
///
/// Mirrors `get_user_partition_and_path` (partitions disabled): a leading
/// parenthesised name is a regular path component unless it is one of the
/// `special_partitions`. Feature-flag input (`partitions_enabled`) comes
/// from the snapshot, never from the Python singleton.
pub fn get_user_partition_and_path(
    path: &str,
    default_partition: &str,
    partitions_enabled: bool,
    special_partitions: &[&str],
) -> PartitionPathPair {
    if partitions_enabled {
        return get_partition_and_path(path, default_partition);
    }
    let pair = get_partition_and_path(path, default_partition);
    let has_explicit = has_partition_prefix(path);
    if has_explicit && special_partitions.contains(&pair.partition.as_str()) {
        return pair;
    }
    PartitionPathPair {
        partition: default_partition.to_string(),
        path: path.to_string(),
    }
}

/// Check whether a path begins with a `(partition)` prefix, mirroring
/// `HAS_PARTITION_REGEX` (`^(\(valid-partition\))(/.*)?$`).
pub fn has_partition_prefix(path: &str) -> bool {
    split_partition_and_inner_path(path).is_some()
}

/// Split a `(partition)/path` string into `(partition)` and remainder.
///
/// Mirrors `_split_partition_and_inner_path` + `HAS_PARTITION_REGEX`:
/// returns `Some(("(partition)", "inner-or-empty"))` when the string begins
/// with a parenthesised *valid* partition name.
fn split_partition_and_inner_path(s: &str) -> Option<(String, String)> {
    if !s.starts_with('(') {
        return None;
    }
    let close = s.find(')')?;
    let partition = &s[1..close];
    if !is_valid_partition_name(partition) {
        return None;
    }
    let rest = &s[close + 1..];
    // The regex requires (/.*)? — anything after ')' must begin with '/'
    // or be empty.
    if !rest.is_empty() && !rest.starts_with('/') {
        return None;
    }
    Some((format!("({partition})"), rest.to_string()))
}

/// Return a mapping of partition directories, mirroring
/// `get_partition_dir_map`. The default partition maps to
/// `base_dir/suffix`; others to `base_dir/partitions/<name>/suffix`.
pub fn get_partition_dir_map(
    base_dir: &std::path::Path,
    partitions: &[String],
    suffix: &str,
) -> Vec<(String, std::path::PathBuf)> {
    let partitions = normalize_partition_names(Some(partitions));
    let mut result = Vec::with_capacity(partitions.len());
    result.push((partitions[0].clone(), base_dir.join(suffix)));
    for partition in &partitions[1..] {
        result.push((
            partition.clone(),
            base_dir.join("partitions").join(partition).join(suffix),
        ));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_defaults() {
        assert_eq!(normalize_partition_names(None), vec!["default".to_string()]);
        assert_eq!(
            normalize_partition_names(Some(&[])),
            vec!["default".to_string()]
        );
        assert_eq!(
            normalize_partition_names(Some(&["mypart".to_string()])),
            vec!["mypart".to_string()]
        );
    }

    #[test]
    fn valid_partition_names() {
        assert!(is_valid_partition_name("default"));
        assert!(is_valid_partition_name("mypart"));
        assert!(is_valid_partition_name("my-part"));
        assert!(is_valid_partition_name("our/special-part"));
        assert!(!is_valid_partition_name("-x"));
        assert!(!is_valid_partition_name("x-"));
        assert!(!is_valid_partition_name("UPPER"));
        assert!(!is_valid_partition_name("with space"));
        assert!(!is_valid_partition_name(""));
    }

    #[test]
    fn namespaced_partition_names() {
        assert!(is_valid_namespaced_partition_name("ns1/mypart"));
        assert!(!is_valid_namespaced_partition_name("NS/mypart"));
        assert!(!is_valid_namespaced_partition_name("mypart"));
    }

    #[test]
    fn partition_path_split() {
        let pair = get_partition_and_path("(boot)/bin/sh", "default");
        assert_eq!(pair.partition, "boot");
        assert_eq!(pair.path, "bin/sh");

        let pair = get_partition_and_path("plain/path", "default");
        assert_eq!(pair.partition, "default");
        assert_eq!(pair.path, "plain/path");

        // bare partition, no inner path
        let pair = get_partition_and_path("(boot)", "default");
        assert_eq!(pair.partition, "boot");
        assert_eq!(pair.path, "");

        // get_partition_and_path parses any valid-partition-shaped name
        // (verified against Python: (etc) parses as partition "etc");
        // get_user_partition_and_path is what filters non-special ones.
        let pair = get_partition_and_path("(etc)/foo", "default");
        assert_eq!(pair.partition, "etc");
        assert_eq!(pair.path, "foo");
    }

    #[test]
    fn user_partition_path_pseudo_partitions() {
        // partitions disabled: (overlay) is special, (etc) is not
        let pair = get_user_partition_and_path(
            "(overlay)/foo",
            "default",
            false,
            &ORGANIZE_PSEUDO_PARTITIONS,
        );
        assert_eq!(pair.partition, "overlay");
        assert_eq!(pair.path, "foo");

        let pair =
            get_user_partition_and_path("(etc)/foo", "default", false, &ORGANIZE_PSEUDO_PARTITIONS);
        assert_eq!(pair.partition, "default");
        assert_eq!(pair.path, "(etc)/foo");

        // partitions enabled: same behavior as get_partition_and_path
        let pair = get_user_partition_and_path("(boot)/x", "default", true, &[]);
        assert_eq!(pair.partition, "boot");
    }

    #[test]
    fn dir_map() {
        let base = std::path::Path::new("/work");
        let map = get_partition_dir_map(base, &["default".to_string()], "parts/p/install");
        assert_eq!(
            map,
            vec![("default".to_string(), base.join("parts/p/install"))]
        );

        let map = get_partition_dir_map(
            base,
            &["default".to_string(), "mypart".to_string()],
            "parts/p/install",
        );
        assert_eq!(
            map,
            vec![
                ("default".to_string(), base.join("parts/p/install")),
                (
                    "mypart".to_string(),
                    base.join("partitions/mypart/parts/p/install")
                ),
            ]
        );
    }
}
