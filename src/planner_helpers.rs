//! Part dependency ordering and project-level part helpers.
//!
//! Mirrors the pure functions in `craft_parts/parts.py` that the planner
//! owns: `sort_parts`, `part_dependencies`, `has_overlay_visibility`,
//! `get_parts_with_overlay`, and `get_build_slices`. Part data arrives as
//! plain snapshot values (name, dependencies, overlay flags) — no live
//! Python `Part` objects cross the boundary.

use crate::lifecycle_error::PartsError;

/// A minimal part projection used for ordering and dependency checks.
#[derive(Debug, Clone, PartialEq)]
pub struct PartNode {
    pub name: String,
    /// Names of parts this part depends on (`after`).
    pub dependencies: Vec<String>,
    /// Whether the part organizes files to the overlay.
    pub organizes_to_overlay: bool,
    /// Whether the part declares overlay parameters.
    pub has_overlay: bool,
    /// Build slices declared by the part (`build-slices`).
    pub build_slices: Vec<String>,
}

/// Find a cycle in the dependency graph, returning the chain of part names
/// starting from the alphabetically first member, with the first part
/// repeated at the end.
///
/// Mirrors `parts._find_dependency_cycle`.
fn find_dependency_cycle(parts: &[&PartNode]) -> Option<Vec<String>> {
    let part_names: std::collections::HashSet<&str> =
        parts.iter().map(|p| p.name.as_str()).collect();
    let dep_map: std::collections::HashMap<&str, Vec<&str>> = parts
        .iter()
        .map(|p| {
            (
                p.name.as_str(),
                p.dependencies
                    .iter()
                    .map(String::as_str)
                    .filter(|dep| part_names.contains(dep))
                    .collect(),
            )
        })
        .collect();

    fn find_cycle_from(
        start: &str,
        dep_map: &std::collections::HashMap<&str, Vec<&str>>,
        visited: &mut std::collections::HashSet<String>,
        path: &mut Vec<String>,
    ) -> Option<Vec<String>> {
        if path.iter().any(|p| p == start) {
            let cycle_start = path.iter().position(|p| p == start)?;
            return Some(path[cycle_start..].to_vec());
        }
        if visited.contains(start) {
            return None;
        }
        visited.insert(start.to_string());
        path.push(start.to_string());
        if let Some(deps) = dep_map.get(start) {
            for dep in deps {
                if let Some(cycle) = find_cycle_from(dep, dep_map, visited, path) {
                    return Some(cycle);
                }
            }
        }
        path.pop();
        None
    }

    for part in parts {
        let mut visited = std::collections::HashSet::new();
        let mut path = Vec::new();
        if let Some(cycle) = find_cycle_from(&part.name, &dep_map, &mut visited, &mut path) {
            // Normalize to start from the alphabetically first part and
            // repeat it at the end.
            let min_part = cycle.iter().min().expect("cycle is non-empty").clone();
            let min_index = cycle.iter().position(|p| *p == min_part).expect("found");
            let mut normalized: Vec<String> = cycle[min_index..]
                .iter()
                .chain(cycle[..min_index].iter())
                .cloned()
                .collect();
            normalized.push(normalized[0].clone());
            return Some(normalized);
        }
    }
    None
}

/// Sort parts for processing: alphabetical, with explicit `after` ordering,
/// and organize-to-overlay parts last.
///
/// Mirrors `parts.sort_parts`.
pub fn sort_parts(part_list: &[PartNode]) -> Result<Vec<PartNode>, PartsError> {
    let mut sorted_parts: Vec<PartNode> = Vec::new();

    // Alphabetical, reversed (the implicit order is popped from the end).
    let mut all_parts: Vec<PartNode> = part_list.to_vec();
    all_parts.sort_by(|a, b| b.name.cmp(&a.name));

    // Change the implicit order so that parts that organize to them are at
    // the end of the list (because the order is reversed).
    let mut organize_to_overlay_parts: Vec<PartNode> = Vec::new();
    let mut other_parts: Vec<PartNode> = Vec::new();
    for part in all_parts {
        if part.organizes_to_overlay {
            organize_to_overlay_parts.push(part);
        } else {
            other_parts.push(part);
        }
    }
    let mut all_parts: Vec<PartNode> = other_parts
        .into_iter()
        .chain(organize_to_overlay_parts)
        .collect();

    // Process explicit ordering set using the "after" key.
    while !all_parts.is_empty() {
        let mut top_index: Option<usize> = None;
        for (index, part) in all_parts.iter().enumerate() {
            let mentioned = all_parts
                .iter()
                .any(|other| other.dependencies.contains(&part.name));
            if !mentioned {
                top_index = Some(index);
                break;
            }
        }
        let top_index = match top_index {
            Some(index) => index,
            None => {
                // Circular dependency - identify the parts involved.
                let refs: Vec<&PartNode> = all_parts.iter().collect();
                let cycle = find_dependency_cycle(&refs);
                return Err(PartsError::dependency_cycle(cycle));
            }
        };
        let top_part = all_parts.remove(top_index);
        sorted_parts.insert(0, top_part);
    }

    Ok(sorted_parts)
}

