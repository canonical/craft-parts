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

use pyo3::prelude::*;

use crate::actions::{Action, ActionProperties, ActionType};
use crate::backend::{LifecycleBackend, PartDirs};
use crate::lifecycle_error::{ExecutionError, PartsError};
use crate::states::{MigrationContents, MigrationState, StepStateData};
use crate::steps::Step;

/// Remove a directory entry (file, symlink, or tree).
/// Mirrors `part_handler._remove`.
pub fn remove_entry(path: &Path) -> Result<(), ExecutionError> {
    let result = if path.is_symlink() || path.is_file() {
        fs::remove_file(path)
    } else if path.is_dir() {
        fs::remove_dir_all(path)
    } else {
        Ok(())
    };
    match result {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(io_err(error)),
    }
}

/// Execute the built-in handlers and action dispatch.
pub struct Executor<'a> {
    pub(crate) backend: &'a dyn LifecycleBackend,
    pub(crate) parts: Vec<PartExecutionData>,
    dirs: BTreeMap<String, PartDirs>,
    partitions: Vec<String>,
    pub(crate) overlay_enabled: bool,
    partitions_enabled: bool,
    pub(crate) base_layer_hash: Option<Vec<u8>>,
    pub(crate) track_stage_packages: bool,
    pub(crate) work_dir: PathBuf,
    overlay_viewers: std::collections::HashSet<String>,
}

/// The execution-relevant part data (from the snapshot).
#[derive(Debug, Clone)]
pub struct PartExecutionData {
    pub name: String,
    pub properties: BTreeMap<String, serde_json::Value>,
    pub part_src_subdir: PathBuf,
    pub part_build_subdir: PathBuf,
    pub stage_files: Vec<String>,
    pub partitions: Vec<String>,
    pub default_partition: String,
    pub organize_files: BTreeMap<String, String>,
    pub permissions: Vec<crate::permissions::Permissions>,
    pub has_overlay: bool,
    pub organizes_to_overlay: bool,
}

pub type MigrationResult = BTreeMap<String, (BTreeSet<String>, BTreeSet<String>)>;
pub type ChrootResult = (
    MigrationResult,
    Option<(BTreeSet<String>, BTreeSet<String>)>,
);

impl<'a> Executor<'a> {
    pub fn new(
        backend: &'a dyn LifecycleBackend,
        parts: Vec<PartExecutionData>,
        work_dir: &Path,
        base_layer_hash: Option<Vec<u8>>,
        track_stage_packages: bool,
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
        let overlay_viewers = compute_overlay_viewers(&parts);
        Executor {
            backend,
            parts,
            dirs,
            partitions,
            overlay_enabled,
            partitions_enabled: true,
            base_layer_hash,
            track_stage_packages,
            work_dir: work_dir.to_path_buf(),
            overlay_viewers,
        }
    }

    pub fn part(&self, name: &str) -> Option<&PartExecutionData> {
        self.parts.iter().find(|p| p.name == name)
    }

    /// Prepare the execution environment. Mirrors `Executor.prologue`
    /// (executor.py:109-142): build packages, build snaps, build slices,
    /// plugin environment validation, then prologue callbacks.
    pub fn prologue(&self) -> Result<(), ExecutionError> {
        self.backend.ensure_all_parts()?;
        let mut build_packages: std::collections::BTreeSet<String> = self
            .backend
            .get_extra_build_packages()?
            .into_iter()
            .collect();
        for part in &self.parts {
            build_packages.extend(self.backend.get_build_packages(&part.name)?);
        }
        let packages: Vec<String> = build_packages.into_iter().collect();
        self.backend.install_packages(&packages)?;

        let mut required_build_snaps: std::collections::BTreeSet<String> = Default::default();
        for part in &self.parts {
            required_build_snaps.extend(self.backend.get_build_snaps(&part.name)?);
        }
        let extra_build_snaps: std::collections::BTreeSet<String> = self
            .backend
            .get_extra_build_snaps()?
            .into_iter()
            .filter(|snap| !required_build_snaps.contains(snap))
            .collect();
        if (!required_build_snaps.is_empty() || !extra_build_snaps.is_empty())
            && !self.backend.is_inside_container()?
        {
            if !extra_build_snaps.is_empty() {
                let snaps: Vec<String> = extra_build_snaps.into_iter().collect();
                self.backend.install_build_snaps(&snaps, false)?;
            }
            if !required_build_snaps.is_empty() {
                let snaps: Vec<String> = required_build_snaps.into_iter().collect();
                self.backend.install_build_snaps(&snaps, true)?;
            }
        }

        let build_slices: BTreeSet<String> = self
            .parts
            .iter()
            .flat_map(|part| spec_list(&part.properties, &["build-slices"]))
            .collect();
        let slices_dir = self.work_dir.join("build-slices");
        let slices_state_file = self.work_dir.join("build_slices_state.yaml");
        if build_slices.is_empty() {
            let _ = fs::remove_file(slices_state_file);
            if slices_dir.exists() {
                self.backend.remove_dir_all(&slices_dir)?;
            }
        } else {
            let slices: Vec<String> = build_slices.into_iter().collect();
            if self.backend.build_slices_match(&slices)? {
                self.prepare_build_slices_root(&slices_dir)?;
            } else {
                if slices_dir.exists() {
                    self.backend.remove_dir_all(&slices_dir)?;
                }
                fs::create_dir_all(&slices_dir).map_err(io_err)?;
                self.backend.cut_build_slices(&slices, &slices_dir)?;
                self.prepare_build_slices_root(&slices_dir)?;
                write_slices_state(&slices_state_file, &slices)?;
            }
        }

        for part in &self.parts {
            if spec_list(&part.properties, &["build-slices"]).is_empty() {
                self.backend.verify_plugin_environment(&part.name)?;
            }
        }

        if self.backend.overlay_cache_level()? == 0
            && self.parts.iter().any(|part| {
                !spec_list(&part.properties, &["overlay-packages"]).is_empty()
                    || !spec_list(&part.properties, &["overlay-recommended-packages"]).is_empty()
            })
        {
            let mount = self.backend.enter_package_cache_mount()?;
            let result = (|| {
                self.backend.run_configure_overlay()?;
                self.backend.refresh_overlay_packages(&mount)
            })();
            let exit_result = self.backend.exit_mount(&mount);
            result?;
            exit_result?;
        }
        self.backend.run_prologue()?;
        self.backend.set_stage_packages_filters()
    }

    fn prepare_build_slices_root(&self, slices_dir: &Path) -> Result<(), ExecutionError> {
        for mountpoint in ["dev", "proc", "sys"] {
            fs::create_dir_all(slices_dir.join(mountpoint)).map_err(io_err)?;
        }
        if !slices_dir.join("bin/bash").is_file() {
            return Err(PartsError::BuildSlicesEnvironment.into());
        }
        Ok(())
    }

    /// Finish the execution environment. Mirrors `Executor.epilogue`.
    pub fn epilogue(&self) -> Result<(), ExecutionError> {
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
    ) -> Result<(), ExecutionError> {
        let mut selected_steps: Vec<Step> = initial_step
            .next_steps(self.overlay_enabled)
            .into_iter()
            .collect();
        selected_steps.insert(0, initial_step);
        selected_steps.reverse();

        if let Some(names) = part_names {
            for name in names {
                if self.part(name).is_none() {
                    return Err(PartsError::InvalidPartName {
                        part_name: name.clone(),
                    }
                    .into());
                }
            }
        }
        let clean_all = part_names.is_none() || part_names.is_some_and(|names| names.is_empty());
        let selected_parts: Vec<&PartExecutionData> = match part_names {
            Some(names) if !clean_all => self
                .parts
                .iter()
                .filter(|p| names.contains(&p.name))
                .collect(),
            _ => self.parts.iter().collect(),
        };

        for part in selected_parts {
            let dirs = self.dirs(&part.name).expect("dirs");
            for step in &selected_steps {
                self.clean_step(part, dirs, *step)?;
            }
        }

        // Top-level directory removal when no specific parts given.
        if clean_all {
            for prime_dir in partition_dirs(work_dir, &self.partitions, "prime") {
                if prime_dir.exists() {
                    remove_entry(&prime_dir)?;
                }
            }
            if initial_step <= Step::Stage {
                for stage_dir in partition_dirs(work_dir, &self.partitions, "stage") {
                    if stage_dir.exists() {
                        remove_entry(&stage_dir)?;
                    }
                }
                let backstage = work_dir.join("backstage");
                if backstage.exists() {
                    remove_entry(&backstage)?;
                }
            }
            if initial_step <= Step::Build {
                let partition_dir = work_dir.join("partitions");
                if partition_dir.exists() {
                    remove_entry(&partition_dir)?;
                }
            }
            if initial_step <= Step::Overlay {
                for overlay_dir in partition_dirs(work_dir, &self.partitions, "overlay") {
                    if overlay_dir.exists() {
                        remove_entry(&overlay_dir)?;
                    }
                }
            }
            if initial_step <= Step::Pull {
                let parts_dir = work_dir.join("parts");
                if parts_dir.exists() {
                    remove_entry(&parts_dir)?;
                }
            }
        }
        if clean_all {
            self.backend.remove_alias_symlinks(initial_step)?;
        }
        Ok(())
    }

