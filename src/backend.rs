//! The lifecycle execution backend trait.
//!
//! Mirrors the plan's `LifecycleBackend` contract: the single surface
//! through which the Rust executor calls Python plugin/source/callback
//! code. All operations that need live Python objects (plugin commands,
//! source pulls, package operations, callbacks) route through this trait.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use pyo3::prelude::*;

use crate::actions::ActionProperties;
use crate::lifecycle_error::ExecutionError;
use crate::steps::Step;

/// A callback invoked for each step's pre/post hooks and scriptlets.
pub enum StepOutcome {
    /// Continue normally.
    Continue,
}

/// The operations the executor needs from the host application.
///
/// Every method corresponds to a Python-side callback in the plan's
/// `LifecycleBackend` contract. Implementations may be Python objects
/// reached through the PyO3 bridge or test doubles.
pub trait LifecycleBackend {
    fn backend_object(&self, _py: Python<'_>) -> Option<pyo3::Py<pyo3::PyAny>> {
        None
    }

    // -- plugin and source queries (precomputed in the snapshot where
    //    possible; these are the ones needing live objects) --

    /// The part's build commands (plugin get_build_commands).
    fn get_build_commands(&self, part_name: &str) -> Result<Vec<String>, ExecutionError>;
    /// The part's pull commands (plugin get_pull_commands).
    fn get_pull_commands(&self, _part_name: &str) -> Result<Vec<String>, ExecutionError> {
        Ok(vec![])
    }
    /// The part's build environment (plugin get_build_environment).
    fn get_build_environment(
        &self,
        part_name: &str,
    ) -> Result<BTreeMap<String, String>, ExecutionError>;
    /// The part's build packages (plugin + spec, consolidated).
    fn get_build_packages(&self, part_name: &str) -> Result<Vec<String>, ExecutionError>;
    /// The part's build snaps.
    fn get_build_snaps(&self, part_name: &str) -> Result<Vec<String>, ExecutionError>;
    fn plugin_name(&self, _part_name: &str) -> Result<String, ExecutionError> {
        Ok(String::new())
    }
    fn get_out_of_source_build(&self, _part_name: &str) -> Result<bool, ExecutionError> {
        Ok(false)
    }
    fn part_src_subdir(&self, _part_name: &str) -> Result<PathBuf, ExecutionError> {
        Ok(PathBuf::new())
    }
    fn part_build_subdir(&self, _part_name: &str) -> Result<PathBuf, ExecutionError> {
        Ok(PathBuf::new())
    }
    fn part_run_dir(&self, _part_name: &str) -> Result<PathBuf, ExecutionError> {
        Ok(PathBuf::new())
    }
    fn plugin_uses_overlay(&self, _part_name: &str) -> Result<bool, ExecutionError> {
        Ok(false)
    }
    fn get_overlay_chroot_commands(&self, _part_name: &str) -> Result<Vec<String>, ExecutionError> {
        Ok(vec![])
    }
    fn get_extra_build_packages(&self) -> Result<Vec<String>, ExecutionError> {
        Ok(vec![])
    }
    fn get_extra_build_snaps(&self) -> Result<Vec<String>, ExecutionError> {
        Ok(vec![])
    }
    /// Additional plugin properties relevant to dirty checks.
    fn plugin_get_build_properties(&self, part_name: &str) -> Result<Vec<String>, ExecutionError>;
    fn plugin_get_pull_properties(&self, part_name: &str) -> Result<Vec<String>, ExecutionError>;
    /// Pass action properties (changed files) to the plugin.
    fn set_action_properties(
        &self,
        part_name: &str,
        properties: &ActionProperties,
    ) -> Result<(), ExecutionError>;
    fn set_build_update(&self, _update: bool) -> Result<(), ExecutionError> {
        Ok(())
    }
    fn build_update(&self) -> Result<bool, ExecutionError> {
        Ok(false)
    }
    fn output_fds(&self) -> (Option<i32>, Option<i32>) {
        (None, None)
    }

    // -- source operations --

    /// Pull the part's source.
    fn source_pull(&self, part_name: &str) -> Result<(), ExecutionError>;
    /// Run the source update.
    fn source_update(&self, part_name: &str, state_file: &Path) -> Result<(), ExecutionError>;
    /// Synchronize changed source files into the build tree with copy semantics.
    fn update_build_source(
        &self,
        _part_name: &str,
        _state_file: &Path,
    ) -> Result<(), ExecutionError> {
        Ok(())
    }
    /// Source-specific details recorded in pull assets.
    fn source_details(
        &self,
        part_name: &str,
    ) -> Result<Option<BTreeMap<String, Option<String>>>, ExecutionError>;
    /// Current project options, including live project variables.
    fn project_options(&self) -> Result<crate::project_vars::ProjectOptions, ExecutionError>;