/// Return the set of all parts upon which the named part depends.
///
/// Mirrors `parts.part_dependencies`.
pub fn part_dependencies(
    part: &PartNode,
    part_list: &[PartNode],
    recursive: bool,
) -> Vec<PartNode> {
    let dependency_names: std::collections::HashSet<&str> =
        part.dependencies.iter().map(String::as_str).collect();
    let mut dependencies: Vec<PartNode> = part_list
        .iter()
        .filter(|p| dependency_names.contains(p.name.as_str()))
        .cloned()
        .collect();

    if recursive {
        let mut seen: std::collections::HashSet<String> =
            dependencies.iter().map(|p| p.name.clone()).collect();
        for dependency_name in part.dependencies.clone() {
            if let Some(dep) = part_list.iter().find(|p| p.name == dependency_name) {
                for transitive in part_dependencies(dep, part_list, true) {
                    if seen.insert(transitive.name.clone()) {
                        dependencies.push(transitive);
                    }
                }
            }
        }
    }

    dependencies
}

/// Check if a part can see the overlay filesystem.
///
/// Mirrors `parts.has_overlay_visibility`.
pub fn has_overlay_visibility(
    part: &PartNode,
    part_list: &[PartNode],
    viewers: Option<&[String]>,
) -> bool {
    if viewers.is_some_and(|names| names.iter().any(|n| n == &part.name)) || part.has_overlay {
        return true;
    }

    if part.dependencies.is_empty() {
        return false;
    }

    let deps = part_dependencies(part, part_list, false);
    for dep in deps {
        if has_overlay_visibility(&dep, part_list, viewers) {
            return true;
        }
    }

    false
}

/// Obtain a list of parts that declare overlay parameters (or organize to
/// the overlay).
///
/// Mirrors `parts.get_parts_with_overlay`.
pub fn get_parts_with_overlay(part_list: &[PartNode]) -> Vec<PartNode> {
    part_list
        .iter()
        .filter(|p| p.has_overlay || p.organizes_to_overlay)
        .cloned()
        .collect()
}

/// Obtain the consolidated, sorted list of required build slices.
///
/// Mirrors `parts.get_build_slices`.
pub fn get_build_slices(part_list: &[PartNode]) -> Vec<String> {
    let mut slices: Vec<String> = part_list
        .iter()
        .flat_map(|p| p.build_slices.iter().cloned())
        .collect();
    slices.sort();
    slices.dedup();
    slices
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(name: &str, deps: &[&str]) -> PartNode {
        PartNode {
            name: name.to_string(),
            dependencies: deps.iter().map(|s| s.to_string()).collect(),
            organizes_to_overlay: false,
            has_overlay: false,
            build_slices: vec![],
        }
    }

    #[test]
    fn sort_alphabetical() {
        let parts = vec![node("z", &[]), node("a", &[]), node("m", &[])];
        let sorted = sort_parts(&parts).expect("sorts");
        let names: Vec<&str> = sorted.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["a", "m", "z"]);
    }

    #[test]
    fn sort_respects_after() {
        // b comes after a
        let parts = vec![node("b", &["a"]), node("a", &[])];
        let sorted = sort_parts(&parts).expect("sorts");
        let names: Vec<&str> = sorted.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["a", "b"]);
    }

    #[test]
    fn sort_organize_to_overlay_first() {
        // Verified against Python (overlay enabled): a part that organizes
        // to the overlay is picked first, because the reversed-name list
        // places the overlay partition at the front and the picker scans
        // that list.
        let mut c = node("c", &[]);
        c.organizes_to_overlay = true;
        let parts = vec![c, node("a", &[])];
        let sorted = sort_parts(&parts).expect("sorts");
        let names: Vec<&str> = sorted.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["c", "a"]);
    }

    #[test]
    fn cycle_detection() {
        let parts = vec![node("a", &["b"]), node("b", &["a"])];
        let err = sort_parts(&parts).expect_err("cycle");
        // The cycle error message includes the chain
        let msg = format!("{err}");
        assert!(msg.contains("a") && msg.contains("b"), "{msg}");
    }

    #[test]
    fn dependencies_recursive() {
        let parts = vec![node("a", &[]), node("b", &["a"]), node("c", &["b"])];
        let c = &parts[2];
        let direct = part_dependencies(c, &parts, false);
        assert_eq!(direct.len(), 1);
        let transitive = part_dependencies(c, &parts, true);
        assert_eq!(transitive.len(), 2);
    }

    #[test]
    fn overlay_visibility_via_dependency() {
        let mut a = node("a", &[]);
        a.has_overlay = true;
        let parts = vec![a, node("b", &["a"])];
        let b = &parts[1];
        assert!(has_overlay_visibility(b, &parts, None));
        // a's dependency chain has no overlay
        let a_ref = &parts[0];
        assert!(has_overlay_visibility(a_ref, &parts, None));
    }

    #[test]
    fn build_slices_union() {
        let mut p1 = node("p1", &[]);
        p1.build_slices = vec!["bash_bins".to_string()];
        let mut p2 = node("p2", &[]);
        p2.build_slices = vec!["base-files_base".to_string(), "bash_bins".to_string()];
        assert_eq!(
            get_build_slices(&[p1, p2]),
            vec!["base-files_base".to_string(), "bash_bins".to_string()]
        );
    }
}
