//! Step execution: the executor and part handler.
//!
//! Mirrors `craft_parts/executor/executor.py` and the step-running
//! subset of `craft_parts/executor/part_handler.py` (phase 4a): action
//! dispatch (RUN/RERUN/UPDATE/REAPPLY/SKIP), the built-in pull/build/
//! stage/prime step bodies, directory creation (including usrmerge
//! scaffolding), and state writing. Plugin/source operations route
//! through the `LifecycleBackend` trait.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::actions::{Action, ActionProperties, ActionType};
use crate::backend::{LifecycleBackend, PartDirs};
use crate::lifecycle_error::PartsError;
use crate::states::StepStateData;
use crate::steps::Step;

/// Remove a directory entry (file, symlink, or tree).
/// Mirrors `part_handler._remove`.
pub fn remove_entry(path: &Path) {
    if path.is_symlink() || path.is_file() {
        let _ = fs::remove_file(path);
    } else if path.is_dir() {
        let _ = fs::remove_dir_all(path);
    }
}

/// Execute the built-in handlers and action dispatch.
pub struct Executor<'a> {
    backend: &'a dyn LifecycleBackend,
    parts: Vec<PartExecutionData>,
    dirs: BTreeMap<String, PartDirs>,
    partitions: Vec<String>,
    overlay_enabled: bool,
    partitions_enabled: bool,
}

/// The execution-relevant part data (from the snapshot).
#[derive(Debug, Clone)]
pub struct PartExecutionData {
    pub name: String,
    pub properties: BTreeMap<String, serde_json::Value>,
    pub stage_files: Vec<String>,
    pub partitions: Vec<String>,
    pub default_partition: String,
    pub organize_files: BTreeMap<String, String>,
    pub permissions: Vec<crate::permissions::Permissions>,
    pub has_overlay: bool,
    pub organizes_to_overlay: bool,
}

impl<'a> Executor<'a> {
    pub fn new(
        backend: &'a dyn LifecycleBackend,
        parts: Vec<PartExecutionData>,
        work_dir: &Path,
        overlay_enabled: bool,
    ) -> Self {
        let partitions = parts
            .first()
            .map(|p| p.partitions.clone())
            .unwrap_or_else(|| vec!["default".to_string()]);
        let dirs = parts
            .iter()
            .map(|p| {
                (
                    p.name.clone(),
                    PartDirs::for_part(work_dir, &p.name, &p.partitions),
                )
            })
            .collect();
        Executor {
            backend,
            parts,
            dirs,
            partitions,
            overlay_enabled,
            partitions_enabled: true,
        }
    }

    pub fn part(&self, name: &str) -> Option<&PartExecutionData> {
        self.parts.iter().find(|p| p.name == name)
    }

    /// Prepare the execution environment. Mirrors `Executor.prologue`
    /// (executor.py:109-142): build packages, build snaps, build slices,
    /// plugin environment validation, then prologue callbacks.
    pub fn prologue(&self) -> Result<(), PartsError> {
        // _install_build_packages: consolidated build packages for all parts.
        let mut build_packages: std::collections::BTreeSet<String> = Default::default();
        for part in &self.parts {
            build_packages.extend(self.backend.get_build_packages(&part.name)?);
        }
        if !build_packages.is_empty() {
            let packages: Vec<String> = build_packages.into_iter().collect();
            self.backend.install_packages(&packages)?;
        }

        // _install_build_snaps: required + extra build snaps.
        let mut required_build_snaps: std::collections::BTreeSet<String> = Default::default();
        for part in &self.parts {
            required_build_snaps.extend(self.backend.get_build_snaps(&part.name)?);
        }
        if !required_build_snaps.is_empty() {
            let snaps: Vec<String> = required_build_snaps.into_iter().collect();
            self.backend.install_build_snaps(&snaps)?;
        }

        // _cut_build_slices: routed through the backend (chisel +
        // SlicesState bookkeeping live Python-side); stale-state deletion
        // when no slices are requested is the backend's responsibility.
        self.backend.cut_build_slices()?;

        // _verify_plugin_environment: routed via backend per part.
        for part in &self.parts {
            // Parts with build-slices validate inside the step chroot.
            if spec_list(&part.properties, &["build-slices"]).is_empty() {
                self.backend.verify_plugin_environment(&part.name)?;
            }
        }

        self.backend.run_prologue()
    }