    fn load_part_migration_states(
        &self,
        step: Step,
    ) -> Result<BTreeMap<String, crate::migration::MigrationContentsData>, ExecutionError> {
        let mut states = BTreeMap::new();
        for part in &self.parts {
            let path = self.dirs[&part.name]
                .part_state_dir
                .join(step.state_file_name());
            if !path.is_file() {
                continue;
            }
            let yaml = fs::read_to_string(path).map_err(io_err)?;
            let Some(state) = crate::state_manager::parse_state(step, &yaml)? else {
                continue;
            };
            let base = state.base();
            states.insert(
                part.name.clone(),
                crate::migration::MigrationContentsData {
                    partition: base.partition.clone(),
                    files: base.files.iter().cloned().collect(),
                    directories: base.directories.iter().cloned().collect(),
                    partitions_contents: base
                        .partitions_contents
                        .iter()
                        .map(|(partition, contents)| {
                            (
                                partition.clone(),
                                (
                                    contents.files.iter().cloned().collect(),
                                    contents.directories.iter().cloned().collect(),
                                ),
                            )
                        })
                        .collect(),
                },
            );
        }
        Ok(states)
    }

    fn load_backstage_states(
        &self,
    ) -> Result<BTreeMap<String, (BTreeSet<String>, BTreeSet<String>)>, ExecutionError> {
        let mut states = BTreeMap::new();
        for part in &self.parts {
            let path = self.dirs[&part.name].part_state_dir.join("stage");
            if !path.is_file() {
                continue;
            }
            let yaml = fs::read_to_string(path).map_err(io_err)?;
            let Some(StepStateData::Stage(state)) =
                crate::state_manager::parse_state(Step::Stage, &yaml)?
            else {
                continue;
            };
            states.insert(
                part.name.clone(),
                (
                    state.backstage_files.into_iter().collect(),
                    state.backstage_directories.into_iter().collect(),
                ),
            );
        }
        Ok(states)
    }

    fn load_overlay_migration_state(
        &self,
        _part: &PartExecutionData,
        dirs: &PartDirs,
        step: Step,
        partition: &str,
    ) -> Result<Option<crate::migration::MigrationContentsData>, ExecutionError> {
        let filename = match step {
            Step::Stage => "stage_overlay",
            Step::Prime => "prime_overlay",
            _ => return Ok(None),
        };
        let path = dirs.overlay_dirs[partition].join(filename);
        if !path.is_file() {
            return Ok(None);
        }
        let yaml = fs::read_to_string(path).map_err(io_err)?;
        let Some(state) = crate::state_manager::parse_state(Step::Stage, &yaml)? else {
            return Ok(None);
        };
        let base = state.base();
        Ok(Some(crate::migration::MigrationContentsData {
            partition: base.partition.clone(),
            files: base.files.iter().cloned().collect(),
            directories: base.directories.iter().cloned().collect(),
            partitions_contents: base
                .partitions_contents
                .iter()
                .map(|(partition, contents)| {
                    (
                        partition.clone(),
                        (
                            contents.files.iter().cloned().collect(),
                            contents.directories.iter().cloned().collect(),
                        ),
                    )
                })
                .collect(),
        }))
    }

    /// One step's clean, mirroring PartHandler.clean_step's handlers.
    fn clean_step(
        &self,
        part: &PartExecutionData,
        dirs: &PartDirs,
        step: Step,
    ) -> Result<(), ExecutionError> {
        match step {
            Step::Pull => {
                remove_entry(&dirs.part_packages_dir)?;
                remove_entry(&dirs.part_snaps_dir)?;
                remove_entry(&dirs.part_src_dir)?;
            }
            Step::Build => {
                remove_entry(&dirs.part_build_dir)?;
                for d in dirs.part_install_dirs.values() {
                    remove_entry(d)?;
                }
                remove_entry(&dirs.part_export_dir)?;
            }
            Step::Stage => {
                let part_states = self.load_part_migration_states(Step::Stage)?;
                for (partition, shared_dir) in &dirs.stage_dirs {
                    let overlay_state =
                        self.load_overlay_migration_state(part, dirs, Step::Stage, partition)?;
                    crate::migration::clean_shared_area(
                        &part.name,
                        shared_dir,
                        &part_states,
                        overlay_state.as_ref(),
                        Some(partition),
                    );
                    if part.has_overlay
                        && self
                            .parts
                            .iter()
                            .filter(|candidate| {
                                (candidate.has_overlay || candidate.organizes_to_overlay)
                                    && self.dirs[&candidate.name]
                                        .part_state_dir
                                        .join(step.state_file_name())
                                        .is_file()
                            })
                            .count()
                            == 1
                    {
                        crate::migration::clean_shared_overlay(
                            shared_dir,
                            &part_states,
                            overlay_state.as_ref(),
                            Some(partition),
                        );
                        remove_state_file(&dirs.overlay_dirs[partition].join("stage_overlay"))?;
                    }
                }
                let backstage_states = self.load_backstage_states()?;
                crate::migration::clean_backstage(
                    &part.name,
                    &dirs.backstage_dir,
                    &backstage_states,
                );
            }
            Step::Prime => {
                let part_states = self.load_part_migration_states(Step::Prime)?;
                for (partition, shared_dir) in &dirs.prime_dirs {
                    let overlay_state =
                        self.load_overlay_migration_state(part, dirs, Step::Prime, partition)?;
                    crate::migration::clean_shared_area(
                        &part.name,
                        shared_dir,
                        &part_states,
                        overlay_state.as_ref(),
                        Some(partition),
                    );
                    if part.has_overlay
                        && self
                            .parts
                            .iter()
                            .filter(|candidate| {
                                (candidate.has_overlay || candidate.organizes_to_overlay)
                                    && self.dirs[&candidate.name]
                                        .part_state_dir
                                        .join(step.state_file_name())
                                        .is_file()
                            })
                            .count()
                            == 1
                    {
                        crate::migration::clean_shared_overlay(
                            shared_dir,
                            &part_states,
                            overlay_state.as_ref(),
                            Some(partition),
                        );
                        remove_state_file(&dirs.overlay_dirs[partition].join("prime_overlay"))?;
                    }
                }
            }
            Step::Overlay => {
                for d in dirs.part_layer_dirs.values() {
                    remove_entry(d)?;
                }
                remove_state_file(&dirs.part_state_dir.join("layer_hash"))?;
                self.backend.clean_overlay_package_cache(&part.name)?;
            }
        }
        remove_state_file(&dirs.part_state_dir.join(step.state_file_name()))?;
        let _ = part;
        Ok(())
    }

    /// Set whether partition-aware organize and collision semantics are enabled.
    pub fn set_partitions_enabled(&mut self, enabled: bool) {
        self.partitions_enabled = enabled;
    }

    /// Set the project's canonical partition list.
    pub fn set_partitions(&mut self, partitions: Vec<String>) {
        self.partitions = partitions;
    }

    pub fn dirs(&self, name: &str) -> Option<&PartDirs> {
        self.dirs.get(name)
    }

    /// Execute a list of actions. Mirrors `Executor.execute` +
    /// `_run_action`.
    pub fn execute(&self, actions: &[Action]) -> Result<(), ExecutionError> {
        for action in actions {
            self.run_action(action)?;
        }
        Ok(())
    }

