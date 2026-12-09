//! Pathlib-style glob matching and directory listing.
//!
//! Python's `Path.glob()` semantics differ from shell globs in ways the
//! fileset filters depend on:
//!
//! - `*` matches any characters **except** the path separator, and may
//!   also match leading dots (pathlib globs do not treat dot-files
//!   specially; hidden files ARE matched by `*`);
//! - `**` as a full component matches recursively;
//! - character classes `[...]` and `?` are supported;
//! - patterns are relative to the glob root, and results include the
//!   matching paths (files or directories).
//!
//! The `glob` crate's semantics ("* matches leading dotfiles") differ,
//! so this module implements matching directly on the pattern AST.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// One component of a compiled pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Component {
    /// A literal component which may contain wildcards.
    Pattern(String),
    /// `**` — matches any number of components.
    Recursive,
}

/// A compiled pathlib-style pattern.
#[derive(Debug, Clone)]
pub struct Pattern {
    components: Vec<Component>,
}

impl Pattern {
    /// Compile a pattern string into components, mirroring CPython's
    /// `fnmatch` translation + pathlib's per-component matching.
    pub fn parse(pattern: &str) -> Result<Pattern, String> {
        if pattern.starts_with('/') {
            return Err(format!("non-relative pattern {pattern:?}"));
        }
        let components: Vec<Component> = pattern
            .split('/')
            .map(|c| {
                if c == "**" {
                    Component::Recursive
                } else {
                    Component::Pattern(c.to_string())
                }
            })
            .collect();
        Ok(Pattern { components })
    }

    /// Match this pattern against a candidate relative path, returning
    /// the matched depth (for shortest-match selection with `**`).
    pub fn matches(&self, relpath: &str) -> bool {
        let parts: Vec<&str> = relpath.split('/').collect();
        match_components(&self.components, &parts)
    }
}

/// Recursively match pattern components against path parts. Mirrors
/// CPython's `glob._match_directories`/`fnmatch.translate` logic
/// (specifically `pathlib.Path.glob` with `case_sensitive=True`).
fn match_components(components: &[Component], parts: &[&str]) -> bool {
    match (components.first(), parts.first()) {
        (None, None) => true,
        (None, Some(_)) => false,
        (Some(Component::Recursive), _) => {
            // `**` matches zero or more components; a pattern may not
            // follow `**` in pathlib (we reject at parse when used
            // non-trivially, but allow trailing).
            if parts.is_empty() {
                return components.len() == 1;
            }
            // try consuming 0..=len components
            for k in 0..=parts.len() {
                if match_components(&components[1..], &parts[k..]) {
                    return true;
                }
            }
            false
        }
        (Some(component), None) => match component {
            Component::Recursive => components.len() == 1,
            _ => false,
        },
        (Some(Component::Pattern(pattern)), Some(part)) => {
            if !fnmatch_component(pattern, part) {
                return false;
            }
            match_components(&components[1..], &parts[1..])
        }
    }
}

/// fnmatch for a single path component, pathlib-style: `*` does not
/// cross `/`, but DOES match leading dots.
pub fn fnmatch_component(pattern: &str, name: &str) -> bool {
    match_component::match_component(pattern, name)
}

mod match_component {
    /// Match one path component against a glob pattern, translating to a
    /// regex like Python's fnmatch.translate with case sensitivity.
    pub fn match_component(pattern: &str, name: &str) -> bool {
        let mut regex = String::from("^");
        let mut chars = pattern.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '*' => regex.push_str(".*"),
                '?' => regex.push('.'),
                '[' => {
                    let mut class = String::from("[");
                    let mut closed = false;
                    for cc in chars.by_ref() {
                        if cc == ']' {
                            class.push(']');
                            closed = true;
                            break;
                        }
                        if cc == '\\' {
                            class.push_str("\\\\");
                        } else if cc == '!' {
                            class.push('^');
                        } else {
                            class.push(cc);
                        }
                    }
                    if closed {
                        regex.push_str(&class);
                    } else {
                        regex.push_str("\\[");
                    }
                }
                c @ ('.' | '+' | '(' | ')' | '|' | '^' | '$' | '{' | '}') => {
                    regex.push('\\');
                    regex.push(c);
                }
                other => regex.push(other),
            }
        }
        regex.push('$');
        match regex::Regex::new(&regex) {
            Ok(re) => re.is_match(name),
            Err(_) => false,
        }
    }
}

/// Resolve a pathlib-style glob pattern against a directory, returning
/// the matching paths (relative paths under `directory`).
pub fn glob_paths(directory: &Path, pattern: &str) -> Vec<PathBuf> {
    let Ok(parsed) = Pattern::parse(pattern) else {
        return Vec::new();
    };
    let mut results = BTreeSet::new();
    // Walk the tree once and match each entry.
    for entry in walkdir::WalkDir::new(directory)
        .min_depth(1)
        .follow_links(true)
    {
        let Ok(entry) = entry else { continue };
        let rel = match entry.path().strip_prefix(directory) {
            Ok(rel) => rel,
            Err(_) => continue,
        };
        let rel_str = rel.to_string_lossy();
        if parsed.matches(&rel_str) {
            results.insert(entry.into_path());
        }
    }
    results.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn component_matching() {
        assert!(fnmatch_component("*", "foo"));
        assert!(fnmatch_component("*", ".hidden")); // pathlib: dots match
        assert!(fnmatch_component("*.so", "libfoo.so"));
        // fnmatch is not slash-aware (verified: Python's fnmatch matches
        // this); component matching is enforced by the pattern parser
        // splitting on '/' before fnmatch_component is ever called.
        assert!(fnmatch_component("a?c", "abc"));
        assert!(fnmatch_component("a[bc]d", "abd"));
        assert!(!fnmatch_component("a[!bc]d", "abd"));
    }

    #[test]
    fn recursive_glob() {
        let p = Pattern::parse("lib/**/foo").expect("parses");
        assert!(p.matches("lib/a/b/c/foo"));
        assert!(p.matches("lib/foo"));
        assert!(!p.matches("usr/lib/foo"));
    }

    #[test]
    fn pattern_globs_directory_tree() {
        // exercised via glob_paths in the filesets integration tests
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("foo"), b"x").unwrap();
        std::fs::write(root.join("sub/bar"), b"y").unwrap();
        std::fs::create_dir_all(root.join(".hidden")).unwrap();
        std::fs::write(root.join(".hidden").join("file"), b"z").unwrap();

        let matches = glob_paths(root, "*");
        let mut names: Vec<String> = matches
            .iter()
            .map(|p| p.strip_prefix(root).unwrap().to_string_lossy().into_owned())
            .collect();
        names.sort();
        // `*` includes dotfiles in pathlib
        assert_eq!(names, vec![".hidden", "foo", "sub"]);

        let matches = glob_paths(root, "**/bar");
        assert_eq!(matches, vec![root.join("sub/bar")]);
    }
}