    // -- callbacks --

    fn ensure_all_parts(&self) -> Result<(), ExecutionError> {
        Ok(())
    }
    fn make_dirs(&self, _part_name: &str) -> Result<(), ExecutionError> {
        Ok(())
    }
    fn new_step_info(
        &self,
        _part_name: &str,
        _step: Step,
    ) -> Result<pyo3::Py<pyo3::PyAny>, ExecutionError> {
        Python::attach(|py| Ok(py.None()))
    }
    fn attach_step_state(
        &self,
        _step_info: &pyo3::Py<pyo3::PyAny>,
        _part_name: &str,
        _step: Step,
    ) -> Result<(), ExecutionError> {
        Ok(())
    }

    fn run_prologue(&self) -> Result<(), ExecutionError>;
    fn run_epilogue(&self) -> Result<(), ExecutionError>;
    fn run_pre_step(&self, step_info: &pyo3::Py<pyo3::PyAny>) -> Result<(), ExecutionError>;
    fn run_post_step(&self, step_info: &pyo3::Py<pyo3::PyAny>) -> Result<(), ExecutionError>;
    fn run_step_callback(&self, step_info: &pyo3::Py<pyo3::PyAny>) -> Result<(), ExecutionError>;

    // -- packages and OS services --

    fn fetch_stage_packages(&self, part_name: &str) -> Result<Option<Vec<String>>, ExecutionError>;
    fn fetch_stage_snaps(&self, part_name: &str) -> Result<Option<Vec<String>>, ExecutionError>;
    fn install_packages(&self, package_names: &[String]) -> Result<(), ExecutionError>;
    fn install_build_snaps(&self, snaps: &[String], refresh: bool) -> Result<(), ExecutionError>;
    fn remove_alias_symlinks(&self, _initial_step: Step) -> Result<(), ExecutionError> {
        Ok(())
    }
    fn is_inside_container(&self) -> Result<bool, ExecutionError> {
        Ok(false)
    }
    fn get_installed_packages(&self) -> Result<Vec<String>, ExecutionError>;
    fn get_installed_snaps(&self) -> Result<Vec<String>, ExecutionError>;
    fn get_system_info(&self) -> Result<String, ExecutionError>;
    fn is_deb_based(&self) -> Result<bool, ExecutionError> {
        Ok(true)
    }
    fn set_stage_packages_filters(&self) -> Result<(), ExecutionError> {
        Ok(())
    }
    fn fix_pkg_config(&self, _part_name: &str, _path: &Path) -> Result<(), ExecutionError> {
        Ok(())
    }
    fn remove_dir_all(&self, _path: &Path) -> Result<(), ExecutionError> {
        Ok(())
    }
    fn apply_permissions(
        &self,
        _target: &Path,
        _relative_path: &Path,
        _permissions: &[crate::permissions::Permissions],
    ) -> Result<(), ExecutionError> {
        Ok(())
    }

    // -- environment generation and scriptlets --