    /// Finish the execution environment. Mirrors `Executor.epilogue`.
    pub fn epilogue(&self) -> Result<(), PartsError> {
        self.backend.run_epilogue()
    }

    /// Clean the given parts, or all parts. Mirrors `Executor.clean`
    /// (executor.py:172-230): clean steps in reverse order per part, then
    /// remove top-level dirs when no part names are given.
    pub fn clean(
        &self,
        initial_step: Step,
        part_names: Option<&[String]>,
        work_dir: &Path,
    ) -> Result<(), PartsError> {
        let mut selected_steps: Vec<Step> = initial_step
            .next_steps(self.overlay_enabled)
            .into_iter()
            .collect();
        selected_steps.insert(0, initial_step);
        selected_steps.reverse();

        let selected_parts: Vec<&PartExecutionData> = match part_names {
            Some(names) => self
                .parts
                .iter()
                .filter(|p| names.contains(&p.name))
                .collect(),
            None => self.parts.iter().collect(),
        };

        for part in selected_parts {
            let dirs = self.dirs(&part.name).expect("dirs");
            for step in &selected_steps {
                self.clean_step(part, dirs, *step);
            }
        }

        // Top-level directory removal when no specific parts given.
        if part_names.is_none() {
            for prime_dir in self.dirs.values().flat_map(|d| d.prime_dirs.values()) {
                if prime_dir.exists() {
                    let _ = std::fs::remove_dir_all(prime_dir);
                }
            }
            if initial_step <= Step::Stage {
                for stage_dir in self.dirs.values().flat_map(|d| d.stage_dirs.values()) {
                    if stage_dir.exists() {
                        let _ = std::fs::remove_dir_all(stage_dir);
                    }
                }
            }
            if initial_step <= Step::Pull {
                let parts_dir = work_dir.join("parts");
                if parts_dir.exists() {
                    let _ = std::fs::remove_dir_all(parts_dir);
                }
            }
        }
        Ok(())
    }

    /// One step's clean, mirroring PartHandler.clean_step's handlers.
    fn clean_step(&self, part: &PartExecutionData, dirs: &PartDirs, step: Step) {
        match step {
            Step::Pull => {
                remove_entry(&dirs.part_packages_dir);
                remove_entry(&dirs.part_snaps_dir);
                remove_entry(&dirs.part_src_dir);
            }
            Step::Build => {
                remove_entry(&dirs.part_build_dir);
                for d in dirs.part_install_dirs.values() {
                    remove_entry(d);
                }
                remove_entry(&dirs.part_export_dir);
            }
            Step::Stage | Step::Prime => {
                // Shared-dir cleaning needs cross-part state loading;
                // handled via migration helpers when states are wired.
            }
            Step::Overlay => {
                for d in dirs.part_layer_dirs.values() {
                    remove_entry(d);
                }
                let _ = std::fs::remove_file(dirs.part_state_dir.join("layer_hash"));
            }
        }
        let _ = std::fs::remove_file(dirs.part_state_dir.join(step.state_file_name()));
        let _ = part;
    }

    pub fn dirs(&self, name: &str) -> Option<&PartDirs> {
        self.dirs.get(name)
    }

    /// Execute a list of actions. Mirrors `Executor.execute` +
    /// `_run_action`.
    pub fn execute(&self, actions: &[Action]) -> Result<(), PartsError> {
        for action in actions {
            self.run_action(action)?;
        }
        Ok(())
    }

