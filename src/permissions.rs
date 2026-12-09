//! Permission and ownership rules for primed files.
//!
//! Mirrors `craft_parts/permissions.py`: the `Permissions` value model
//! plus the pure matching/compatibility logic. The filesystem-mutating
//! `apply_permissions` stays behind the execution boundary (phase 2's
//! file primitives); matching and squashing are pure and ported here.

/// Ownership and permission settings for a set of files.
///
/// Mirrors `craft_parts.permissions.Permissions`.
#[derive(Debug, Clone, PartialEq)]
pub struct Permissions {
    /// The file path pattern (fnmatch globs), relative to the prime dir.
    pub path: String,
    /// Numeric UID of the desired owner.
    pub owner: Option<u32>,
    /// Numeric GID of the desired owner group.
    pub group: Option<u32>,
    /// Mode as a string containing an integer in base 8 (e.g. "755").
    pub mode: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PermissionsError {
    /// owner/group must both be set or both unset.
    OwnerGroupMismatch,
    /// `mode` could not be parsed as octal.
    InvalidMode(String),
}

impl Permissions {
    /// Validate owner/group pairing (mirrors the pydantic model_validator).
    pub fn validate(&self) -> Result<(), PermissionsError> {
        if self.owner.is_some() != self.group.is_some() {
            return Err(PermissionsError::OwnerGroupMismatch);
        }
        Ok(())
    }

    /// The mode as a base-8 integer (mirrors `mode_octal`).
    pub fn mode_octal(&self) -> Result<u32, PermissionsError> {
        let mode = self.mode.as_deref().ok_or(PermissionsError::InvalidMode(
            "'mode' is not set!".to_string(),
        ))?;
        u32::from_str_radix(mode, 8).map_err(|_| PermissionsError::InvalidMode(mode.to_string()))
    }

    /// Whether this Permissions' path pattern applies to `path`.
    ///
    /// Mirrors `applies_to`: `*` matches everything; otherwise fnmatch
    /// with leading slashes stripped from both sides.
    pub fn applies_to(&self, path: &str) -> bool {
        if self.path == "*" {
            return true;
        }
        let normalized_path = path.trim_start_matches('/');
        let normalized_pattern = self.path.trim_start_matches('/');
        fnmatch(normalized_path, normalized_pattern)
    }
}

/// fnmatch-style glob matching on the path (translate `*`, `?`, `[...]`).
fn fnmatch(path: &str, pattern: &str) -> bool {
    // Convert the glob to a regex, anchoring fully, as Python's fnmatch
    // does; `.` separators are not special for fnmatch (unlike gitignore).
    let mut regex = String::from("^");
    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '*' => {
                if chars.peek() == Some(&'*') {
                    // Python fnmatch treats ** same as * (no special casing)
                    regex.push_str(".*");
                    chars.next();
                } else {
                    regex.push_str(".*");
                }
            }
            '?' => regex.push('.'),
            '[' => {
                // copy the character class through the closing bracket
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
                    } else {
                        class.push(cc);
                    }
                }
                if closed {
                    regex.push_str(&class);
                } else {
                    // unterminated class: literal bracket
                    regex.push_str("\\[");
                    regex.push_str(&class[1..]);
                }
            }
            c @ ('.' | '+' | '(' | ')' | '|' | '^' | '$' | '{' | '}' | '\\') => {
                regex.push('\\');
                regex.push(c);
            }
            other => regex.push(other),
        }
    }
    regex.push('$');
    // An invalid regex here would indicate a translator bug; treat as
    // non-match rather than panicking.
    match regex::Regex::new(&regex) {
        Ok(re) => re.is_match(path),
        Err(_) => false,
    }
}

/// Get the subset of permissions whose path patterns apply to `target`.
///
/// Mirrors `filter_permissions`.
pub fn filter_permissions(target: &str, permissions: &[Permissions]) -> Vec<Permissions> {
    permissions
        .iter()
        .filter(|p| p.applies_to(target))
        .cloned()
        .collect()
}