    /// Generate the step environment text (environment.sh content).
    fn generate_step_environment(
        &self,
        step_info: &pyo3::Py<pyo3::PyAny>,
    ) -> Result<String, ExecutionError>;
    fn validate_build_environment(
        &self,
        _step_info: &pyo3::Py<pyo3::PyAny>,
        _environment: &str,
    ) -> Result<(), ExecutionError> {
        Ok(())
    }
    /// Run a scriptlet (user override) for the step.
    fn run_scriptlet(
        &self,
        step_info: &pyo3::Py<pyo3::PyAny>,
        script: &str,
        scriptlet_name: &str,
        work_dir: &Path,
    ) -> Result<(), ExecutionError>;
    /// Get the step's scriptlet contents (override), if any.
    fn get_scriptlet(&self, part_name: &str, step: Step) -> Result<Option<String>, ExecutionError>;
    /// Run the package-manager command to unpack stage packages.
    fn unpack_stage_packages(&self, part_name: &str) -> Result<(), ExecutionError>;
    fn unpack_stage_snaps(&self, _part_name: &str) -> Result<(), ExecutionError> {
        Ok(())
    }
    /// Read the origin stage package xattr for a primed file.
    fn read_origin_stage_package(&self, path: &Path) -> Result<Option<String>, ExecutionError>;
    /// Validate the part's build environment (plugin validator).
    fn verify_plugin_environment(&self, part_name: &str) -> Result<(), ExecutionError>;
    /// Cut build slices and update SlicesState (chisel + state).
    fn cut_build_slices(&self, slices: &[String], target_dir: &Path) -> Result<(), ExecutionError>;
    fn build_slices_match(&self, _slices: &[String]) -> Result<bool, ExecutionError> {
        Ok(false)
    }
    fn reapply_overlay(&self, part_name: &str) -> Result<(), ExecutionError>;
    fn fetch_overlay_packages(&self, _part_name: &str) -> Result<(), ExecutionError> {
        Ok(())
    }
    fn install_overlay_packages(&self, _part_name: &str) -> Result<(), ExecutionError> {
        Ok(())
    }
    fn clean_overlay_package_cache(&self, _part_name: &str) -> Result<(), ExecutionError> {
        Ok(())
    }
    fn enter_layer_mount(&self, _part_name: &str) -> Result<pyo3::Py<pyo3::PyAny>, ExecutionError> {
        Python::attach(|py| Ok(py.None()))
    }
    fn enter_chroot_mount(
        &self,
        _part_name: &str,
    ) -> Result<pyo3::Py<pyo3::PyAny>, ExecutionError> {
        Python::attach(|py| Ok(py.None()))
    }
    fn run_chroot_step(
        &self,
        _context: &pyo3::Py<pyo3::PyAny>,
        _operation: &pyo3::Py<pyo3::PyAny>,
    ) -> Result<pyo3::Py<pyo3::PyAny>, ExecutionError> {
        Python::attach(|py| Ok(py.None()))
    }
    fn run_build_slices_step(
        &self,
        _part_name: &str,
        _operation: &pyo3::Py<pyo3::PyAny>,
    ) -> Result<pyo3::Py<pyo3::PyAny>, ExecutionError> {
        Python::attach(|py| Ok(py.None()))
    }
    fn run_chroot_scriptlet(
        &self,
        step_info: &pyo3::Py<pyo3::PyAny>,
        script: &str,
        scriptlet_name: &str,
        work_dir: &Path,
    ) -> Result<(), ExecutionError> {
        self.run_scriptlet(step_info, script, scriptlet_name, work_dir)
    }
    fn exit_mount(&self, _context: &pyo3::Py<pyo3::PyAny>) -> Result<(), ExecutionError> {
        Ok(())
    }
    fn overlay_cache_level(&self) -> Result<usize, ExecutionError> {
        Ok(0)
    }
    fn overlay_mount_dir(&self) -> Result<PathBuf, ExecutionError> {
        Ok(PathBuf::new())
    }
    fn base_layer_dir(&self) -> Result<Option<PathBuf>, ExecutionError> {
        Ok(None)
    }
    fn default_filesystem_mount(
        &self,
    ) -> Result<crate::migration::FilesystemMountSpec, ExecutionError> {
        Ok(crate::migration::FilesystemMountSpec { mounts: vec![] })
    }
    fn enter_package_cache_mount(&self) -> Result<pyo3::Py<pyo3::PyAny>, ExecutionError> {
        Python::attach(|py| Ok(py.None()))
    }
    fn run_configure_overlay(&self) -> Result<(), ExecutionError> {
        Ok(())
    }
    fn refresh_overlay_packages(
        &self,
        _context: &pyo3::Py<pyo3::PyAny>,
    ) -> Result<(), ExecutionError> {
        Ok(())
    }
    /// Merge a skipped action's project vars into the live project info.
    fn update_project_vars(
        &self,
        part_name: &str,
        project_vars: &crate::project_vars::ProjectVarInfo,
    ) -> Result<(), ExecutionError>;
    fn get_project_var(
        &self,
        _step_info: &pyo3::Py<pyo3::PyAny>,
        _name: &str,
    ) -> Result<String, ExecutionError> {
        Ok(String::new())
    }
    fn set_project_var(
        &self,
        _step_info: &pyo3::Py<pyo3::PyAny>,
        _name: &str,
        _value: &str,
    ) -> Result<(), ExecutionError> {
        Ok(())
    }
    fn consume_default_step(
        &self,
        _part_name: &str,
        _step: Step,
    ) -> Result<Option<crate::executor::ChrootResult>, ExecutionError> {
        Ok(None)
    }
}

