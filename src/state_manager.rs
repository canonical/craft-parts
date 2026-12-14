//! Lifecycle state management.
//!
//! Mirrors `craft_parts/state_manager/state_manager.py`: the StateDB
//! (with state-file mtime tracking), the dirty/outdated reports, and the
//! state loading/timestamping logic. Part properties and plugin property
//! lists arrive as snapshot data; source-handler checks (Python
//! callbacks) are injected as a closure so no live Python objects cross
//! the boundary.

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::lifecycle_error::PartsError;
use crate::states::StepStateData;
use crate::steps::Step;

/// A wrapped state with its on-disk timestamp, mirroring
/// `state_manager._StateWrapper`.
#[derive(Debug, Clone)]
pub struct StateWrapper {
    pub state: StepStateData,
    /// Ordering serial (Python: `_StateWrapper.serial`): loaded states
    /// get the state file's mtime_ns; synthetic states created during
    /// planning get monotonically increasing serials past the last
    /// loaded one. Wall-clock "now" would make synthetics compare as
    /// newer than every loaded state regardless of planning order,
    /// which breaks the dependency-dirty comparisons.
    pub serial: u128,
    /// Whether the step has been marked updated during this plan run.
    pub step_updated: bool,
}

impl StateWrapper {
    fn is_newer_than(&self, other: &StateWrapper) -> bool {
        self.serial > other.serial
    }
}

/// Outdatedness or dirtiness report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Report {
    Outdated {
        source_modified: bool,
        previous_step_modified: Option<Step>,
        outdated_files: Option<Vec<String>>,
        outdated_dirs: Option<Vec<String>>,
    },
    Dirty {
        dirty_properties: Vec<String>,
        dirty_project_options: Vec<String>,
        changed_dependencies: Vec<(String, Step)>,
    },
}

/// humanize_list(items, "and", "{}"): sorted, comma-joined with
/// "and" before the final item. Mirrors formatting_utils.humanize_list.
fn humanize_list(items: &[String]) -> String {
    match items.len() {
        0 => String::new(),
        1 => items[0].clone(),
        2 => format!("{} and {}", items[0], items[1]),
        _ => format!(
            "{}, and {}",
            items[..items.len() - 1].join(", "),
            items[items.len() - 1]
        ),
    }
}

impl Report {
    /// Mirrors `reports.OutdatedReport::reason()` /
    /// `reports.DirtyReport::reason()`.
    pub fn reason(&self) -> String {
        let mut reasons: Vec<String> = Vec::new();
        match self {
            Report::Outdated {
                source_modified,
                outdated_files: _,
                outdated_dirs: _,
                previous_step_modified,
            } => {
                if let Some(step) = previous_step_modified {
                    reasons.push(format!("'{name}' step", name = step.name()));
                }
                if *source_modified {
                    reasons.push("source".to_string());
                }
            }
            Report::Dirty {
                dirty_properties,
                dirty_project_options,
                changed_dependencies,
            } => {
                let reasons_count = (!dirty_properties.is_empty() as u8)
                    + (!dirty_project_options.is_empty() as u8)
                    + (!changed_dependencies.is_empty() as u8);
                if !dirty_properties.is_empty() {
                    if reasons_count > 1 || dirty_properties.len() > 1 {
                        reasons.push("properties".to_string());
                    } else {
                        reasons.push(format!("'{}' property", dirty_properties[0]));
                    }
                }
                if !dirty_project_options.is_empty() {
                    if reasons_count > 1 || dirty_project_options.len() > 1 {
                        reasons.push("options".to_string());
                    } else {
                        reasons.push(format!("'{}' option", dirty_project_options[0]));
                    }
                }
                if !changed_dependencies.is_empty() {
                    if reasons_count > 1 || changed_dependencies.len() > 1 {
                        reasons.push("dependencies".to_string());
                    } else {
                        let (part_name, step) = &changed_dependencies[0];
                        reasons.push(format!(
                            "{step_name} for part '{part_name}'",
                            step_name = step.name().to_lowercase()
                        ));
                    }
                }
            }
        }
        if reasons.is_empty() {
            return String::new();
        }
        format!("{} changed", humanize_list(&reasons))
    }
}

/// The in-memory step state database, mirroring `state_manager._StateDB`.
#[derive(Default)]
pub struct StateDb {
    db: BTreeMap<(String, Step), StateWrapper>,
}