/// Whether two sets of permissions are not in conflict for the same path.
///
/// Mirrors `permissions_are_compatible`.
pub fn permissions_are_compatible(
    left: Option<&[Permissions]>,
    right: Option<&[Permissions]>,
) -> bool {
    let left = left.unwrap_or(&[]);
    let right = right.unwrap_or(&[]);

    if left.is_empty() || right.is_empty() {
        return true;
    }

    let squashed_left = squash_permissions(left);
    let squashed_right = squash_permissions(right);

    if squashed_left.owner != squashed_right.owner {
        return false;
    }
    if squashed_left.group != squashed_right.group {
        return false;
    }
    match (&squashed_left.mode, &squashed_right.mode) {
        (None, None) => true,
        (Some(_), None) | (None, Some(_)) => false,
        (Some(l), Some(r)) => {
            let l_octal = u32::from_str_radix(l, 8).unwrap_or(u32::MAX);
            let r_octal = u32::from_str_radix(r, 8).unwrap_or(u32::MAX);
            l_octal == r_octal
        }
    }
}

/// Compress a sequence of Permissions into a single one.
///
/// Mirrors `permissions._squash_permissions` (including its quirk that the
/// squashed object's `path` comes from the last entry and owner/group/mode
/// defaults come from the first entry, with later non-None values
/// overriding).
pub fn squash_permissions(permissions: &[Permissions]) -> Permissions {
    let first = permissions
        .first()
        .cloned()
        .expect("squash of non-empty list");
    let mut squashed = Permissions {
        path: permissions.last().expect("non-empty").path.clone(),
        owner: first.owner,
        group: first.group,
        mode: first.mode,
    };

    for permission in &permissions[1..] {
        if permission.path != "*" || !permission.path.is_empty() {
            squashed.path = permission.path.clone();
        }
        if permission.owner.is_some() {
            squashed.owner = permission.owner;
        }
        if permission.group.is_some() {
            squashed.group = permission.group;
        }
        if permission.mode.is_some() {
            squashed.mode = permission.mode.clone();
        }
    }

    squashed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn perm(path: &str, owner: Option<u32>, mode: Option<&str>) -> Permissions {
        Permissions {
            path: path.to_string(),
            owner,
            group: owner,
            mode: mode.map(String::from),
        }
    }

    #[test]
    fn applies_to_wildcard_and_patterns() {
        let p = perm("*", None, None);
        assert!(p.applies_to("anything/here"));

        let p = perm("bin/*", None, None);
        assert!(p.applies_to("bin/foo"));
        assert!(!p.applies_to("usr/bin/foo"));

        // leading slashes normalize
        let p = perm("/var/lib/foo", None, None);
        assert!(p.applies_to("var/lib/foo"));
    }

    #[test]
    fn mode_octal() {
        let p = perm("*", None, Some("755"));
        assert_eq!(p.mode_octal().expect("parses"), 0o755);
        let p = perm("*", None, Some("0o644"));
        assert!(p.mode_octal().is_err()); // Python: int("0o644", 8) fails
        let p = perm("*", None, None);
        assert!(p.mode_octal().is_err());
    }

    #[test]
    fn compatibility_rules() {
        // empty lists are compatible
        assert!(permissions_are_compatible(None, None));
        assert!(permissions_are_compatible(
            Some(&[]),
            Some(&[perm("*", Some(0), Some("644"))])
        ));

        // same mode, compatible
        let a = [perm("*", Some(0), Some("644"))];
        let b = [perm("x", Some(0), Some("644"))];
        assert!(permissions_are_compatible(Some(&a), Some(&b)));

        // different owner, incompatible
        let c = [perm("*", Some(1), Some("644"))];
        assert!(!permissions_are_compatible(Some(&a), Some(&c)));

        // one sets mode and other doesn't, incompatible
        let d = [perm("*", Some(0), None)];
        assert!(!permissions_are_compatible(Some(&a), Some(&d)));
    }

    #[test]
    fn squash_overrides() {
        let list = [
            perm("*", Some(0), Some("644")),
            perm("bin/x", Some(1), None),
        ];
        let squashed = squash_permissions(&list);
        assert_eq!(squashed.owner, Some(1)); // overridden
        assert_eq!(squashed.mode, Some("644".to_string())); // kept
        assert_eq!(squashed.path, "bin/x"); // from last
    }
}