/// A configurable no-op backend for executor control-flow and state tests.
#[derive(Default)]
pub struct NullBackend {
    pub project_options: crate::project_vars::ProjectOptions,
    pub source_details: Option<BTreeMap<String, Option<String>>>,
    pub stage_packages: Option<Vec<String>>,
    pub stage_snaps: Option<Vec<String>>,
    pub build_packages: Vec<String>,
    pub build_snaps: Vec<String>,
    pub installed_packages: Vec<String>,
    pub installed_snaps: Vec<String>,
    pub system_info: Option<String>,
    pub primed_stage_package: Option<String>,
}

impl LifecycleBackend for NullBackend {
    fn get_build_commands(&self, _part_name: &str) -> Result<Vec<String>, ExecutionError> {
        Ok(vec![])
    }
    fn get_build_environment(
        &self,
        _part_name: &str,
    ) -> Result<BTreeMap<String, String>, ExecutionError> {
        Ok(Default::default())
    }
    fn get_build_packages(&self, _part_name: &str) -> Result<Vec<String>, ExecutionError> {
        Ok(self.build_packages.clone())
    }
    fn get_build_snaps(&self, _part_name: &str) -> Result<Vec<String>, ExecutionError> {
        Ok(self.build_snaps.clone())
    }
    fn plugin_get_build_properties(&self, _part_name: &str) -> Result<Vec<String>, ExecutionError> {
        Ok(vec![])
    }
    fn plugin_get_pull_properties(&self, _part_name: &str) -> Result<Vec<String>, ExecutionError> {
        Ok(vec![])
    }
    fn set_action_properties(
        &self,
        _part_name: &str,
        _properties: &ActionProperties,
    ) -> Result<(), ExecutionError> {
        Ok(())
    }
    fn source_pull(&self, _part_name: &str) -> Result<(), ExecutionError> {
        Ok(())
    }
    fn source_update(&self, _part_name: &str, _state_file: &Path) -> Result<(), ExecutionError> {
        Ok(())
    }
    fn source_details(
        &self,
        _part_name: &str,
    ) -> Result<Option<BTreeMap<String, Option<String>>>, ExecutionError> {
        Ok(self.source_details.clone())
    }
    fn project_options(&self) -> Result<crate::project_vars::ProjectOptions, ExecutionError> {
        Ok(self.project_options.clone())
    }
    fn run_prologue(&self) -> Result<(), ExecutionError> {
        Ok(())
    }
    fn run_epilogue(&self) -> Result<(), ExecutionError> {
        Ok(())
    }
    fn run_pre_step(&self, _step_info: &pyo3::Py<pyo3::PyAny>) -> Result<(), ExecutionError> {
        Ok(())
    }
    fn run_post_step(&self, _step_info: &pyo3::Py<pyo3::PyAny>) -> Result<(), ExecutionError> {
        Ok(())
    }
    fn run_step_callback(&self, _step_info: &pyo3::Py<pyo3::PyAny>) -> Result<(), ExecutionError> {
        Ok(())
    }
    fn fetch_stage_packages(
        &self,
        _part_name: &str,
    ) -> Result<Option<Vec<String>>, ExecutionError> {
        Ok(self.stage_packages.clone())
    }
    fn fetch_stage_snaps(&self, _part_name: &str) -> Result<Option<Vec<String>>, ExecutionError> {
        Ok(self.stage_snaps.clone())
    }
    fn install_packages(&self, _package_names: &[String]) -> Result<(), ExecutionError> {
        Ok(())
    }
    fn install_build_snaps(&self, _snaps: &[String], _refresh: bool) -> Result<(), ExecutionError> {
        Ok(())
    }
    fn get_installed_packages(&self) -> Result<Vec<String>, ExecutionError> {
        Ok(self.installed_packages.clone())
    }
    fn get_installed_snaps(&self) -> Result<Vec<String>, ExecutionError> {
        Ok(self.installed_snaps.clone())
    }
    fn get_system_info(&self) -> Result<String, ExecutionError> {
        Ok(self
            .system_info
            .clone()
            .unwrap_or_else(|| "unknown".to_string()))
    }
    fn generate_step_environment(
        &self,
        _step_info: &pyo3::Py<pyo3::PyAny>,
    ) -> Result<String, ExecutionError> {
        Ok(String::new())
    }
    fn run_scriptlet(
        &self,
        _step_info: &pyo3::Py<pyo3::PyAny>,
        _script: &str,
        _scriptlet_name: &str,
        _work_dir: &Path,
    ) -> Result<(), ExecutionError> {
        Ok(())
    }
    fn get_scriptlet(
        &self,
        _part_name: &str,
        _step: Step,
    ) -> Result<Option<String>, ExecutionError> {
        Ok(None)
    }
    fn unpack_stage_packages(&self, _part_name: &str) -> Result<(), ExecutionError> {
        Ok(())
    }
    fn read_origin_stage_package(&self, _path: &Path) -> Result<Option<String>, ExecutionError> {
        Ok(self.primed_stage_package.clone())
    }
    fn verify_plugin_environment(&self, _part_name: &str) -> Result<(), ExecutionError> {
        Ok(())
    }
    fn cut_build_slices(
        &self,
        _slices: &[String],
        _target_dir: &Path,
    ) -> Result<(), ExecutionError> {
        Ok(())
    }
    fn reapply_overlay(&self, _part_name: &str) -> Result<(), ExecutionError> {
        Ok(())
    }
    fn update_project_vars(
        &self,
        _part_name: &str,
        _project_vars: &crate::project_vars::ProjectVarInfo,
    ) -> Result<(), ExecutionError> {
        Ok(())
    }
}