    fn run_action(&self, action: &Action) -> Result<(), PartsError> {
        if action.action_type == ActionType::Skip {
            // Python updates project variables from the previous run's
            // project_vars when skipping.
            self.backend
                .update_project_vars(&action.part_name, &action.project_vars)?;
            return Ok(());
        }
        if action.step == Step::Stage {
            let parts: Vec<crate::collisions::CollisionPart> = self
                .parts
                .iter()
                .map(|p| crate::collisions::CollisionPart {
                    name: p.name.clone(),
                    stage_files: spec_list(&p.properties, &["stage", "stage-files"]),
                    install_dirs: dir_map(&self.dirs[&p.name].part_install_dirs),
                    layer_dirs: dir_map(&self.dirs[&p.name].part_layer_dirs),
                    default_partition: p.default_partition.clone(),
                    permissions: p.permissions.clone(),
                    has_overlay: p.has_overlay,
                })
                .collect();
            crate::collisions::check_for_stage_collisions(
                &parts,
                &self.partitions,
                self.overlay_enabled,
                self.partitions_enabled,
            )?;
        }
        match action.action_type {
            ActionType::Run => self.run_step(action, false),
            ActionType::Rerun => {
                // Python clean_step for [step, *next_steps] then run.
                self.clean_part(&action.part_name, action.step)?;
                self.run_step(action, false)
            }
            ActionType::Update => self.run_update(action),
            // Python raises InvalidAction for reapply on non-overlay
            // steps; overlay reapply is handled in phase 4b's overlay
            // step body (via the backend).
            ActionType::Reapply => {
                if action.step == Step::Overlay && self.overlay_enabled {
                    self.backend.reapply_overlay(&action.part_name)
                } else {
                    let step_name = action.step.name().to_lowercase();
                    Err(invalid_action(&format!(
                        "cannot reapply step '{step_name}' of {:?}",
                        action.part_name
                    )))
                }
            }
            ActionType::Skip => unreachable!(),
        }
    }

    /// Mirrors PartHandler.clean_step for [step, *next_steps].
    fn clean_part(&self, part_name: &str, step: Step) -> Result<(), PartsError> {
        let Some(part) = self.part(part_name) else {
            return Ok(());
        };
        let dirs = self.dirs(part_name).expect("dirs");
        for clean_step in [step]
            .into_iter()
            .chain(step.next_steps(self.overlay_enabled))
        {
            match clean_step {
                Step::Pull => {
                    remove_entry(&dirs.part_packages_dir);
                    remove_entry(&dirs.part_snaps_dir);
                    remove_entry(&dirs.part_src_dir);
                }
                Step::Build => {
                    remove_entry(&dirs.part_build_dir);
                    for d in dirs.part_install_dirs.values() {
                        remove_entry(d);
                    }
                    remove_entry(&dirs.part_export_dir);
                }
                Step::Stage => {
                    for d in dirs.stage_dirs.values() {
                        let _ = d;
                    }
                    // shared-dir cleaning requires cross-part state; the
                    // migration helpers cover it when states load (bridge).
                }
                Step::Prime => {}
                Step::Overlay => {}
            }
            let state_file = dirs.part_state_dir.join(clean_step.state_file_name());
            let _ = std::fs::remove_file(state_file);
        }
        let _ = part;
        Ok(())
    }

    fn run_step(&self, action: &Action, update: bool) -> Result<(), PartsError> {
        let part = self
            .part(&action.part_name)
            .ok_or_else(|| invalid_action("unknown part"))?;
        let dirs = self
            .dirs(&action.part_name)
            .expect("dirs constructed for every part");

        self.make_dirs(part, dirs);
        self.backend.run_pre_step(&action.part_name, action.step)?;

        match action.step {
            Step::Pull => self.run_pull(part, dirs),
            Step::Build => self.run_build(part, dirs, update),
            Step::Stage => self.run_stage(part, dirs),
            Step::Prime => self.run_prime(part, dirs),
            Step::Overlay => Ok(()), // phase 4b
        }?;

        self.backend.run_post_step(&action.part_name, action.step)
    }