impl StateDb {
    pub fn wrap_state(&mut self, part_name: &str, state: StepStateData, serial: u128) {
        let key = (part_name.to_string(), state.step());
        let updated = self.db.get(&key).map(|w| w.step_updated).unwrap_or(false);
        self.db.insert(
            key,
            StateWrapper {
                state,
                serial,
                step_updated: updated,
            },
        );
    }

    pub fn set(&mut self, part_name: &str, step: Step, state: StateWrapper) {
        self.db.insert((part_name.to_string(), step), state);
    }

    pub fn get(&self, part_name: &str, step: Step) -> Option<&StateWrapper> {
        self.db.get(&(part_name.to_string(), step))
    }

    pub fn get_mut(&mut self, part_name: &str, step: Step) -> Option<&mut StateWrapper> {
        self.db.get_mut(&(part_name.to_string(), step))
    }

    pub fn test(&self, part_name: &str, step: Step) -> bool {
        self.db.contains_key(&(part_name.to_string(), step))
    }

    pub fn remove(&mut self, part_name: &str, step: Step) {
        self.db.remove(&(part_name.to_string(), step));
    }

    /// Rewrap: bump the state's serial past all current ones (and
    /// optionally the updated flag), mirroring `_StateDB.rewrap`.
    pub fn rewrap(&mut self, part_name: &str, step: Step, step_updated: bool) {
        let next = self.next_serial();
        if let Some(wrapper) = self.db.get_mut(&(part_name.to_string(), step)) {
            wrapper.serial = next;
            if step_updated {
                wrapper.step_updated = true;
            }
        }
    }

    /// The next serial past all tracked ones.
    pub fn next_serial(&self) -> u128 {
        self.db
            .values()
            .map(|w| w.serial)
            .max()
            .map(|m| m.saturating_add(1))
            .unwrap_or(0)
    }

    pub fn is_step_updated(&self, part_name: &str, step: Step) -> bool {
        self.db
            .get(&(part_name.to_string(), step))
            .map(|w| w.step_updated)
            .unwrap_or(false)
    }
}