/// The per-part directory layout the executor operates on.
#[derive(Debug, Clone)]
pub struct PartDirs {
    pub default_partition: String,
    pub part_src_dir: PathBuf,
    pub part_build_dir: PathBuf,
    pub part_export_dir: PathBuf,
    pub part_install_dirs: BTreeMap<String, PathBuf>,
    pub part_layer_dirs: BTreeMap<String, PathBuf>,
    pub part_state_dir: PathBuf,
    pub part_packages_dir: PathBuf,
    pub part_snaps_dir: PathBuf,
    pub part_run_dir: PathBuf,
    pub stage_dirs: BTreeMap<String, PathBuf>,
    pub prime_dirs: BTreeMap<String, PathBuf>,
    pub overlay_dirs: BTreeMap<String, PathBuf>,
    pub backstage_dir: PathBuf,
}

impl PartDirs {
    /// The default partition's install dir (Python `part_install_dir`).
    pub fn default_install_dir(&self) -> Option<&Path> {
        self.part_install_dirs
            .get(&self.default_partition)
            .map(|path| path.as_path())
    }
    /// Derive the standard part directory layout from a work dir, per
    /// the parts' directory projections: the default (first) partition
    /// maps to the top-level work dir, others to partitions/<name>/;
    /// install/layer dirs include the parts/<name> segment (mirrors
    /// get_partition_dir_map with suffix "parts/<name>/install").
    pub fn for_part(work_dir: &Path, part_name: &str, partitions: &[String]) -> PartDirs {
        let part_dir = work_dir.join("parts").join(part_name);
        let mut part_install_dirs = BTreeMap::new();
        let mut stage_dirs = BTreeMap::new();
        let mut prime_dirs = BTreeMap::new();
        let mut overlay_dirs = BTreeMap::new();
        let mut part_layer_dirs = BTreeMap::new();
        let partitions = if partitions.is_empty() {
            vec!["default".to_string()]
        } else {
            partitions.to_vec()
        };
        for (index, partition) in partitions.iter().enumerate() {
            let base = if index == 0 {
                work_dir.to_path_buf()
            } else {
                work_dir.join("partitions").join(partition)
            };
            // Mirrors Part.part_install_dirs: suffix parts/<name>/install.
            part_install_dirs.insert(
                partition.clone(),
                base.join("parts").join(part_name).join("install"),
            );
            part_layer_dirs.insert(
                partition.clone(),
                base.join("parts").join(part_name).join("layer"),
            );
            stage_dirs.insert(partition.clone(), base.join("stage"));
            prime_dirs.insert(partition.clone(), base.join("prime"));
            overlay_dirs.insert(partition.clone(), base.join("overlay"));
        }
        let default_partition = partitions[0].clone();
        PartDirs {
            default_partition: default_partition.clone(),
            part_src_dir: part_dir.join("src"),
            part_build_dir: part_dir.join("build"),
            part_export_dir: part_dir.join("export"),
            part_install_dirs,
            part_layer_dirs,
            part_state_dir: part_dir.join("state"),
            part_packages_dir: part_dir.join("stage_packages"),
            part_snaps_dir: part_dir.join("stage_snaps"),
            part_run_dir: part_dir.join("run"),
            stage_dirs,
            prime_dirs,
            overlay_dirs,
            backstage_dir: work_dir.join("backstage"),
        }
    }
}