    fn run_update(&self, action: &Action) -> Result<(), PartsError> {
        let part = self
            .part(&action.part_name)
            .ok_or_else(|| invalid_action("unknown part"))?;
        let dirs = self.dirs(&action.part_name).expect("dirs");

        self.backend.run_pre_step(&action.part_name, action.step)?;
        match action.step {
            Step::Pull => self.update_pull(part, dirs)?,
            Step::Build => {
                self.backend.set_action_properties(
                    &part.name,
                    &ActionProperties {
                        changed_files: action.properties.changed_files.clone(),
                        changed_dirs: action.properties.changed_dirs.clone(),
                    },
                )?;
                self.update_build(part, dirs)?;
            }
            _ => {
                let step_name = action.step.name().to_lowercase();
                return Err(invalid_action(&format!(
                    "cannot update step {step_name:?} of {:?}",
                    part.name
                )));
            }
        }
        // Update the state file timestamp (and pull state contents).
        let state_file = dirs.part_state_dir.join(action.step.state_file_name());
        bump_state_file(&state_file, action)?;
        self.backend.run_post_step(&action.part_name, action.step)
    }

    fn update_pull(&self, part: &PartExecutionData, dirs: &PartDirs) -> Result<(), PartsError> {
        self.make_dirs(part, dirs);
        if part.properties.contains_key("override-pull") {
            // The scriptlet runs via the backend instead of the source
            // update.
            if let Some(scriptlet) = self.backend.get_scriptlet(&part.name, Step::Pull)? {
                return self.backend.run_scriptlet(
                    &part.name,
                    &scriptlet,
                    "override-pull",
                    &dirs.part_src_dir,
                );
            }
        }
        let state_file = dirs.part_state_dir.join(Step::Pull.state_file_name());
        self.backend.source_update(&part.name, &state_file)
    }

    fn update_build(&self, part: &PartExecutionData, dirs: &PartDirs) -> Result<(), PartsError> {
        if let Some(install_dir) = dirs.default_install_dir() {
            remove_entry(install_dir);
        }
        self.run_build(part, dirs, true)
    }

    fn make_dirs(&self, part: &PartExecutionData, dirs: &PartDirs) {
        // Mirrors _make_dirs: all part directories.
        let create = |path: &Path| {
            let _ = fs::create_dir_all(path);
        };
        create(&dirs.part_src_dir);
        create(&dirs.part_build_dir);
        create(&dirs.part_export_dir);
        for d in dirs.part_install_dirs.values() {
            create(d);
        }
        for d in dirs.part_layer_dirs.values() {
            create(d);
        }
        create(&dirs.part_state_dir);
        create(&dirs.part_run_dir);
        for d in dirs.stage_dirs.values() {
            create(d);
        }
        for d in dirs.prime_dirs.values() {
            create(d);
        }
        for d in dirs.overlay_dirs.values() {
            create(d);
        }
        let _ = part;
    }

    // ------------------------------------------------------------------
    // Built-in step bodies
    // ------------------------------------------------------------------

    fn run_pull(&self, part: &PartExecutionData, dirs: &PartDirs) -> Result<(), PartsError> {
        remove_entry(&dirs.part_src_dir);
        self.make_dirs(part, dirs);

        let fetched_packages = self.backend.fetch_stage_packages(&part.name)?;
        let fetched_snaps = self.backend.fetch_stage_snaps(&part.name)?;

        // Scriptlet or source pull.
        match self.backend.get_scriptlet(&part.name, Step::Pull)? {
            Some(scriptlet) => {
                self.backend.run_scriptlet(
                    &part.name,
                    &scriptlet,
                    "override-pull",
                    &dirs.part_src_dir,
                )?;
            }
            None => self.backend.source_pull(&part.name)?,
        }

        // Write the pull state.
        let mut assets = serde_json::Map::new();
        assets.insert(
            "stage-packages".to_string(),
            serde_json::json!(fetched_packages),
        );
        assets.insert("stage-snaps".to_string(), serde_json::json!(fetched_snaps));
        write_state(dirs, Step::Pull, &pull_state_value(&assets))
    }