/// Convert a SystemTime to its nanoseconds since epoch (the state file's
/// mtime, used as the initial serial for loaded states).
pub fn systemtime_nanos(t: &std::time::SystemTime) -> u128 {
    t.duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

/// The part snapshot consumed by the state manager.
#[derive(Debug, Clone)]
pub struct PartStateInfo {
    pub name: String,
    /// The part's marshaled spec properties (`get_part_properties`).
    pub properties: BTreeMap<String, serde_json::Value>,
    /// Relevant plugin properties for dirty comparisons, per step.
    pub plugin_properties: BTreeMap<String, Vec<String>>,
    /// Dependency names (direct, per the part's `after` list).
    pub dependencies: Vec<String>,
    pub organizes_to_overlay: bool,
    pub has_overlay: bool,
}

/// The state manager, mirroring `state_manager.StateManager`.
/// State-file loading spec: (part, step, path, mtime, yaml text).
pub type StateFileSpec = (
    String,
    Step,
    std::path::PathBuf,
    std::time::SystemTime,
    String,
);
/// Source outdatedness callback: (files, dirs) if the source is outdated.
pub type SourceCheckFn = Box<dyn Fn(&str, &PathBuf) -> Option<(Vec<String>, Vec<String>)>>;

pub struct StateManager {
    pub state_db: StateDb,
    project_options: crate::project_vars::ProjectOptions,
    parts: BTreeMap<String, PartStateInfo>,
    dirty_report_cache: std::cell::RefCell<BTreeMap<(String, Step), Option<Report>>>,
    /// Outdatedness callback for the PULL step (source handler), injected
    /// by the caller; returns (files, dirs) when the source is outdated.
    source_check: SourceCheckFn,
    overlay_enabled: bool,
}

impl StateManager {
    pub fn new(
        parts: Vec<PartStateInfo>,
        project_options: crate::project_vars::ProjectOptions,
        state_files: &[(String, Step, PathBuf, std::time::SystemTime, String)],
        source_check: SourceCheckFn,
        overlay_enabled: bool,
    ) -> Result<Self, PartsError> {
        let mut manager = StateManager {
            state_db: StateDb::default(),
            project_options,
            parts: parts.iter().map(|p| (p.name.clone(), p.clone())).collect(),
            dirty_report_cache: std::cell::RefCell::new(BTreeMap::new()),
            source_check,
            overlay_enabled,
        };

        // Load states in state-file timestamp order (mirrors
        // _sort_steps_by_state_timestamp then load).
        let mut sorted: Vec<_> = state_files.to_vec();
        sorted.sort_by_key(|(_, _, _, mtime, _)| *mtime);
        for (part_name, step, _path, mtime, yaml_text) in sorted {
            if let Some(state) = parse_state(step, &yaml_text)? {
                let serial = systemtime_nanos(&mtime);
                manager.state_db.set(
                    &part_name,
                    step,
                    StateWrapper {
                        state,
                        serial,
                        step_updated: false,
                    },
                );
            }
        }
        Ok(manager)
    }

    pub fn refresh(
        &mut self,
        parts: Vec<PartStateInfo>,
        project_options: crate::project_vars::ProjectOptions,
        source_check: SourceCheckFn,
    ) {
        self.parts = parts.iter().map(|p| (p.name.clone(), p.clone())).collect();
        self.project_options = project_options;
        self.source_check = source_check;
        self.dirty_report_cache.get_mut().clear();
    }

    pub fn reload_state_file(
        &mut self,
        part_name: &str,
        step: Step,
        mtime: std::time::SystemTime,
        yaml_text: &str,
    ) -> Result<(), PartsError> {
        if let Some(state) = parse_state(step, yaml_text)? {
            self.state_db.set(
                part_name,
                step,
                StateWrapper {
                    state,
                    serial: systemtime_nanos(&mtime),
                    step_updated: false,
                },
            );
        } else {
            self.state_db.remove(part_name, step);
        }
        self.dirty_report_cache.get_mut().clear();
        Ok(())
    }

    pub fn remove_state_file(&mut self, part_name: &str, step: Step) {
        self.state_db.remove(part_name, step);
        self.dirty_report_cache.get_mut().clear();
    }

    pub fn has_step_run(&self, part_name: &str, step: Step) -> bool {
        self.state_db.test(part_name, step)
    }

    pub fn should_step_run(&self, part_name: &str, step: Step, overlay_enabled: bool) -> bool {
        let dirty = {
            let cache = self.dirty_report_cache.borrow_mut();
            match cache.get(&(part_name.to_string(), step)) {
                Some(report) => report.is_some(),
                None => {
                    drop(cache);
                    let report = self.check_if_dirty(part_name, step);
                    self.dirty_report_cache
                        .borrow_mut()
                        .insert((part_name.to_string(), step), report.clone());
                    report.is_some()
                }
            }
        };
        if !self.has_step_run(part_name, step)
            || self.check_if_outdated(part_name, step).is_some()
            || dirty
        {
            return true;
        }

        let previous_steps = step.previous_steps(overlay_enabled);
        if let Some(prev_step) = previous_steps.last() {
            // Skip overlay state if overlays disabled.
            let prev_step = if !overlay_enabled && *prev_step == Step::Overlay {
                previous_steps[previous_steps.len() - 2]
            } else {
                *prev_step
            };
            return self.should_step_run(part_name, prev_step, overlay_enabled);
        }
        false
    }

    pub fn check_if_outdated(&self, part_name: &str, step: Step) -> Option<Report> {
        if self.state_db.is_step_updated(part_name, step) {
            return None;
        }
        let stw = self.state_db.get(part_name, step)?;

        match step {
            Step::Pull => {
                // Source outdatedness is injected (Python: source handler).
                (self.source_check)(part_name, &PathBuf::new()).map(|(files, dirs)| {
                    Report::Outdated {
                        source_modified: true,
                        previous_step_modified: None,
                        outdated_files: Some(files),
                        outdated_dirs: Some(dirs),
                    }
                })
            }
            Step::Build => {
                let pull_stw = self.state_db.get(part_name, Step::Pull)?;
                if pull_stw.is_newer_than(stw) {
                    Some(Report::Outdated {
                        source_modified: false,
                        previous_step_modified: Some(Step::Pull),
                        outdated_files: None,
                        outdated_dirs: None,
                    })
                } else {
                    None
                }
            }
            _ => {
                for previous_step in step.previous_steps(true).into_iter().rev() {
                    if let Some(previous_stw) = self.state_db.get(part_name, previous_step)
                        && previous_stw.is_newer_than(stw)
                    {
                        return Some(Report::Outdated {
                            source_modified: false,
                            previous_step_modified: Some(previous_step),
                            outdated_files: None,
                            outdated_dirs: None,
                        });
                    }
                }
                None
            }
        }
    }

    pub fn check_if_dirty(&self, part_name: &str, step: Step) -> Option<Report> {
        if let Some(cached) = self
            .dirty_report_cache
            .borrow()
            .get(&(part_name.to_string(), step))
        {
            return cached.clone();
        }

        let stw = self.state_db.get(part_name, step)?.clone();

        // Compare properties and project options of interest.
        let properties = self.diff_properties_of_interest(&stw.state, part_name, step);
        let options = self.diff_project_options_of_interest(&stw.state);

        let report = if !properties.is_empty() || !options.is_empty() {
            Some(Report::Dirty {
                dirty_properties: properties,
                dirty_project_options: options,
                changed_dependencies: vec![],
            })
        } else {
            self.dirty_dependencies(part_name, step, &stw)
        };

        self.dirty_report_cache
            .borrow_mut()
            .insert((part_name.to_string(), step), report.clone());
        report
    }

    fn dirty_dependencies(
        &self,
        part_name: &str,
        step: Step,
        stw: &StateWrapper,
    ) -> Option<Report> {
        // A step with no prerequisite dependency step can't be dirtied
        // by dependencies.
        crate::steps::dependency_prerequisite_step(step, false, false, false)?;

        let info = self.parts.get(part_name)?;
        let organizes_to_overlay = info.organizes_to_overlay;
        let nodes: Vec<crate::planner_helpers::PartNode> = self
            .parts
            .values()
            .map(|part| crate::planner_helpers::PartNode {
                name: part.name.clone(),
                dependencies: part.dependencies.clone(),
                organizes_to_overlay: part.organizes_to_overlay,
                has_overlay: part.has_overlay,
                build_slices: vec![],
            })
            .collect();
        let part_node = nodes.iter().find(|part| part.name == part_name)?;
        let dependencies = crate::planner_helpers::part_dependencies(part_node, &nodes, true);
        let mut changed_dependencies: Vec<(String, Step)> = Vec::new();

        for dependency in dependencies {
            let Some(dep_part) = self.parts.get(&dependency.name) else {
                continue;
            };
            let dep_prerequisite = crate::steps::dependency_prerequisite_step(
                step,
                organizes_to_overlay,
                dep_part.organizes_to_overlay,
                dep_part.has_overlay,
            );
            let Some(dep_prerequisite) = dep_prerequisite else {
                continue;
            };
            let dependency_changed = match self.state_db.get(&dependency.name, dep_prerequisite) {
                Some(dep_stw) => dep_stw.is_newer_than(stw),
                None => true,
            };
            if dependency_changed
                || self.should_step_run(&dependency.name, dep_prerequisite, self.overlay_enabled)
            {
                changed_dependencies.push((dependency.name, dep_prerequisite));
            }
        }

        if changed_dependencies.is_empty() {
            None
        } else {
            Some(Report::Dirty {
                dirty_properties: vec![],
                dirty_project_options: vec![],
                changed_dependencies,
            })
        }
    }

    fn diff_properties_of_interest(
        &self,
        state: &StepStateData,
        part_name: &str,
        step: Step,
    ) -> Vec<String> {
        let stored: BTreeMap<String, serde_json::Value> = state
            .base()
            .part_properties
            .iter()
            .map(|(k, v)| (k.clone(), crate::yaml_emitter::to_json(v)))
            .collect();
        let Some(part) = self.parts.get(part_name) else {
            return vec![];
        };
        let current = &part.properties;
        let extra = part
            .plugin_properties
            .get(&step_name_key(step))
            .cloned()
            .unwrap_or_default();

        let keys = relevant_properties(step, &extra);
        get_differing_keys(&stored, current, &keys)
    }

    fn diff_project_options_of_interest(&self, state: &StepStateData) -> Vec<String> {
        let stored: &crate::project_vars::ProjectOptions = &state.base().project_options;
        let current = &self.project_options;
        // project options of interest: project_vars (marshaled as
        // part_name projection)
        let a = stored.project_vars.marshal_part_names();
        let b = current.project_vars.marshal_part_names();
        if a == b {
            vec![]
        } else {
            vec!["project_vars".to_string()]
        }
    }

    pub fn mark_step_updated(&mut self, part_name: &str, step: Step) {
        self.state_db.rewrap(part_name, step, true);
    }

    pub fn update_state_timestamp(&mut self, part_name: &str, step: Step) {
        self.state_db.rewrap(part_name, step, false);
    }

    pub fn clean_part(&mut self, part_name: &str, step: Step, overlay_enabled: bool) {
        for next_step in [step].into_iter().chain(step.next_steps(overlay_enabled)) {
            self.state_db.remove(part_name, next_step);
        }
        self.dirty_report_cache
            .borrow_mut()
            .remove(&(part_name.to_string(), step));
    }

    pub fn get_step_state_overlay_hash(&self, part_name: &str, step: Step) -> Vec<u8> {
        let Some(stw) = self.state_db.get(part_name, step) else {
            return vec![];
        };
        match &stw.state {
            StepStateData::Build(s) => overlay_hash_bytes(&s.overlay_hash),
            StepStateData::Stage(s) => overlay_hash_bytes(&s.overlay_hash),
            _ => vec![],
        }
    }

    pub fn get_outdated_files(&self, part_name: &str) -> Option<Vec<String>> {
        match self.state_db.get(part_name, Step::Pull) {
            Some(wrapper) => match &wrapper.state {
                StepStateData::Pull(s) => s.outdated_files.clone(),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn get_outdated_dirs(&self, part_name: &str) -> Option<Vec<String>> {
        match self.state_db.get(part_name, Step::Pull) {
            Some(wrapper) => match &wrapper.state {
                StepStateData::Pull(s) => s.outdated_dirs.clone(),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn project_vars(&self, part_name: &str, step: Step) -> crate::project_vars::ProjectVarInfo {
        match self.state_db.get(part_name, step) {
            None => crate::project_vars::ProjectVarInfo::new(),
            Some(stw) => stw.state.base().project_options.project_vars.clone(),
        }
    }
}

fn overlay_hash_bytes(hex: &Option<String>) -> Vec<u8> {
    hex.as_deref()
        .map(crate::states::hex_to_bytes)
        .unwrap_or_default()
}

fn step_name_key(step: Step) -> String {
    match step {
        Step::Pull => "pull",
        Step::Build => "build",
        _ => "none",
    }
    .to_string()
}

/// The properties of interest per step, mirroring the Python state
/// classes' `properties_of_interest` relevant-properties lists.
pub fn relevant_properties(step: Step, extra: &[String]) -> Vec<String> {
    let base = match step {
        Step::Pull => vec![
            "plugin",
            "source",
            "source-commit",
            "source-depth",
            "source-tag",
            "source-type",
            "source-channel",
            "source-branch",
            "source-subdir",
            "source-submodules",
            "override-pull",
            "stage-packages",
            "stage-slices",
            "overlay-packages",
            "overlay-recommended-packages",
        ],
        Step::Overlay => vec!["overlay-script", "overlay", "override-overlay"],
        Step::Build => vec![
            "after",
            "build-attributes",
            "build-environment",
            "build-packages",
            "build-snaps",
            "build-slices",
            "disable-parallel",
            "organize",
            "override-build",
        ],
        Step::Stage => vec!["override-stage", "stage"],
        Step::Prime => vec!["override-prime", "prime"],
    };
    base.into_iter()
        .map(String::from)
        .chain(extra.iter().cloned())
        .collect()
}

/// Differing keys between two property maps restricted to `keys`
/// (Python `_get_differing_keys`: entries with None are equivalent to
/// missing).
pub fn get_differing_keys(
    stored: &BTreeMap<String, serde_json::Value>,
    current: &BTreeMap<String, serde_json::Value>,
    keys: &[String],
) -> Vec<String> {
    let mut differing: Vec<String> = Vec::new();
    for key in keys {
        let a = stored.get(key).cloned().unwrap_or(serde_json::Value::Null);
        let b = current.get(key).cloned().unwrap_or(serde_json::Value::Null);
        if a != b {
            differing.push(key.clone());
        }
    }
    differing
}

/// Parse a state YAML into a StepStateData for the given step.
pub fn parse_state(step: Step, yaml_text: &str) -> Result<Option<StepStateData>, PartsError> {
    if yaml_text.trim().is_empty() {
        return Ok(None);
    }
    let parsed = crate::states::yaml_value::parse_yaml(yaml_text)
        .map_err(|message| PartsError::CopyIo { message })?;
    let state =
        StepStateData::from_yaml_data(step, &parsed).map_err(|message| PartsError::Fileset {
            name: format!("state for {:?}", step.name()),
            message,
        })?;
    Ok(Some(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pull_yaml(part_properties: &str) -> String {
        format!(
            "assets: {{}}\ndirectories: !!set {{}}\nfiles: !!set {{}}\noutdated_dirs: null\noutdated_files: null\npart_properties:\n  {part_properties}\npartition: null\npartitions_contents: {{}}\nproject_options:\n  application_name: test\n  arch_triplet: x86_64-linux-gnu\n  project_vars: {{}}\n  project_vars_part_name: null\n  target_arch: amd64\n"
        )
    }

    fn manager() -> StateManager {
        let parts = vec![PartStateInfo {
            name: "p1".to_string(),
            properties: [("plugin".to_string(), serde_json::json!("nil"))]
                .into_iter()
                .collect(),
            plugin_properties: BTreeMap::new(),
            dependencies: vec![],
            organizes_to_overlay: false,
            has_overlay: false,
        }];
        let state_files = vec![(
            "p1".to_string(),
            Step::Pull,
            PathBuf::from("/tmp/x"),
            std::time::SystemTime::now(),
            pull_yaml("plugin: nil"),
        )];
        StateManager::new(
            parts,
            Default::default(),
            &state_files,
            Box::new(|_, _| None),
            false,
        )
        .unwrap()
    }

    #[test]
    fn loads_state_files() {
        let sm = manager();
        assert!(sm.has_step_run("p1", Step::Pull));
        assert!(!sm.has_step_run("p1", Step::Build));
    }

    #[test]
    fn clean_part_removes_state() {
        let mut sm = manager();
        assert!(sm.has_step_run("p1", Step::Pull));
        sm.clean_part("p1", Step::Pull, false);
        assert!(!sm.has_step_run("p1", Step::Pull));
    }

    #[test]
    fn mark_updated_disables_outdated_check() {
        let mut sm = manager();
        // With identical properties, nothing is dirty; mark updated:
        assert!(sm.check_if_outdated("p1", Step::Pull).is_none());
        sm.mark_step_updated("p1", Step::Pull);
        assert!(sm.check_if_outdated("p1", Step::Pull).is_none());
    }

    #[test]
    fn dirty_when_property_changed() {
        let mut sm = manager();
        sm.parts
            .get_mut("p1")
            .unwrap()
            .properties
            .insert("plugin".to_string(), serde_json::json!("make"));
        let report = sm.check_if_dirty("p1", Step::Pull);
        assert!(report.is_some());
        if let Some(Report::Dirty {
            dirty_properties, ..
        }) = &report
        {
            assert!(dirty_properties.contains(&"plugin".to_string()));
        } else {
            panic!("expected dirty report");
        }
    }

    #[test]
    fn dirty_report_enumerates_recursive_dependencies() {
        let info = |name: &str, dependencies: &[&str]| PartStateInfo {
            name: name.to_string(),
            properties: [("plugin".to_string(), serde_json::json!("nil"))]
                .into_iter()
                .collect(),
            plugin_properties: BTreeMap::new(),
            dependencies: dependencies.iter().map(|name| name.to_string()).collect(),
            organizes_to_overlay: false,
            has_overlay: false,
        };
        let mut sm = StateManager::new(
            vec![info("p1", &["p2"]), info("p2", &["p3"]), info("p3", &[])],
            Default::default(),
            &[],
            Box::new(|_, _| None),
            false,
        )
        .unwrap();
        for (part_name, step, serial) in [
            ("p1", Step::Build, 100),
            ("p2", Step::Stage, 80),
            ("p3", Step::Stage, 200),
        ] {
            sm.state_db.set(
                part_name,
                step,
                StateWrapper {
                    state: crate::states::synthetic_for_with_overlay_hash(
                        step,
                        vec![(
                            "plugin".to_string(),
                            crate::yaml_emitter::Value::Str("nil".to_string()),
                        )],
                        &Default::default(),
                        None,
                    ),
                    serial,
                    step_updated: false,
                },
            );
        }

        let report = sm
            .check_if_dirty("p1", Step::Build)
            .expect("transitively changed dependencies should dirty the build");

        assert_eq!(report.reason(), "dependencies changed");
        match report {
            Report::Dirty {
                dirty_properties,
                dirty_project_options,
                changed_dependencies,
            } => {
                assert!(dirty_properties.is_empty());
                assert!(dirty_project_options.is_empty());
                assert_eq!(
                    changed_dependencies,
                    vec![
                        ("p2".to_string(), Step::Stage),
                        ("p3".to_string(), Step::Stage)
                    ]
                );
            }
            Report::Outdated { .. } => panic!("expected a dirty report"),
        }
    }
}