    fn run_action(&self, action: &Action) -> Result<(), ExecutionError> {
        if self.part(&action.part_name).is_none() {
            return Err(PartsError::InvalidPartName {
                part_name: action.part_name.clone(),
            }
            .into());
        }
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
                    let part = self
                        .part(&action.part_name)
                        .ok_or_else(|| invalid_action("unknown part"))?;
                    let dirs = self.dirs(&action.part_name).expect("dirs");
                    let step_info = self.backend.new_step_info(&action.part_name, action.step)?;
                    for layer_dir in dirs.part_layer_dirs.values() {
                        remove_entry(layer_dir)?;
                    }
                    self.run_overlay(part, dirs, &step_info).map(|_| ())
                } else {
                    let step_name = action.step.name().to_lowercase();
                    Err(invalid_action(&format!(
                        "cannot reapply step '{step_name}' of '{part_name}'",
                        part_name = action.part_name
                    )))
                }
            }
            ActionType::Skip => unreachable!(),
        }
    }

    /// Mirrors PartHandler.clean_step for [step, *next_steps].
    fn clean_part(&self, part_name: &str, step: Step) -> Result<(), ExecutionError> {
        let Some(part) = self.part(part_name) else {
            return Ok(());
        };
        let dirs = self.dirs(part_name).expect("dirs");
        for clean_step in [step]
            .into_iter()
            .chain(step.next_steps(self.overlay_enabled))
        {
            self.clean_step(part, dirs, clean_step)?;
        }
        Ok(())
    }

    fn run_step(&self, action: &Action, update: bool) -> Result<(), ExecutionError> {
        let part = self
            .part(&action.part_name)
            .ok_or_else(|| invalid_action("unknown part"))?;
        let dirs = self
            .dirs(&action.part_name)
            .expect("dirs constructed for every part");

        let step_info = self.backend.new_step_info(&action.part_name, action.step)?;
        if action.step == Step::Build {
            self.backend
                .set_action_properties(&action.part_name, &action.properties)?;
        }
        self.backend.run_pre_step(&step_info)?;

        match action.step {
            Step::Pull => self.run_pull(part, dirs, &step_info),
            Step::Build => self.run_build(part, dirs, update, &step_info),
            Step::Stage => self.run_stage(part, dirs, &step_info),
            Step::Prime => self.run_prime(part, dirs, &step_info),
            Step::Overlay => self
                .run_overlay(part, dirs, &step_info)
                .and_then(|state| write_state(dirs, &state)),
        }?;

        self.backend
            .attach_step_state(&step_info, &action.part_name, action.step)?;
        self.backend.run_post_step(&step_info)
    }

    fn run_update(&self, action: &Action) -> Result<(), ExecutionError> {
        let part = self
            .part(&action.part_name)
            .ok_or_else(|| invalid_action("unknown part"))?;
        let dirs = self.dirs(&action.part_name).expect("dirs");

        if action.step != Step::Pull && action.step != Step::Overlay && action.step != Step::Build {
            let step_name = action.step.name().to_lowercase();
            return Err(invalid_action(&format!(
                "cannot update step '{step_name}' of '{part_name}'",
                part_name = part.name
            )));
        }
        if action.step == Step::Build {
            self.backend.set_action_properties(
                &part.name,
                &ActionProperties {
                    changed_files: action.properties.changed_files.clone(),
                    changed_dirs: action.properties.changed_dirs.clone(),
                },
            )?;
        }
        let step_info = self.backend.new_step_info(&action.part_name, action.step)?;
        self.backend.run_pre_step(&step_info)?;
        match action.step {
            Step::Pull => {
                self.update_pull(part, dirs, &step_info)?;
                self.update_pull_state(part, dirs, action)?;
            }
            Step::Overlay => {
                let state_file = dirs.part_state_dir.join(action.step.state_file_name());
                bump_state_file(&state_file)?;
            }
            Step::Build => {
                self.update_build(part, dirs, &step_info)?;
                let state_file = dirs.part_state_dir.join(action.step.state_file_name());
                bump_state_file(&state_file)?;
            }
            _ => {
                let step_name = action.step.name().to_lowercase();
                return Err(invalid_action(&format!(
                    "cannot update step '{step_name}' of '{part_name}'",
                    part_name = part.name
                )));
            }
        }
        self.backend.run_post_step(&step_info)
    }

    fn update_pull(
        &self,
        part: &PartExecutionData,
        dirs: &PartDirs,
        step_info: &pyo3::Py<pyo3::PyAny>,
    ) -> Result<(), ExecutionError> {
        self.make_dirs(part, dirs)?;
        if part
            .properties
            .get("override-pull")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|script| !script.is_empty())
        {
            // The scriptlet runs via the backend instead of the source
            // update.
            if let Some(scriptlet) = self.backend.get_scriptlet(&part.name, Step::Pull)? {
                return self.backend.run_scriptlet(
                    step_info,
                    &scriptlet,
                    "override-pull",
                    &dirs.part_src_dir,
                );
            }
        }
        let state_file = dirs.part_state_dir.join(Step::Pull.state_file_name());
        self.backend.source_update(&part.name, &state_file)
    }

    fn update_pull_state(
        &self,
        part: &PartExecutionData,
        dirs: &PartDirs,
        action: &Action,
    ) -> Result<(), ExecutionError> {
        let state_file = dirs.part_state_dir.join(Step::Pull.state_file_name());
        let mut state = match fs::read_to_string(state_file) {
            Ok(yaml) => {
                let Some(StepStateData::Pull(state)) =
                    crate::state_manager::parse_state(Step::Pull, &yaml)?
                else {
                    return Err(invalid_action("cannot update pull without pull state"));
                };
                state
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                crate::states::PullState {
                    base: self.base_state(part, None)?,
                    assets: Default::default(),
                    outdated_dirs: None,
                    outdated_files: None,
                }
            }
            Err(error) => return Err(io_err(error)),
        };
        state.outdated_files = action.properties.changed_files.clone();
        state.outdated_dirs = action.properties.changed_dirs.clone();
        write_state(dirs, &StepStateData::Pull(state))
    }

    fn update_build(
        &self,
        part: &PartExecutionData,
        dirs: &PartDirs,
        step_info: &pyo3::Py<pyo3::PyAny>,
    ) -> Result<(), ExecutionError> {
        let state_file = dirs.part_state_dir.join(Step::Build.state_file_name());
        self.backend.update_build_source(&part.name, &state_file)?;
        if let Some(install_dir) = dirs.default_install_dir() {
            remove_entry(install_dir)?;
        }
        self.run_build(part, dirs, true, step_info)
    }

    fn make_dirs(&self, part: &PartExecutionData, dirs: &PartDirs) -> Result<(), ExecutionError> {
        self.backend.make_dirs(&part.name)?;
        for path in [
            &dirs.part_src_dir,
            &dirs.part_build_dir,
            &dirs.part_export_dir,
            &dirs.part_state_dir,
            &dirs.part_run_dir,
            &dirs.backstage_dir,
        ]
        .into_iter()
        .chain(dirs.part_install_dirs.values())
        .chain(dirs.part_layer_dirs.values())
        .chain(dirs.stage_dirs.values())
        .chain(dirs.prime_dirs.values())
        .chain(dirs.overlay_dirs.values())
        {
            fs::create_dir_all(path).map_err(io_err)?;
        }
        Ok(())
    }

    fn base_state(
        &self,
        part: &PartExecutionData,
        partition: Option<String>,
    ) -> Result<MigrationState, ExecutionError> {
        Ok(MigrationState {
            partition,
            files: vec![],
            directories: vec![],
            partitions_contents: vec![],
            part_properties: properties_to_values(&part.properties),
            project_options: self.backend.project_options()?,
        })
    }

    fn build_part_properties(
        &self,
        part: &PartExecutionData,
    ) -> Vec<(String, crate::yaml_emitter::Value)> {
        let mut properties = part.properties.clone();
        let build_slices: BTreeSet<String> = self
            .parts
            .iter()
            .flat_map(|part| spec_list(&part.properties, &["build-slices"]))
            .collect();
        properties.insert(
            "build-slices".to_string(),
            serde_json::json!(build_slices.into_iter().collect::<Vec<_>>()),
        );
        properties_to_values(&properties)
    }

    fn overlay_hash(&self) -> String {
        let mut previous = self.base_layer_hash.clone();
        for part in &self.parts {
            previous = Some(crate::sequencer::compute_layer_hash(
                &overlay_params(part),
                previous.as_deref(),
            ));
        }
        previous
            .unwrap_or_default()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    // ------------------------------------------------------------------
    // Built-in step bodies
    // ------------------------------------------------------------------

    fn run_pull(
        &self,
        part: &PartExecutionData,
        dirs: &PartDirs,
        step_info: &pyo3::Py<pyo3::PyAny>,
    ) -> Result<(), ExecutionError> {
        remove_entry(&dirs.part_src_dir)?;
        self.make_dirs(part, dirs)?;

        let fetched_packages = self.backend.fetch_stage_packages(&part.name)?;
        let fetched_snaps = self.backend.fetch_stage_snaps(&part.name)?;

        // Scriptlet or source pull.
        match self.backend.get_scriptlet(&part.name, Step::Pull)? {
            Some(scriptlet) => {
                self.backend.run_scriptlet(
                    step_info,
                    &scriptlet,
                    "override-pull",
                    &dirs.part_src_dir,
                )?;
            }
            None => {
                self.backend.source_pull(&part.name)?;
                let commands = self.backend.get_pull_commands(&part.name)?;
                if !commands.is_empty() {
                    self.backend.run_scriptlet(
                        step_info,
                        &commands.join("\n"),
                        "pull",
                        &part.part_src_subdir,
                    )?;
                }
            }
        }

        let mut assets = serde_json::Map::new();
        assets.insert(
            "stage-packages".to_string(),
            serde_json::json!(fetched_packages),
        );
        assets.insert("stage-snaps".to_string(), serde_json::json!(fetched_snaps));
        assets.insert(
            "source-details".to_string(),
            serde_json::json!(self.backend.source_details(&part.name)?),
        );
        let state = StepStateData::Pull(crate::states::PullState {
            base: self.base_state(part, None)?,
            assets,
            outdated_dirs: None,
            outdated_files: None,
        });
        write_state(dirs, &state)
    }

    pub fn run_default_step_body(
        &self,
        part_name: &str,
        step: Step,
        update: bool,
    ) -> Result<ChrootResult, ExecutionError> {
        let part = self
            .part(part_name)
            .ok_or_else(|| invalid_action("unknown part"))?;
        let dirs = self
            .dirs(part_name)
            .expect("dirs constructed for every part");
        match step {
            Step::Build => {
                let organize_map: BTreeMap<String, String> = part.organize_files.clone();
                let mut install_dir_map: BTreeMap<String, PathBuf> = dirs.part_install_dirs.clone();
                install_dir_map.insert("build".to_string(), dirs.part_build_dir.clone());
                install_dir_map.insert("overlay".to_string(), self.backend.overlay_mount_dir()?);
                if !organize_map.is_empty() {
                    crate::organize::organize_files(
                        part_name,
                        &organize_map,
                        &install_dir_map,
                        update,
                        &part.default_partition,
                        self.partitions_enabled,
                    )?;
                }
                Ok((BTreeMap::new(), None))
            }
            Step::Stage => Ok((
                self.migrate_stage(part, dirs)?,
                Some(self.migrate_backstage(part, dirs)?),
            )),
            Step::Prime => Ok((self.migrate_prime(part, dirs)?, None)),
            _ => Err(invalid_action("invalid default step")),
        }
    }

    /// Execute one overlay or sliced-build body inside an existing chroot.
    pub fn run_chroot_body(
        &self,
        part_name: &str,
        step: Step,
        step_info: &pyo3::Py<pyo3::PyAny>,
    ) -> Result<ChrootResult, ExecutionError> {
        let _part = self
            .part(part_name)
            .ok_or_else(|| invalid_action("unknown part"))?;
        let dirs = self
            .dirs(part_name)
            .expect("dirs constructed for every part");
        match step {
            Step::Overlay => {
                match self.backend.get_scriptlet(part_name, Step::Overlay)? {
                    Some(scriptlet) => self.backend.run_chroot_scriptlet(
                        step_info,
                        &scriptlet,
                        "override-overlay",
                        Path::new("/"),
                    )?,
                    None => {
                        let commands = self.backend.get_overlay_chroot_commands(part_name)?;
                        if !commands.is_empty() {
                            self.backend.run_chroot_scriptlet(
                                step_info,
                                &commands.join("\n"),
                                "overlay",
                                Path::new("/"),
                            )?;
                        }
                    }
                }
                Ok((BTreeMap::new(), None))
            }
            Step::Build => {
                match self.backend.get_scriptlet(part_name, Step::Build)? {
                    Some(scriptlet) => self.backend.run_chroot_scriptlet(
                        step_info,
                        &scriptlet,
                        "override-build",
                        &dirs.part_build_dir,
                    )?,
                    None => self.backend.run_chroot_scriptlet(
                        step_info,
                        "craftctl default",
                        "build",
                        &dirs.part_build_dir,
                    )?,
                }
                Ok((BTreeMap::new(), None))
            }
            _ => Err(invalid_action("invalid chroot step")),
        }
    }

    fn run_chroot(
        &self,
        part: &PartExecutionData,
        step_info: &pyo3::Py<pyo3::PyAny>,
        step: Step,
    ) -> Result<ChrootResult, ExecutionError> {
        let operation = crate::execution_bridge::RustChrootOperation::from_executor(
            self, &part.name, step, step_info,
        );
        let operation = Python::attach(|py| Py::new(py, operation).map(|value| value.into_any()))?;
        if step == Step::Build && !spec_list(&part.properties, &["build-slices"]).is_empty() {
            let result = self.backend.run_build_slices_step(&part.name, &operation)?;
            return Ok(crate::execution_bridge::step_contents_from_py(&result)?);
        }
        let context = self.backend.enter_chroot_mount(&part.name)?;
        let result = (|| self.backend.run_chroot_step(&context, &operation))();
        let exit_result = self.backend.exit_mount(&context);
        let result = result?;
        exit_result?;
        Ok(crate::execution_bridge::step_contents_from_py(&result)?)
    }

    fn run_overlay(
        &self,
        part: &PartExecutionData,
        dirs: &PartDirs,
        step_info: &pyo3::Py<pyo3::PyAny>,
    ) -> Result<StepStateData, ExecutionError> {
        self.make_dirs(part, dirs)?;
        self.backend.fetch_overlay_packages(&part.name)?;
        if part.has_overlay {
            self.backend.install_overlay_packages(&part.name)?;
        }
        let migrated = if part.has_overlay {
            let use_chroot = Python::attach(|py| self.backend.backend_object(py).is_some())
                && (self.backend.plugin_uses_overlay(&part.name)?
                    || part
                        .properties
                        .get("override-overlay")
                        .and_then(serde_json::Value::as_str)
                        .is_some_and(|script| !script.is_empty()));
            if use_chroot {
                self.run_chroot(part, step_info, Step::Overlay)?;
                self.migrate_overlay(part, dirs)?
            } else {
                let mount = self.backend.enter_layer_mount(&part.name)?;
                let result = (|| {
                    match self.backend.get_scriptlet(&part.name, Step::Overlay)? {
                        Some(scriptlet) => self.backend.run_scriptlet(
                            step_info,
                            &scriptlet,
                            "overlay-script",
                            &dirs.part_layer_dirs[&part.default_partition],
                        )?,
                        None => {
                            let commands = self.backend.get_overlay_chroot_commands(&part.name)?;
                            if !commands.is_empty() {
                                self.backend.run_scriptlet(
                                    step_info,
                                    &commands.join("\n"),
                                    "overlay",
                                    &dirs.part_layer_dirs[&part.default_partition],
                                )?;
                            }
                        }
                    }
                    Ok::<(), ExecutionError>(())
                })();
                let exit_result = self.backend.exit_mount(&mount);
                result?;
                exit_result?;
                self.migrate_overlay(part, dirs)?
            }
        } else {
            BTreeMap::new()
        };
        let hash = self.overlay_hash_for(&part.name);
        let digest = (0..hash.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&hash[index..index + 2], 16).unwrap_or(0))
            .collect::<Vec<_>>();
        crate::sequencer::save_layer_hash(&part.name, &dirs.part_state_dir, &digest)
            .map_err(io_err)?;
        let (files, directories) = migrated
            .get(&part.default_partition)
            .cloned()
            .unwrap_or_default();
        let mut base = self.base_state(part, None)?;
        base.files = files.into_iter().collect();
        base.directories = directories.into_iter().collect();
        base.partitions_contents =
            non_default_contents(&migrated, &part.partitions, &part.default_partition);
        Ok(StepStateData::Overlay(crate::states::OverlayState { base }))
    }

    fn migrate_overlay(
        &self,
        part: &PartExecutionData,
        dirs: &PartDirs,
    ) -> Result<BTreeMap<String, (BTreeSet<String>, BTreeSet<String>)>, ExecutionError> {
        let fileset = part_fileset(part, "overlay")?;
        for (partition, layer_dir) in &dirs.part_layer_dirs {
            let (files, directories) = crate::filesets::migratable_filesets(
                &fileset,
                layer_dir,
                &part.default_partition,
                partition,
            )
            .map_err(|message| PartsError::Fileset {
                name: "overlay".to_string(),
                message,
            })?;
            apply_file_filter(&files, &directories, layer_dir)?;
        }
        Ok(BTreeMap::new())
    }

    fn overlay_hash_for(&self, part_name: &str) -> String {
        let mut previous = self.base_layer_hash.clone();
        for part in &self.parts {
            previous = Some(crate::sequencer::compute_layer_hash(
                &overlay_params(part),
                previous.as_deref(),
            ));
            if part.name == part_name {
                break;
            }
        }
        previous
            .unwrap_or_default()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    fn run_build(
        &self,
        part: &PartExecutionData,
        dirs: &PartDirs,
        update: bool,
        step_info: &pyo3::Py<pyo3::PyAny>,
    ) -> Result<(), ExecutionError> {
        self.backend.set_build_update(update)?;
        self.make_dirs(part, dirs)?;
        self.backend.unpack_stage_packages(&part.name)?;
        self.backend.unpack_stage_snaps(&part.name)?;

        if !update && !self.backend.get_out_of_source_build(&part.name)? {
            // copy source tree to build dir (mirrors copytree symlinks=True)
            remove_entry(&dirs.part_build_dir)?;
            copy_tree_symlinks(&dirs.part_src_dir, &dirs.part_build_dir)?;
        }

        let needs_overlay = part.organizes_to_overlay || self.overlay_viewers.contains(&part.name);
        let mount = if needs_overlay {
            Some(self.backend.enter_layer_mount(&part.name)?)
        } else {
            None
        };
        let execution_result = (|| {
            let chroot_build = !spec_list(&part.properties, &["build-slices"]).is_empty()
                && Python::attach(|py| self.backend.backend_object(py).is_some());
            if chroot_build {
                self.run_chroot(part, step_info, Step::Build)?;
            } else {
                match self.backend.get_scriptlet(&part.name, Step::Build)? {
                    Some(scriptlet) => self.backend.run_scriptlet(
                        step_info,
                        &scriptlet,
                        "override-build",
                        &dirs.part_build_dir,
                    )?,
                    None => {
                        let commands = self.backend.get_build_commands(&part.name)?;
                        self.backend.run_scriptlet(
                            step_info,
                            &commands.join("\n"),
                            "build",
                            &part.part_build_subdir,
                        )?;
                    }
                }
            }

            self.backend.run_step_callback(step_info)?;
            let organize_map: BTreeMap<String, String> = part.organize_files.clone();
            let mut install_dir_map: BTreeMap<String, PathBuf> = dirs.part_install_dirs.clone();
            install_dir_map.insert("build".to_string(), dirs.part_build_dir.clone());
            install_dir_map.insert("overlay".to_string(), self.backend.overlay_mount_dir()?);
            if !organize_map.is_empty() {
                crate::organize::organize_files(
                    &part.name,
                    &organize_map,
                    &install_dir_map,
                    update,
                    &part.default_partition,
                    self.partitions_enabled,
                )?;
            }
            Ok::<(), ExecutionError>(())
        })();
        if let Some(mount) = mount {
            let exit_result = self.backend.exit_mount(&mount);
            execution_result?;
            exit_result?;
        } else {
            execution_result?;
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
        assets.insert(
            "build-slices".to_string(),
            serde_json::json!(spec_list(&part.properties, &["build-slices"])),
        );
        assets.insert(
            "uname".to_string(),
            serde_json::json!(self.backend.get_system_info()?),
        );
        let mut installed_packages = self.backend.get_installed_packages()?;
        installed_packages.sort();
        assets.insert(
            "installed-packages".to_string(),
            serde_json::json!(installed_packages),
        );
        let mut installed_snaps = self.backend.get_installed_snaps()?;
        installed_snaps.sort();
        assets.insert(
            "installed-snaps".to_string(),
            serde_json::json!(installed_snaps),
        );
        let mut base = self.base_state(part, None)?;
        base.part_properties = self.build_part_properties(part);
        let state = StepStateData::Build(crate::states::BuildState {
            base,
            assets,
            overlay_hash: Some(self.overlay_hash()),
        });
        let state_file = dirs.part_state_dir.join(Step::Build.state_file_name());
        if update && state_file.exists() {
            Ok(())
        } else {
            write_state(dirs, &state)
        }
    }

    fn run_stage(
        &self,
        part: &PartExecutionData,
        dirs: &PartDirs,
        step_info: &pyo3::Py<pyo3::PyAny>,
    ) -> Result<(), ExecutionError> {
        self.make_dirs(part, dirs)?;
        self.migrate_overlay_files_to_stage(part, dirs)?;
        let (migrated, backstage) = match self.backend.get_scriptlet(&part.name, Step::Stage)? {
            Some(scriptlet) => {
                self.backend.run_scriptlet(
                    step_info,
                    &scriptlet,
                    "override-stage",
                    &dirs.stage_dirs[&part.default_partition],
                )?;
                if let Some((migrated, backstage)) =
                    self.backend.consume_default_step(&part.name, Step::Stage)?
                {
                    (migrated, backstage.unwrap_or_default())
                } else {
                    (BTreeMap::new(), (BTreeSet::new(), BTreeSet::new()))
                }
            }
            None => {
                let migrated = self.migrate_stage(part, dirs)?;
                let backstage = self.migrate_backstage(part, dirs)?;
                (migrated, backstage)
            }
        };
        self.write_stage_state(part, dirs, &migrated, backstage)
    }

    fn run_prime(
        &self,
        part: &PartExecutionData,
        dirs: &PartDirs,
        step_info: &pyo3::Py<pyo3::PyAny>,
    ) -> Result<(), ExecutionError> {
        self.make_dirs(part, dirs)?;
        self.migrate_overlay_files_to_prime(part, dirs)?;
        let migrated = match self.backend.get_scriptlet(&part.name, Step::Prime)? {
            Some(scriptlet) => {
                self.backend.run_scriptlet(
                    step_info,
                    &scriptlet,
                    "override-prime",
                    &dirs.prime_dirs[&part.default_partition],
                )?;
                if let Some((migrated, _)) =
                    self.backend.consume_default_step(&part.name, Step::Prime)?
                {
                    migrated
                } else {
                    BTreeMap::new()
                }
            }
            None => self.migrate_prime(part, dirs)?,
        };
        self.write_prime_state(part, dirs, &migrated)
    }

    fn migrate_overlay_files_to_stage(
        &self,
        part: &PartExecutionData,
        dirs: &PartDirs,
    ) -> Result<(), ExecutionError> {
        if !part.has_overlay && !part.organizes_to_overlay {
            return Ok(());
        }
        let overlay_parts: Vec<&PartExecutionData> = self
            .parts
            .iter()
            .filter(|candidate| candidate.has_overlay || candidate.organizes_to_overlay)
            .collect();
        let mut consolidated: BTreeMap<String, (BTreeSet<String>, BTreeSet<String>)> =
            BTreeMap::new();
        for partition in dirs.part_layer_dirs.keys() {
            let state_path = dirs.overlay_dirs[partition].join("stage_overlay");
            if state_path.exists() {
                continue;
            }
            let filesystem_mount = self.backend.default_filesystem_mount()?;
            let mut squasher = crate::migration::Squasher::new(
                partition,
                Some(&part.default_partition),
                Some(filesystem_mount),
            );
            for overlay_part in overlay_parts.iter().rev() {
                let overlay_dirs = &self.dirs[&overlay_part.name];
                squasher.migrate(
                    &overlay_dirs.part_layer_dirs[partition],
                    &overlay_dirs.stage_dirs,
                )?;
            }
            for (destination, migrated) in squasher.migrated_files {
                consolidated
                    .entry(destination)
                    .or_default()
                    .0
                    .extend(migrated.into_values());
            }
            for (destination, migrated) in squasher.migrated_directories {
                consolidated
                    .entry(destination)
                    .or_default()
                    .1
                    .extend(migrated.into_values());
            }
        }
        for (partition, (files, directories)) in consolidated {
            let state_path = dirs.overlay_dirs[&partition].join("stage_overlay");
            if state_path.exists() {
                continue;
            }
            let state = StepStateData::Stage(crate::states::StageState {
                base: MigrationState {
                    partition: Some(partition.clone()),
                    files: files.into_iter().collect(),
                    directories: directories.into_iter().collect(),
                    ..Default::default()
                },
                backstage_files: vec![],
                backstage_directories: vec![],
                overlay_hash: None,
            });
            write_state_file(&state_path, &state)?;
        }
        Ok(())
    }

    fn migrate_overlay_files_to_prime(
        &self,
        part: &PartExecutionData,
        dirs: &PartDirs,
    ) -> Result<(), ExecutionError> {
        if !part.has_overlay && !part.organizes_to_overlay {
            return Ok(());
        }
        for (partition, stage_dir) in &dirs.stage_dirs {
            let stage_state_path = dirs.overlay_dirs[partition].join("stage_overlay");
            let prime_state_path = dirs.overlay_dirs[partition].join("prime_overlay");
            if !stage_state_path.is_file() || prime_state_path.exists() {
                continue;
            }
            let yaml = fs::read_to_string(stage_state_path).map_err(io_err)?;
            let Some(StepStateData::Stage(stage_state)) =
                crate::state_manager::parse_state(Step::Stage, &yaml)?
            else {
                continue;
            };
            let files: BTreeSet<String> = stage_state.base.files.into_iter().collect();
            let directories: BTreeSet<String> = stage_state.base.directories.into_iter().collect();
            let (mut migrated_files, migrated_directories) = crate::migration::migrate_files(
                &files,
                &directories,
                stage_dir,
                &dirs.prime_dirs[partition],
                false,
                false,
                true,
                None,
                &part.permissions,
            )?;
            let prime_dir = &dirs.prime_dirs[partition];
            if partition == &part.default_partition {
                let base_dir = self.backend.base_layer_dir()?;
                let whiteouts = crate::migration::filter_dangling_whiteouts(
                    &mut migrated_files,
                    &migrated_directories,
                    base_dir.as_deref(),
                );
                for whiteout in whiteouts {
                    let path = prime_dir.join(whiteout);
                    if path.exists() {
                        fs::remove_file(path).map_err(io_err)?;
                    }
                }
            } else {
                let whiteouts = crate::migration::filter_all_whiteouts(&mut migrated_files);
                for whiteout in whiteouts {
                    let path = prime_dir.join(whiteout);
                    if path.exists() {
                        fs::remove_file(path).map_err(io_err)?;
                    }
                }
            }
            let state = StepStateData::Stage(crate::states::StageState {
                base: MigrationState {
                    partition: Some(partition.clone()),
                    files: migrated_files.into_iter().collect(),
                    directories: migrated_directories.into_iter().collect(),
                    ..Default::default()
                },
                backstage_files: vec![],
                backstage_directories: vec![],
                overlay_hash: None,
            });
            write_state_file(&prime_state_path, &state)?;
        }
        Ok(())
    }

    fn migrate_stage(
        &self,
        part: &PartExecutionData,
        dirs: &PartDirs,
    ) -> Result<BTreeMap<String, (BTreeSet<String>, BTreeSet<String>)>, ExecutionError> {
        let fileset = part_fileset(part, "stage")?;
        let mut migrated = BTreeMap::new();
        for (partition, install_dir) in &dirs.part_install_dirs {
            let (files, directories) = crate::filesets::migratable_filesets(
                &fileset,
                install_dir,
                &part.default_partition,
                partition,
            )
            .map_err(|message| PartsError::Fileset {
                name: "stage".to_string(),
                message,
            })?;
            let contents = crate::migration::migrate_files(
                &files,
                &directories,
                install_dir,
                &dirs.stage_dirs[partition],
                false,
                false,
                false,
                None,
                &[],
            )?;
            for file in &contents.0 {
                self.backend
                    .fix_pkg_config(&part.name, &dirs.stage_dirs[partition].join(file))?;
            }
            migrated.insert(partition.clone(), contents);
        }
        Ok(migrated)
    }

    fn migrate_backstage(
        &self,
        part: &PartExecutionData,
        dirs: &PartDirs,
    ) -> Result<(BTreeSet<String>, BTreeSet<String>), ExecutionError> {
        let fileset =
            crate::filesets::Fileset::new(&["*"], "backstage", &part.default_partition, true)?;
        let (files, directories) = crate::filesets::migratable_filesets(
            &fileset,
            &dirs.part_export_dir,
            &part.default_partition,
            &part.default_partition,
        )
        .map_err(|message| PartsError::Fileset {
            name: "backstage".to_string(),
            message,
        })?;
        crate::migration::migrate_files(
            &files,
            &directories,
            &dirs.part_export_dir,
            &dirs.backstage_dir,
            false,
            false,
            false,
            None,
            &[],
        )
        .map_err(Into::into)
    }

    fn migrate_prime(
        &self,
        part: &PartExecutionData,
        dirs: &PartDirs,
    ) -> Result<BTreeMap<String, (BTreeSet<String>, BTreeSet<String>)>, ExecutionError> {
        let mut fileset = part_fileset(part, "prime")?;
        let wildcard = crate::filesets::normalize_entry("*", &part.default_partition, false, true);
        if fileset.entries() == [wildcard] || fileset.includes().is_empty() {
            fileset
                .combine(&part_fileset(part, "stage")?)
                .map_err(|error| PartsError::Fileset {
                    name: "prime".to_string(),
                    message: error.to_string(),
                })?;
        }
        let mut migrated = BTreeMap::new();
        for (partition, install_dir) in &dirs.part_install_dirs {
            let (files, directories) = crate::filesets::migratable_filesets(
                &fileset,
                install_dir,
                &part.default_partition,
                partition,
            )
            .map_err(|message| PartsError::Fileset {
                name: "prime".to_string(),
                message,
            })?;
            let contents = crate::migration::migrate_files(
                &files,
                &directories,
                &dirs.stage_dirs[partition],
                &dirs.prime_dirs[partition],
                false,
                false,
                false,
                None,
                &[],
            )?;
            migrated.insert(partition.clone(), contents);
        }
        for (partition, contents) in &migrated {
            let prime_dir = &dirs.prime_dirs[partition];
            for relative in contents.0.union(&contents.1) {
                self.backend.apply_permissions(
                    &prime_dir.join(relative),
                    Path::new(relative),
                    &part.permissions,
                )?;
            }
        }
        Ok(migrated)
    }

    fn write_stage_state(
        &self,
        part: &PartExecutionData,
        dirs: &PartDirs,
        migrated: &BTreeMap<String, (BTreeSet<String>, BTreeSet<String>)>,
        backstage: (BTreeSet<String>, BTreeSet<String>),
    ) -> Result<(), ExecutionError> {
        let (files, directories) = migrated
            .get(&part.default_partition)
            .cloned()
            .unwrap_or_default();
        let mut base = self.base_state(part, Some(part.default_partition.clone()))?;
        base.files = files.into_iter().collect();
        base.directories = directories.into_iter().collect();
        base.partitions_contents =
            non_default_contents(migrated, &part.partitions, &part.default_partition);
        let state = StepStateData::Stage(crate::states::StageState {
            base,
            backstage_files: backstage.0.into_iter().collect(),
            backstage_directories: backstage.1.into_iter().collect(),
            overlay_hash: Some(self.overlay_hash()),
        });
        write_state(dirs, &state)
    }

    fn write_prime_state(
        &self,
        part: &PartExecutionData,
        dirs: &PartDirs,
        migrated: &BTreeMap<String, (BTreeSet<String>, BTreeSet<String>)>,
    ) -> Result<(), ExecutionError> {
        let (files, directories) = migrated
            .get(&part.default_partition)
            .cloned()
            .unwrap_or_default();
        let primed_stage_packages = self.primed_stage_packages(part, dirs, &files)?;
        let mut base = self.base_state(part, Some(part.default_partition.clone()))?;
        base.files = files.into_iter().collect();
        base.directories = directories.into_iter().collect();
        base.partitions_contents =
            non_default_contents(migrated, &part.partitions, &part.default_partition);
        let state = StepStateData::Prime(crate::states::PrimeState {
            base,
            dependency_paths: vec![],
            primed_stage_packages: primed_stage_packages.into_iter().collect(),
        });
        write_state(dirs, &state)
    }

    fn primed_stage_packages(
        &self,
        part: &PartExecutionData,
        dirs: &PartDirs,
        files: &BTreeSet<String>,
    ) -> Result<BTreeSet<String>, ExecutionError> {
        let mut packages = BTreeSet::new();
        if !self.track_stage_packages
            || !self.backend.is_deb_based()?
            || spec_list(&part.properties, &["stage-packages"]).is_empty()
        {
            return Ok(packages);
        }
        for file in files {
            for prime_dir in dirs.prime_dirs.values() {
                let path = prime_dir.join(file);
                if path.exists()
                    && let Some(package) = self.backend.read_origin_stage_package(&path)?
                {
                    packages.insert(package);
                }
            }
        }
        Ok(packages)
    }
}

fn compute_overlay_viewers(parts: &[PartExecutionData]) -> std::collections::HashSet<String> {
    let nodes: Vec<crate::planner_helpers::PartNode> = parts
        .iter()
        .map(|part| crate::planner_helpers::PartNode {
            name: part.name.clone(),
            dependencies: spec_list(&part.properties, &["after"]),
            organizes_to_overlay: part.organizes_to_overlay,
            has_overlay: part.has_overlay,
            build_slices: vec![],
        })
        .collect();
    let mut viewers = std::collections::HashSet::new();
    for part in parts {
        let current: Vec<String> = viewers.iter().cloned().collect();
        if crate::planner_helpers::has_overlay_visibility(
            &crate::planner_helpers::PartNode {
                name: part.name.clone(),
                dependencies: spec_list(&part.properties, &["after"]),
                organizes_to_overlay: part.organizes_to_overlay,
                has_overlay: part.has_overlay,
                build_slices: vec![],
            },
            &nodes,
            Some(&current),
        ) || part.has_overlay
        {
            viewers.insert(part.name.clone());
        }
    }
    viewers
}

fn partition_dirs(work_dir: &Path, partitions: &[String], step: &str) -> Vec<PathBuf> {
    let default_partition = partitions.first().map(String::as_str).unwrap_or("default");
    partitions
        .iter()
        .map(|partition| {
            if partition == default_partition {
                work_dir.join(step)
            } else {
                work_dir.join("partitions").join(partition).join(step)
            }
        })
        .collect()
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

fn part_fileset(
    part: &PartExecutionData,
    name: &str,
) -> Result<crate::filesets::Fileset, ExecutionError> {
    let keys: &[&str] = match name {
        "stage" => &["stage", "stage-files"],
        "overlay" => &["overlay"],
        "prime" => &["prime", "prime-files"],
        _ => return Err(invalid_action("unknown migration fileset")),
    };
    let entries = spec_list(&part.properties, keys);
    let entries: Vec<&str> = entries.iter().map(String::as_str).collect();
    Ok(crate::filesets::Fileset::new(
        &entries,
        name,
        &part.default_partition,
        true,
    )?)
}

fn apply_file_filter(
    files: &BTreeSet<String>,
    directories: &BTreeSet<String>,
    destination: &Path,
) -> Result<(), ExecutionError> {
    for entry in walkdir::WalkDir::new(destination)
        .min_depth(1)
        .contents_first(true)
        .follow_links(false)
    {
        let entry = entry.map_err(|error| PartsError::CopyIo {
            message: error.to_string(),
        })?;
        let relative = entry
            .path()
            .strip_prefix(destination)
            .map_err(|error| PartsError::CopyIo {
                message: error.to_string(),
            })?
            .to_string_lossy()
            .into_owned();
        if entry.file_type().is_dir() && !entry.path().is_symlink() {
            let prefix = format!("{relative}/");
            let needed = directories.contains(&relative)
                || files.iter().any(|file| file.starts_with(&prefix))
                || directories
                    .iter()
                    .any(|directory| directory.starts_with(&prefix));
            if !needed {
                fs::remove_dir_all(entry.path()).map_err(io_err)?;
            }
        } else if !files.contains(&relative)
            && !crate::migration::is_whiteout_file(entry.path())
            && !crate::migration::is_oci_whiteout_file(entry.path())
        {
            fs::remove_file(entry.path()).map_err(io_err)?;
        }
    }
    Ok(())
}

fn non_default_contents(
    migrated: &BTreeMap<String, (BTreeSet<String>, BTreeSet<String>)>,
    partitions: &[String],
    default_partition: &str,
) -> Vec<(String, MigrationContents)> {
    partitions
        .iter()
        .filter(|partition| partition.as_str() != default_partition)
        .map(|partition| {
            let (files, directories) = migrated.get(partition).cloned().unwrap_or_default();
            (
                partition.clone(),
                MigrationContents {
                    files: files.into_iter().collect(),
                    directories: directories.into_iter().collect(),
                },
            )
        })
        .collect()
}

fn properties_to_values(
    properties: &BTreeMap<String, serde_json::Value>,
) -> Vec<(String, crate::yaml_emitter::Value)> {
    properties
        .iter()
        .map(|(key, value)| (key.clone(), json_to_value(value)))
        .collect()
}

fn overlay_params(part: &PartExecutionData) -> crate::sequencer::OverlayParams {
    let string_value = |key: &str| match part.properties.get(key) {
        Some(serde_json::Value::String(value)) => Some(value.clone()),
        _ => None,
    };
    crate::sequencer::OverlayParams {
        overlay_packages: spec_list(&part.properties, &["overlay-packages"]),
        overlay_recommended_packages: spec_list(
            &part.properties,
            &["overlay-recommended-packages"],
        ),
        overlay_files: spec_list(&part.properties, &["overlay"]),
        overlay_script: string_value("overlay-script"),
        override_overlay: string_value("override-overlay"),
    }
}

fn json_to_value(json: &serde_json::Value) -> crate::yaml_emitter::Value {
    match json {
        serde_json::Value::Null => crate::yaml_emitter::Value::Null,
        serde_json::Value::Bool(value) => crate::yaml_emitter::Value::Bool(*value),
        serde_json::Value::Number(number) => {
            if let Some(value) = number.as_i64() {
                crate::yaml_emitter::Value::Int(value)
            } else {
                crate::yaml_emitter::Value::Float(number.as_f64().unwrap_or(0.0))
            }
        }
        serde_json::Value::String(value) => crate::yaml_emitter::Value::Str(value.clone()),
        serde_json::Value::Array(items) => {
            crate::yaml_emitter::Value::Seq(items.iter().map(json_to_value).collect())
        }
        serde_json::Value::Object(map) => crate::yaml_emitter::Value::Map(
            map.iter()
                .map(|(key, value)| (key.clone(), json_to_value(value)))
                .collect(),
        ),
    }
}

fn invalid_action(message: &str) -> ExecutionError {
    PartsError::InvalidAction {
        message: message.to_string(),
    }
    .into()
}

fn bump_state_file(state_file: &Path) -> Result<(), ExecutionError> {
    let file = fs::OpenOptions::new()
        .write(true)
        .open(state_file)
        .map_err(io_err)?;
    file.set_modified(std::time::SystemTime::now())
        .map_err(io_err)
}

/// copytree(symlinks=True): replicate symlinks, copy files with
/// file_utils.copy semantics.
fn copy_tree_symlinks(src: &Path, dst: &Path) -> Result<(), ExecutionError> {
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
            std::os::unix::fs::symlink(target, &to).map_err(io_err)?;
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

fn remove_state_file(path: &Path) -> Result<(), ExecutionError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(io_err(error)),
    }
}

fn io_err(err: std::io::Error) -> ExecutionError {
    PartsError::CopyIo {
        message: format!("{err}"),
    }
    .into()
}

// ---------------------------------------------------------------------------
// State writing
// ---------------------------------------------------------------------------

static LAST_STATE_WRITE: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
const STATE_WRITE_INTERVAL: std::time::Duration = std::time::Duration::from_millis(20);

fn write_state(dirs: &PartDirs, state: &StepStateData) -> Result<(), ExecutionError> {
    let state_file = dirs.part_state_dir.join(state.step().state_file_name());
    write_state_file(&state_file, state)
}

fn write_state_file(state_file: &Path, state: &StepStateData) -> Result<(), ExecutionError> {
    write_text_file(state_file, &state.to_yaml())
}

fn write_slices_state(state_file: &Path, slices: &[String]) -> Result<(), ExecutionError> {
    let yaml = if slices.is_empty() {
        "slices: !!set {}\n".to_string()
    } else {
        format!(
            "slices: !!set\n{}\n",
            slices
                .iter()
                .map(|slice| format!("  {slice}: null"))
                .collect::<Vec<_>>()
                .join("\n")
        )
    };
    write_text_file(state_file, &yaml)
}

fn write_text_file(state_file: &Path, text: &str) -> Result<(), ExecutionError> {
    let mut last_write = LAST_STATE_WRITE
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if let Some(previous) = *last_write {
        let elapsed = previous.elapsed();
        if elapsed < STATE_WRITE_INTERVAL {
            std::thread::sleep(STATE_WRITE_INTERVAL - elapsed);
        }
    }
    if let Some(parent) = state_file.parent() {
        fs::create_dir_all(parent).map_err(io_err)?;
    }
    fs::write(state_file, text).map_err(io_err)?;
    *last_write = Some(std::time::Instant::now());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::NullBackend;
    use std::time::SystemTime;

    fn state_options() -> crate::project_vars::ProjectOptions {
        crate::project_vars::ProjectOptions {
            application_name: "test".to_string(),
            arch_triplet: "x86_64-linux-gnu".to_string(),
            target_arch: "amd64".to_string(),
            project_vars_part_name: None,
            project_vars: crate::project_vars::ProjectVarInfo::from_marshaled(&serde_json::json!({
                "version": {"part_name": "p1", "value": "1.0", "updated": false}
            }))
            .unwrap(),
        }
    }

    fn state_backend() -> NullBackend {
        NullBackend {
            project_options: state_options(),
            source_details: Some(
                [
                    ("commit".to_string(), Some("abc".to_string())),
                    ("previous".to_string(), None),
                ]
                .into_iter()
                .collect(),
            ),
            stage_packages: Some(vec!["pkg-a".to_string()]),
            stage_snaps: Some(vec!["snap-a".to_string()]),
            build_packages: vec!["build-a".to_string()],
            build_snaps: vec!["build-snap-a".to_string()],
            installed_packages: vec!["z-package".to_string(), "a-package".to_string()],
            installed_snaps: vec!["z-snap".to_string(), "a-snap".to_string()],
            system_info: Some("test-system".to_string()),
            primed_stage_package: Some("pkg-a==1".to_string()),
        }
    }

    fn state_execution_data(name: &str, build_slice: &str) -> PartExecutionData {
        PartExecutionData {
            name: name.to_string(),
            properties: [
                ("plugin".to_string(), serde_json::json!("nil")),
                ("build-slices".to_string(), serde_json::json!([build_slice])),
                ("stage-packages".to_string(), serde_json::json!(["pkg-a"])),
                ("stage".to_string(), serde_json::json!(["*"])),
                ("prime".to_string(), serde_json::json!(["*"])),
                ("overlay".to_string(), serde_json::json!(["*"])),
                ("overlay-script".to_string(), serde_json::json!("ls")),
            ]
            .into_iter()
            .collect(),
            stage_files: vec!["*".to_string()],
            partitions: vec!["default".to_string(), "other".to_string()],
            default_partition: "default".to_string(),
            part_src_subdir: Default::default(),
            part_build_subdir: Default::default(),
            organize_files: Default::default(),
            permissions: vec![],
            has_overlay: true,
            organizes_to_overlay: false,
        }
    }

    fn completed_executor<'a>(backend: &'a NullBackend) -> (tempfile::TempDir, Executor<'a>) {
        let tmp = tempfile::tempdir().unwrap();
        let executor = Executor::new(
            backend,
            vec![
                state_execution_data("p1", "base-files_base"),
                state_execution_data("p2", "bash_bins"),
            ],
            tmp.path(),
            Some(b"base".to_vec()),
            true,
            false,
        );
        let dirs = executor.dirs("p1").unwrap();
        fs::create_dir_all(dirs.part_install_dirs["default"].join("empty")).unwrap();
        fs::write(dirs.part_install_dirs["default"].join("app"), b"app").unwrap();
        fs::create_dir_all(dirs.part_install_dirs["other"].join("other-empty")).unwrap();
        fs::write(dirs.part_install_dirs["other"].join("other.so"), b"other").unwrap();
        fs::create_dir_all(dirs.part_export_dir.join("backdir")).unwrap();
        fs::write(dirs.part_export_dir.join("back"), b"back").unwrap();
        executor
            .execute(&[
                Action::new("p1", Step::Pull),
                Action::new("p1", Step::Build),
                Action::new("p1", Step::Stage),
                Action::new("p1", Step::Prime),
            ])
            .unwrap();
        (tmp, executor)
    }

    fn read_state(executor: &Executor, step: Step) -> StepStateData {
        let path = executor
            .dirs("p1")
            .unwrap()
            .part_state_dir
            .join(step.state_file_name());
        let yaml = fs::read_to_string(path).unwrap();
        assert!(!yaml.is_empty());
        crate::state_manager::parse_state(step, &yaml)
            .unwrap()
            .expect("executor writes a populated state")
    }

    fn string_list(items: &[&str]) -> crate::yaml_emitter::Value {
        crate::yaml_emitter::Value::Seq(
            items
                .iter()
                .map(|item| crate::yaml_emitter::Value::Str(item.to_string()))
                .collect(),
        )
    }

    fn raw_properties(build_slice: &str) -> Vec<(String, crate::yaml_emitter::Value)> {
        vec![
            ("build-slices".to_string(), string_list(&[build_slice])),
            ("overlay".to_string(), string_list(&["*"])),
            (
                "overlay-script".to_string(),
                crate::yaml_emitter::Value::Str("ls".to_string()),
            ),
            (
                "plugin".to_string(),
                crate::yaml_emitter::Value::Str("nil".to_string()),
            ),
            ("prime".to_string(), string_list(&["*"])),
            ("stage".to_string(), string_list(&["*"])),
            ("stage-packages".to_string(), string_list(&["pkg-a"])),
        ]
    }

    fn expected_base(properties: Vec<(String, crate::yaml_emitter::Value)>) -> MigrationState {
        MigrationState {
            partition: None,
            files: vec![],
            directories: vec![],
            partitions_contents: vec![],
            part_properties: properties,
            project_options: state_options(),
        }
    }

    fn expected_overlay_hash() -> String {
        let params = crate::sequencer::OverlayParams {
            overlay_files: vec!["*".to_string()],
            overlay_script: Some("ls".to_string()),
            ..Default::default()
        };
        let first = crate::sequencer::compute_layer_hash(&params, Some(b"base"));
        let second = crate::sequencer::compute_layer_hash(&params, Some(&first));
        second.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    fn disk_state_specs(executor: &Executor) -> Vec<crate::state_manager::StateFileSpec> {
        [Step::Pull, Step::Build, Step::Stage, Step::Prime]
            .into_iter()
            .map(|step| {
                let path = executor
                    .dirs("p1")
                    .unwrap()
                    .part_state_dir
                    .join(step.state_file_name());
                (
                    "p1".to_string(),
                    step,
                    path.clone(),
                    path.metadata().unwrap().modified().unwrap(),
                    fs::read_to_string(path).unwrap(),
                )
            })
            .collect()
    }

    fn planner_part(name: &str) -> crate::sequencer::SequencerPart {
        let properties = [
            ("plugin".to_string(), serde_json::json!("nil")),
            (
                "build-slices".to_string(),
                serde_json::json!(["base-files_base", "bash_bins"]),
            ),
            ("stage".to_string(), serde_json::json!(["*"])),
            ("prime".to_string(), serde_json::json!(["*"])),
            ("stage-packages".to_string(), serde_json::json!(["pkg-a"])),
        ]
        .into_iter()
        .collect();
        crate::sequencer::SequencerPart {
            name: name.to_string(),
            organizes_to_overlay: false,
            has_overlay: false,
            overlay_params: Default::default(),
            part_state: crate::state_manager::PartStateInfo {
                name: name.to_string(),
                properties,
                plugin_properties: Default::default(),
                dependencies: vec![],
                organizes_to_overlay: false,
                has_overlay: false,
            },
        }
    }

    fn resume_from_disk(executor: &Executor) -> Vec<Action> {
        let mut sequencer = crate::sequencer::Sequencer::new(
            vec![planner_part("p1")],
            state_options(),
            &disk_state_specs(executor),
            Some(b"base".to_vec()),
            false,
            Box::new(|_| None),
        )
        .unwrap();
        sequencer
            .plan(Step::Prime, Some(&["p1".to_string()]), false)
            .unwrap()
    }

    fn execution_data(name: &str) -> PartExecutionData {
        PartExecutionData {
            name: name.to_string(),
            properties: Default::default(),
            stage_files: vec![],
            partitions: vec!["default".to_string()],
            default_partition: "default".to_string(),
            part_src_subdir: Default::default(),
            part_build_subdir: Default::default(),
            organize_files: Default::default(),
            permissions: vec![],
            has_overlay: false,
            organizes_to_overlay: false,
        }
    }

    #[test]
    fn pull_creates_source_dir_and_state_file() {
        let tmp = tempfile::tempdir().unwrap();
        let backend = NullBackend::default();
        let executor = Executor::new(
            &backend,
            vec![execution_data("p1")],
            tmp.path(),
            None,
            false,
            false,
        );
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
        let backend = NullBackend::default();
        let executor = Executor::new(
            &backend,
            vec![execution_data("p1")],
            tmp.path(),
            None,
            false,
            false,
        );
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
        let backend = NullBackend::default();
        let executor = Executor::new(
            &backend,
            vec![execution_data("p1")],
            tmp.path(),
            None,
            false,
            false,
        );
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
        let backend = NullBackend::default();
        let executor = Executor::new(
            &backend,
            vec![execution_data("p1")],
            tmp.path(),
            None,
            false,
            false,
        );
        let actions = vec![Action::new("p1", Step::Pull).with_type(ActionType::Skip)];
        executor.execute(&actions).unwrap();
        // No state file: the step didn't run.
        let dirs = executor.dirs("p1").unwrap();
        assert!(!dirs.part_state_dir.join("pull").is_file());
    }

    #[test]
    fn updates_missing_state_writes_complete_files() {
        let tmp = tempfile::tempdir().unwrap();
        let backend = NullBackend::default();
        let executor = Executor::new(
            &backend,
            vec![execution_data("p1")],
            tmp.path(),
            None,
            false,
            false,
        );

        let pull_update = Action::new("p1", Step::Pull).with_type(ActionType::Update);
        executor.execute(&[pull_update]).unwrap();
        let pull = read_state(&executor, Step::Pull);
        assert!(matches!(pull, StepStateData::Pull(_)));

        let build_update = Action::new("p1", Step::Build).with_type(ActionType::Update);
        executor.execute(&[build_update]).unwrap();
        let build = read_state(&executor, Step::Build);
        assert!(matches!(build, StepStateData::Build(_)));
    }

    #[test]
    fn writes_complete_states_and_resumes_from_disk() {
        let backend = state_backend();
        let (_tmp, executor) = completed_executor(&backend);

        let pull = read_state(&executor, Step::Pull);
        let expected_pull = StepStateData::Pull(crate::states::PullState {
            base: expected_base(raw_properties("base-files_base")),
            assets: serde_json::json!({
                "stage-packages": ["pkg-a"],
                "stage-snaps": ["snap-a"],
                "source-details": {"commit": "abc", "previous": null},
            })
            .as_object()
            .unwrap()
            .clone(),
            outdated_dirs: None,
            outdated_files: None,
        });
        assert_eq!(pull, expected_pull);

        let build = read_state(&executor, Step::Build);
        let mut build_properties = raw_properties("base-files_base");
        build_properties[0].1 = string_list(&["base-files_base", "bash_bins"]);
        let expected_build = StepStateData::Build(crate::states::BuildState {
            base: expected_base(build_properties),
            assets: serde_json::json!({
                "build-packages": ["build-a"],
                "build-snaps": ["build-snap-a"],
                "build-slices": ["base-files_base"],
                "uname": "test-system",
                "installed-packages": ["a-package", "z-package"],
                "installed-snaps": ["a-snap", "z-snap"],
            })
            .as_object()
            .unwrap()
            .clone(),
            overlay_hash: Some(expected_overlay_hash()),
        });
        assert_eq!(build, expected_build);

        let stage = read_state(&executor, Step::Stage);
        let mut stage_base = expected_base(raw_properties("base-files_base"));
        stage_base.partition = Some("default".to_string());
        stage_base.files = vec!["app".to_string()];
        stage_base.directories = vec!["empty".to_string()];
        stage_base.partitions_contents = vec![(
            "other".to_string(),
            MigrationContents {
                files: vec!["other.so".to_string()],
                directories: vec!["other-empty".to_string()],
            },
        )];
        let expected_stage = StepStateData::Stage(crate::states::StageState {
            base: stage_base.clone(),
            backstage_files: vec!["back".to_string()],
            backstage_directories: vec!["backdir".to_string()],
            overlay_hash: Some(expected_overlay_hash()),
        });
        assert_eq!(stage, expected_stage);

        let prime = read_state(&executor, Step::Prime);
        let expected_prime = StepStateData::Prime(crate::states::PrimeState {
            base: stage_base,
            dependency_paths: vec![],
            primed_stage_packages: vec!["pkg-a==1".to_string()],
        });
        assert_eq!(prime, expected_prime);

        let mtimes: Vec<SystemTime> = [Step::Pull, Step::Build, Step::Stage, Step::Prime]
            .into_iter()
            .map(|step| {
                executor
                    .dirs("p1")
                    .unwrap()
                    .part_state_dir
                    .join(step.state_file_name())
                    .metadata()
                    .unwrap()
                    .modified()
                    .unwrap()
            })
            .collect();
        assert!(mtimes[0] < mtimes[1]);
        assert!(mtimes[1] < mtimes[2]);
        assert!(mtimes[2] < mtimes[3]);

        let actions = resume_from_disk(&executor);
        assert_eq!(actions.len(), 4);
        for (action, step) in
            actions
                .iter()
                .zip([Step::Pull, Step::Build, Step::Stage, Step::Prime])
        {
            assert_eq!(action.step, step);
            assert_eq!(action.action_type, ActionType::Skip);
            assert_eq!(action.reason.as_deref(), Some("already ran"));
            assert_eq!(action.project_vars, state_options().project_vars);
        }
    }

    #[test]
    fn update_pull_preserves_state_and_replans_from_outdated_data() {
        let backend = state_backend();
        let (_tmp, executor) = completed_executor(&backend);
        let original = read_state(&executor, Step::Pull);
        let StepStateData::Pull(original) = original else {
            unreachable!()
        };
        let pull_path = executor.dirs("p1").unwrap().part_state_dir.join("pull");
        let previous_mtime = pull_path.metadata().unwrap().modified().unwrap();
        let mut update = Action::new("p1", Step::Pull).with_type(ActionType::Update);
        update.properties = ActionProperties {
            changed_files: Some(vec!["src/a".to_string()]),
            changed_dirs: Some(vec!["src".to_string()]),
        };

        executor.execute(&[update]).unwrap();

        let updated = read_state(&executor, Step::Pull);
        let expected = StepStateData::Pull(crate::states::PullState {
            base: original.base.clone(),
            assets: original.assets.clone(),
            outdated_dirs: Some(vec!["src".to_string()]),
            outdated_files: Some(vec!["src/a".to_string()]),
        });
        assert_eq!(updated, expected);
        assert!(pull_path.metadata().unwrap().modified().unwrap() > previous_mtime);

        let actions = resume_from_disk(&executor);
        assert_eq!(actions.len(), 4);
        let summary: Vec<(Step, ActionType, Option<String>)> = actions
            .iter()
            .map(|action| (action.step, action.action_type, action.reason.clone()))
            .collect();
        assert_eq!(
            summary,
            vec![
                (
                    Step::Pull,
                    ActionType::Skip,
                    Some("already ran".to_string())
                ),
                (
                    Step::Build,
                    ActionType::Update,
                    Some("'PULL' step changed".to_string()),
                ),
                (
                    Step::Stage,
                    ActionType::Rerun,
                    Some("'BUILD' step changed".to_string()),
                ),
                (Step::Prime, ActionType::Run, None),
            ]
        );
        assert_eq!(
            actions[1].properties.changed_files,
            Some(vec!["src/a".to_string()])
        );
        assert_eq!(
            actions[1].properties.changed_dirs,
            Some(vec!["src".to_string()])
        );
    }
}