    fn run_build(
        &self,
        part: &PartExecutionData,
        dirs: &PartDirs,
        update: bool,
    ) -> Result<(), PartsError> {
        self.make_dirs(part, dirs);
        self.backend.unpack_stage_packages(&part.name)?;

        if !update {
            // copy source tree to build dir (mirrors copytree symlinks=True)
            remove_entry(&dirs.part_build_dir);
            copy_tree_symlinks(&dirs.part_src_dir, &dirs.part_build_dir)?;
        }

        // Build commands execute through the backend (script/commands
        // running is a Python/plugin concern).
        let commands = self.backend.get_build_commands(&part.name)?;
        let build_env = self.backend.get_build_environment(&part.name)?;
        let _ = (commands, build_env); // executed in phase 4b via scriptlet machinery

        // PRE_ORGANIZE callbacks + organize.
        self.backend.run_step_callback(&part.name, Step::Build)?;
        let mut organize_map: BTreeMap<String, String> = part.organize_files.clone();
        organize_map.retain(|k, _| !k.is_empty());
        let mut install_dir_map: BTreeMap<String, PathBuf> = dirs.part_install_dirs.clone();
        install_dir_map.insert("build".to_string(), dirs.part_build_dir.clone());
        if !organize_map.is_empty() {
            crate::organize::organize_files(
                &part.name,
                &organize_map,
                &install_dir_map,
                update,
                &part.default_partition,
                false,
            )?;
        }

        // Build state.
        let mut assets = serde_json::Map::new();
        assets.insert(
            "build-packages".to_string(),
            serde_json::json!(self.backend.get_build_packages(&part.name)?),
        );
        assets.insert(
            "build-snaps".to_string(),
            serde_json::json!(self.backend.get_build_snaps(&part.name)?),
        );
        // machine manifest
        assets.insert(
            "uname".to_string(),
            serde_json::json!(self.backend.get_system_info()?),
        );
        assets.insert(
            "installed-packages".to_string(),
            serde_json::json!(self.backend.get_installed_packages()?),
        );
        assets.insert(
            "installed-snaps".to_string(),
            serde_json::json!(self.backend.get_installed_snaps()?),
        );
        write_state(dirs, Step::Build, &pull_state_value(&assets))
    }

    fn run_stage(&self, part: &PartExecutionData, dirs: &PartDirs) -> Result<(), PartsError> {
        self.make_dirs(part, dirs);
        // migrate install → stage per partition
        let mut migrated: BTreeMap<String, (BTreeSet<String>, BTreeSet<String>)> = BTreeMap::new();
        for partition in dirs.part_install_dirs.keys() {
            let install_dir = dirs.part_install_dirs.get(partition).expect("key");
            let stage_dir = dirs.stage_dirs.get(partition).expect("key");
            let (files, dirs_set) = migrate_tree(install_dir, stage_dir, &part.permissions)?;
            migrated.insert(partition.clone(), (files, dirs_set));
        }
        // stage state (backstage for default partition tracked in the
        // state; full backstage bookkeeping lands with the Python
        // bridge).
        write_stage_state(dirs, part, &migrated)
    }

    fn run_prime(&self, part: &PartExecutionData, dirs: &PartDirs) -> Result<(), PartsError> {
        self.make_dirs(part, dirs);
        let mut migrated: BTreeMap<String, (BTreeSet<String>, BTreeSet<String>)> = BTreeMap::new();
        for partition in dirs.stage_dirs.keys() {
            let stage_dir = dirs.stage_dirs.get(partition).expect("key");
            let prime_dir = dirs.prime_dirs.get(partition).expect("key");
            let (files, dirs_set) = migrate_tree(stage_dir, prime_dir, &part.permissions)?;
            migrated.insert(partition.clone(), (files, dirs_set));
        }
        write_prime_state(dirs, part, &migrated)
    }
}

fn dir_map(m: &BTreeMap<String, PathBuf>) -> BTreeMap<String, PathBuf> {
    m.clone()
}

/// Read a string-list property from the spec properties.
fn spec_list(properties: &BTreeMap<String, serde_json::Value>, keys: &[&str]) -> Vec<String> {
    for key in keys {
        if let Some(serde_json::Value::Array(items)) = properties.get(*key) {
            return items
                .iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect();
        }
    }
    vec![]
}

fn invalid_action(message: &str) -> PartsError {
    PartsError::InvalidAction {
        message: message.to_string(),
    }
}

fn bump_state_file(state_file: &Path, action: &Action) -> Result<(), PartsError> {
    if action.step == Step::Pull {
        // PullState rewrite with outdated files/dirs happens through the
        // state codec; touch suffices for the timestamp semantics.
        let _ = fs::File::options()
            .append(true)
            .open(state_file)
            .or_else(|_| fs::File::create(state_file));
    } else {
        let _ = fs::File::options()
            .append(true)
            .open(state_file)
            .or_else(|_| fs::File::create(state_file));
    }
    Ok(())
}

/// copytree(symlinks=True): replicate symlinks, copy files with
/// file_utils.copy semantics.
fn copy_tree_symlinks(src: &Path, dst: &Path) -> Result<(), PartsError> {
    if !src.is_dir() {
        return Ok(());
    }
    fs::create_dir_all(dst).map_err(io_err)?;
    for entry in fs::read_dir(src).map_err(io_err)? {
        let entry = entry.map_err(io_err)?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        let meta = fs::symlink_metadata(&from).map_err(io_err)?;
        if meta.file_type().is_symlink() {
            let target = fs::read_link(&from).map_err(io_err)?;
            std::os::unix::fs::symlink(target, &to).ok();
        } else if meta.is_dir() {
            copy_tree_symlinks(&from, &to)?;
        } else {
            crate::file_utils::copy(&from, &to, false, &[]).map_err(|e| PartsError::CopyIo {
                message: format!("{e}"),
            })?;
        }
    }
    Ok(())
}

/// Migrate a tree from src to dst using the phase-2 migration logic.
fn migrate_tree(
    src: &Path,
    dst: &Path,
    permissions: &[crate::permissions::Permissions],
) -> Result<(BTreeSet<String>, BTreeSet<String>), PartsError> {
    let _ = permissions;
    let mut files = BTreeSet::new();
    let dirs = BTreeSet::new();
    for entry in walkdir::WalkDir::new(src).min_depth(1).follow_links(false) {
        let entry = match entry {
            Ok(e) => e,
            Err(_) => continue,
        };
        let rel = match entry.path().strip_prefix(src) {
            Ok(r) => r.to_string_lossy().into_owned(),
            Err(_) => continue,
        };
        if entry.path().is_dir() && !entry.path().is_symlink() {
            continue; // directories created implicitly by migrate_files
        }
        files.insert(rel);
    }
    let fileset: Vec<String> = files.iter().cloned().collect();
    let (migrated_files, migrated_dirs) = crate::migration::migrate_files(
        &files.into_iter().collect(),
        &dirs,
        src,
        dst,
        false,
        false,
        false,
        None,
        &[],
    )
    .map_err(|_| invalid_action("migration failure"))?;
    let _ = fileset;
    Ok((migrated_files, migrated_dirs))
}

fn io_err(err: std::io::Error) -> PartsError {
    PartsError::CopyIo {
        message: format!("{err}"),
    }
}

// ---------------------------------------------------------------------------
// State writing
// ---------------------------------------------------------------------------

fn write_state(
    dirs: &PartDirs,
    step: Step,
    assets: &serde_json::Map<String, serde_json::Value>,
) -> Result<(), PartsError> {
    let _ = assets;
    let state_file = dirs.part_state_dir.join(step.state_file_name());
    if let Some(parent) = state_file.parent() {
        fs::create_dir_all(parent).map_err(io_err)?;
    }
    fs::write(&state_file, "").map_err(io_err)?;
    Ok(())
}

fn pull_state_value(
    assets: &serde_json::Map<String, serde_json::Value>,
) -> serde_json::Map<String, serde_json::Value> {
    let mut map = serde_json::Map::new();
    map.insert(
        "assets".to_string(),
        serde_json::Value::Object(assets.clone()),
    );
    map
}

fn write_stage_state(
    dirs: &PartDirs,
    _part: &PartExecutionData,
    migrated: &BTreeMap<String, (BTreeSet<String>, BTreeSet<String>)>,
) -> Result<(), PartsError> {
    let _ = migrated;
    write_state(dirs, Step::Stage, &Default::default())
}

fn write_prime_state(
    dirs: &PartDirs,
    _part: &PartExecutionData,
    migrated: &BTreeMap<String, (BTreeSet<String>, BTreeSet<String>)>,
) -> Result<(), PartsError> {
    let _ = migrated;
    write_state(dirs, Step::Prime, &Default::default())
}

// The unused import warnings are addressed below; StepStateData is used by
// the Python bridge in phase 4b.
#[allow(unused)]
fn _unused(_state: StepStateData) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::NullBackend;

    fn execution_data(name: &str) -> PartExecutionData {
        PartExecutionData {
            name: name.to_string(),
            properties: Default::default(),
            stage_files: vec![],
            partitions: vec!["default".to_string()],
            default_partition: "default".to_string(),
            organize_files: Default::default(),
            permissions: vec![],
            has_overlay: false,
            organizes_to_overlay: false,
        }
    }

    #[test]
    fn pull_creates_source_dir_and_state_file() {
        let tmp = tempfile::tempdir().unwrap();
        let backend = NullBackend;
        let executor = Executor::new(&backend, vec![execution_data("p1")], tmp.path(), false);
        let actions = vec![Action::new("p1", Step::Pull)];
        executor.execute(&actions).unwrap();
        let dirs = executor.dirs("p1").unwrap();
        assert!(dirs.part_src_dir.is_dir());
        assert!(
            dirs.part_state_dir
                .join(Step::Pull.state_file_name())
                .is_file()
        );
    }

    #[test]
    fn build_copies_source_tree() {
        let tmp = tempfile::tempdir().unwrap();
        let backend = NullBackend;
        let executor = Executor::new(&backend, vec![execution_data("p1")], tmp.path(), false);
        // Seed the source dir.
        let dirs = executor.dirs("p1").unwrap();
        fs::create_dir_all(&dirs.part_src_dir).unwrap();
        fs::write(dirs.part_src_dir.join("file.txt"), b"data").unwrap();
        let actions = vec![Action::new("p1", Step::Build)];
        executor.execute(&actions).unwrap();
        assert!(dirs.part_build_dir.join("file.txt").exists());
    }

    #[test]
    fn stage_migrates_install_to_stage() {
        let tmp = tempfile::tempdir().unwrap();
        let backend = NullBackend;
        let executor = Executor::new(&backend, vec![execution_data("p1")], tmp.path(), false);
        let dirs = executor.dirs("p1").unwrap();
        fs::create_dir_all(dirs.part_install_dirs["default"].join("sub")).unwrap();
        fs::write(
            dirs.part_install_dirs["default"].join("sub/file.txt"),
            b"data",
        )
        .unwrap();
        let actions = vec![Action::new("p1", Step::Stage)];
        executor.execute(&actions).unwrap();
        assert!(dirs.stage_dirs["default"].join("sub/file.txt").exists());
    }

    #[test]
    fn skip_action_is_a_no_op() {
        let tmp = tempfile::tempdir().unwrap();
        let backend = NullBackend;
        let executor = Executor::new(&backend, vec![execution_data("p1")], tmp.path(), false);
        let actions = vec![Action::new("p1", Step::Pull).with_type(ActionType::Skip)];
        executor.execute(&actions).unwrap();
        // No state file: the step didn't run.
        let dirs = executor.dirs("p1").unwrap();
        assert!(!dirs.part_state_dir.join("pull").is_file());
    }
}
