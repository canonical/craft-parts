//! Python execution backend adapter and owned Rust execution session.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use pyo3::prelude::*;
use pyo3::types::{PyAnyMethods, PyDict, PyList};

use crate::actions::{Action, ActionProperties, ActionType};
use crate::backend::LifecycleBackend;
use crate::executor::{Executor, PartExecutionData};
use crate::lifecycle_error::{ExecutionError, PartsError};
use crate::steps::Step;

macro_rules! call0 {
    ($self:ident, $name:expr, pyo3::Py<pyo3::PyAny>) => {{
        Python::attach(|py| -> Result<pyo3::Py<pyo3::PyAny>, ExecutionError> {
            Ok($self.backend.call_method0(py, $name)?)
        })
    }};
    ($self:ident, $name:expr, ()) => {{
        Python::attach(|py| -> Result<(), ExecutionError> {
            $self.backend.call_method0(py, $name)?;
            Ok(())
        })
    }};
    ($self:ident, $name:expr, $ret:ty) => {{
        Python::attach(|py| -> Result<$ret, ExecutionError> {
            Ok($self.backend.call_method0(py, $name)?.extract::<$ret>(py)?)
        })
    }};
}

macro_rules! call1 {
    ($self:ident, $name:expr, $args:expr, pyo3::Py<pyo3::PyAny>) => {{
        Python::attach(|py| -> Result<pyo3::Py<pyo3::PyAny>, ExecutionError> {
            Ok($self.backend.call_method1(py, $name, $args)?)
        })
    }};
    ($self:ident, $name:expr, $args:expr, ()) => {{
        Python::attach(|py| -> Result<(), ExecutionError> {
            $self.backend.call_method1(py, $name, $args)?;
            Ok(())
        })
    }};
    ($self:ident, $name:expr, $args:expr, $ret:ty) => {{
        Python::attach(|py| -> Result<$ret, ExecutionError> {
            Ok($self
                .backend
                .call_method1(py, $name, $args)?
                .extract::<$ret>(py)?)
        })
    }};
}

pub struct PyLifecycleBackend {
    backend: Py<PyAny>,
    default_steps: std::cell::RefCell<BTreeSet<(String, i32)>>,
    default_contents: std::cell::RefCell<BTreeMap<(String, i32), crate::executor::ChrootResult>>,
    pending_default_error: std::cell::RefCell<Option<ExecutionError>>,
    parts: Vec<PartExecutionData>,
    work_dir: PathBuf,
    base_layer_hash: Option<Vec<u8>>,
    track_stage_packages: bool,
    overlay_enabled: bool,
    build_update: std::cell::Cell<bool>,
    stdout_fd: std::cell::Cell<Option<i32>>,
    stderr_fd: std::cell::Cell<Option<i32>>,
}

impl PyLifecycleBackend {
    pub fn new(backend: Py<PyAny>) -> Self {
        Self {
            backend,
            default_steps: std::cell::RefCell::new(BTreeSet::new()),
            default_contents: std::cell::RefCell::new(BTreeMap::new()),
            pending_default_error: std::cell::RefCell::new(None),
            parts: Vec::new(),
            work_dir: PathBuf::new(),
            base_layer_hash: None,
            track_stage_packages: false,
            overlay_enabled: false,
            build_update: std::cell::Cell::new(false),
            stdout_fd: std::cell::Cell::new(None),
            stderr_fd: std::cell::Cell::new(None),
        }
    }

    fn configure(
        &mut self,
        parts: Vec<PartExecutionData>,
        work_dir: PathBuf,
        base_layer_hash: Option<Vec<u8>>,
        track_stage_packages: bool,
        overlay_enabled: bool,
    ) {
        self.parts = parts;
        self.work_dir = work_dir;
        self.base_layer_hash = base_layer_hash;
        self.track_stage_packages = track_stage_packages;
        self.overlay_enabled = overlay_enabled;
    }

    fn set_streams(&self, stdout: Option<i32>, stderr: Option<i32>) {
        self.stdout_fd.set(stdout);
        self.stderr_fd.set(stderr);
    }

    fn capture_default_error(&self, error: ExecutionError) -> crate::scriptlets::ControlApiError {
        let message = format!("{error:?}");
        if matches!(
            &error,
            ExecutionError::Lifecycle(PartsError::PluginBuild { .. })
                | ExecutionError::Lifecycle(PartsError::CopyIo { .. })
                | ExecutionError::Python(_)
        ) {
            self.pending_default_error.borrow_mut().replace(error);
        }
        crate::scriptlets::ControlApiError::ProjectVarError(message)
    }

    fn run_default_step(
        &self,
        part_name: &str,
        step: Step,
    ) -> Result<(), crate::scriptlets::ControlApiError> {
        let executor = Executor::new(
            self,
            self.parts.clone(),
            &self.work_dir,
            self.base_layer_hash.clone(),
            self.track_stage_packages,
            self.overlay_enabled,
        );
        let update = self.build_update().map_err(|error| {
            crate::scriptlets::ControlApiError::ProjectVarError(format!("{error:?}"))
        })?;
        executor
            .run_default_step_body(part_name, step, update)
            .map(|contents| {
                self.default_contents
                    .borrow_mut()
                    .insert((part_name.to_string(), step as i32), contents);
            })
            .map_err(|error| self.capture_default_error(error))
    }

    fn write_builtin_command_files(
        &self,
        part_name: &str,
        scriptlet_name: &str,
        script: &str,
        environment: &str,
    ) -> Result<(PathBuf, PathBuf), ExecutionError> {
        let run_dir = self.part_run_dir(part_name)?;
        std::fs::create_dir_all(&run_dir).map_err(io_err)?;
        let environment_path = run_dir.join("environment.sh");
        std::fs::write(&environment_path, environment).map_err(io_err)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&environment_path, std::fs::Permissions::from_mode(0o644))
                .map_err(io_err)?;
        }
        let script_path = run_dir.join(format!("{scriptlet_name}.sh"));
        std::fs::write(
            &script_path,
            crate::scriptlets::create_script(&[script.to_string()], Some(&environment_path)),
        )
        .map_err(io_err)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755))
                .map_err(io_err)?;
        }
        Ok((script_path, environment_path))
    }

    fn run_builtin_commands(
        &self,
        _step_info: &Py<PyAny>,
        part_name: &str,
        step: Step,
        environment_path: &Path,
        work_dir: &Path,
    ) -> Result<(), crate::scriptlets::ControlApiError> {
        self.default_steps
            .borrow_mut()
            .insert((part_name.to_string(), step as i32));
        let work_dir = match step {
            Step::Pull => self.part_src_subdir(part_name).map_err(|error| {
                crate::scriptlets::ControlApiError::ProjectVarError(format!("{error:?}"))
            })?,
            Step::Build => self.part_build_subdir(part_name).map_err(|error| {
                crate::scriptlets::ControlApiError::ProjectVarError(format!("{error:?}"))
            })?,
            _ => work_dir.to_path_buf(),
        };
        let commands = match step {
            Step::Pull => {
                self.source_pull(part_name)
                    .map_err(|error| self.capture_default_error(error))?;
                self.get_pull_commands(part_name)
                    .map_err(|error| self.capture_default_error(error))?
            }
            Step::Build => self
                .get_build_commands(part_name)
                .map_err(|error| self.capture_default_error(error))?,
            Step::Stage | Step::Prime => self.run_default_step(part_name, step).map(|_| vec![])?,
            _ => vec![],
        };
        if commands.is_empty() {
            return Ok(());
        }
        let scriptlet_name = match step {
            Step::Pull => "pull",
            Step::Build => "build",
            _ => "default",
        };
        let environment = std::fs::read_to_string(environment_path).map_err(|error| {
            crate::scriptlets::ControlApiError::ProjectVarError(error.to_string())
        })?;
        let (script_path, _) = self
            .write_builtin_command_files(
                part_name,
                scriptlet_name,
                &commands.join("\n"),
                &environment,
            )
            .map_err(|error| {
                crate::scriptlets::ControlApiError::ProjectVarError(format!("{error:?}"))
            })?;
        let output = Command::new(&script_path)
            .current_dir(work_dir)
            .output()
            .map_err(|error| {
                crate::scriptlets::ControlApiError::ProjectVarError(error.to_string())
            })?;
        forward_output(self.stdout_fd.get(), false, &output.stdout).map_err(|error| {
            crate::scriptlets::ControlApiError::ProjectVarError(error.to_string())
        })?;
        forward_output(self.stderr_fd.get(), true, &output.stderr).map_err(|error| {
            crate::scriptlets::ControlApiError::ProjectVarError(error.to_string())
        })?;
        if output.status.success() {
            Ok(())
        } else {
            let stderr_bytes = if self.stderr_fd.get() == Some(-3) {
                Vec::new()
            } else {
                output.stderr.clone()
            };
            let stderr = String::from_utf8_lossy(&stderr_bytes).into_owned();
            if step == Step::Build {
                self.pending_default_error.borrow_mut().replace(
                    PartsError::PluginBuild {
                        part_name: part_name.to_string(),
                        plugin_name: self.plugin_name(part_name).unwrap_or_default(),
                        stderr: stderr_bytes.clone(),
                    }
                    .into(),
                );
            }
            Err(crate::scriptlets::ControlApiError::ProjectVarError(stderr))
        }
    }

    fn run_scriptlet_impl(
        &self,
        step_info: &Py<PyAny>,
        part_name: &str,
        step: Step,
        script: &str,
        scriptlet_name: &str,
        work_dir: &Path,
    ) -> Result<(), ExecutionError> {
        self.pending_default_error.borrow_mut().take();
        let environment = self.generate_step_environment(step_info)?;
        if step == Step::Build {
            self.validate_build_environment(step_info, &environment)?;
        }
        let unique = format!(
            "craft-parts-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let temporary = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&temporary).map_err(io_err)?;
        let socket_path = temporary.join("craftctl.sock");
        let environment_path = temporary.join("environment.sh");
        let environment_text = crate::scriptlets::scriptlet_environment(&environment, &socket_path);
        let (script_path, environment_path) = if matches!(scriptlet_name, "pull" | "build") {
            self.write_builtin_command_files(part_name, scriptlet_name, script, &environment_text)?
        } else {
            std::fs::write(&environment_path, &environment_text).map_err(io_err)?;
            let script_path = temporary.join("scriptlet.sh");
            std::fs::write(
                &script_path,
                crate::scriptlets::create_script(&[script.to_string()], Some(&environment_path)),
            )
            .map_err(io_err)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755))
                    .map_err(io_err)?;
            }
            (script_path, environment_path)
        };

        let mut set_var = |name: &str, value: &str| {
            self.set_project_var(step_info, name, value)
                .map_err(|error| format!("{error:?}"))
        };
        let mut get_var = |name: &str| {
            self.get_project_var(step_info, name)
                .map_err(|error| format!("{error:?}"))
        };
        let mut run_default =
            || self.run_builtin_commands(step_info, part_name, step, &environment_path, work_dir);
        let output = crate::scriptlets::start_craftctl_server(
            &socket_path,
            part_name,
            scriptlet_name,
            self.stdout_fd.get(),
            self.stderr_fd.get(),
            &mut || {
                let mut command = Command::new(&script_path);
                command
                    .current_dir(work_dir)
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                command
            },
            &mut set_var,
            &mut get_var,
            &mut run_default,
        )
        .map_err(io_err)?;
        let _ = std::fs::remove_dir_all(&temporary);
        if let Some(error) = self.pending_default_error.borrow_mut().take() {
            return Err(error);
        }
        if output.status.success() {
            return Ok(());
        }
        let stderr = if self.stderr_fd.get() == Some(-3) {
            Vec::new()
        } else {
            output.stderr.clone()
        };
        let exit_code = exit_status_code(&output.status);
        match scriptlet_name {
            "build" => Err(PartsError::PluginBuild {
                part_name: part_name.to_string(),
                plugin_name: self.plugin_name(part_name)?,
                stderr,
            }
            .into()),
            "pull" => Err(PartsError::PluginPull {
                part_name: part_name.to_string(),
            }
            .into()),
            _ => Err(PartsError::ScriptletRun {
                part_name: part_name.to_string(),
                scriptlet_name: scriptlet_name.to_string(),
                exit_code,
                stderr,
            }
            .into()),
        }
    }
}

impl LifecycleBackend for PyLifecycleBackend {
    fn backend_object(&self, py: Python<'_>) -> Option<Py<PyAny>> {
        Some(self.backend.clone_ref(py))
    }

    fn get_build_commands(&self, part_name: &str) -> Result<Vec<String>, ExecutionError> {
        call1!(self, "get_build_commands", (part_name,), Vec<String>)
    }

    fn get_pull_commands(&self, part_name: &str) -> Result<Vec<String>, ExecutionError> {
        call1!(self, "get_pull_commands", (part_name,), Vec<String>)
    }

    fn get_build_environment(
        &self,
        part_name: &str,
    ) -> Result<BTreeMap<String, String>, ExecutionError> {
        call1!(self, "get_build_environment", (part_name,), BTreeMap<String, String>)
    }

    fn get_build_packages(&self, part_name: &str) -> Result<Vec<String>, ExecutionError> {
        call1!(self, "get_build_packages", (part_name,), Vec<String>)
    }

    fn get_build_snaps(&self, part_name: &str) -> Result<Vec<String>, ExecutionError> {
        call1!(self, "get_build_snaps", (part_name,), Vec<String>)
    }

    fn plugin_name(&self, part_name: &str) -> Result<String, ExecutionError> {
        call1!(self, "plugin_name", (part_name,), String)
    }

    fn get_out_of_source_build(&self, part_name: &str) -> Result<bool, ExecutionError> {
        call1!(self, "get_out_of_source_build", (part_name,), bool)
    }

    fn part_src_subdir(&self, part_name: &str) -> Result<PathBuf, ExecutionError> {
        call1!(self, "part_src_subdir", (part_name,), PathBuf)
    }

    fn part_build_subdir(&self, part_name: &str) -> Result<PathBuf, ExecutionError> {
        call1!(self, "part_build_subdir", (part_name,), PathBuf)
    }

    fn part_run_dir(&self, part_name: &str) -> Result<PathBuf, ExecutionError> {
        call1!(self, "part_run_dir", (part_name,), PathBuf)
    }

    fn plugin_uses_overlay(&self, part_name: &str) -> Result<bool, ExecutionError> {
        call1!(self, "plugin_uses_overlay", (part_name,), bool)
    }

    fn get_overlay_chroot_commands(&self, part_name: &str) -> Result<Vec<String>, ExecutionError> {
        call1!(
            self,
            "get_overlay_chroot_commands",
            (part_name,),
            Vec<String>
        )
    }

    fn get_extra_build_packages(&self) -> Result<Vec<String>, ExecutionError> {
        call0!(self, "get_extra_build_packages", Vec<String>)
    }

    fn get_extra_build_snaps(&self) -> Result<Vec<String>, ExecutionError> {
        call0!(self, "get_extra_build_snaps", Vec<String>)
    }

    fn plugin_get_build_properties(&self, part_name: &str) -> Result<Vec<String>, ExecutionError> {
        call1!(
            self,
            "plugin_get_build_properties",
            (part_name,),
            Vec<String>
        )
    }

    fn plugin_get_pull_properties(&self, part_name: &str) -> Result<Vec<String>, ExecutionError> {
        call1!(
            self,
            "plugin_get_pull_properties",
            (part_name,),
            Vec<String>
        )
    }

    fn set_action_properties(
        &self,
        part_name: &str,
        properties: &ActionProperties,
    ) -> Result<(), ExecutionError> {
        Python::attach(|py| {
            let kwargs = PyDict::new(py);
            kwargs.set_item("changed_files", &properties.changed_files)?;
            kwargs.set_item("changed_dirs", &properties.changed_dirs)?;
            let properties = py
                .import("craft_parts.actions")?
                .getattr("ActionProperties")?
                .call((), Some(&kwargs))?;
            self.backend
                .call_method1(py, "set_action_properties", (part_name, properties))?;
            Ok(())
        })
    }

    fn set_build_update(&self, update: bool) -> Result<(), ExecutionError> {
        self.build_update.set(update);
        Ok(())
    }

    fn build_update(&self) -> Result<bool, ExecutionError> {
        Ok(self.build_update.get())
    }

    fn output_fds(&self) -> (Option<i32>, Option<i32>) {
        (self.stdout_fd.get(), self.stderr_fd.get())
    }

    fn source_pull(&self, part_name: &str) -> Result<(), ExecutionError> {
        call1!(self, "source_pull", (part_name,), ())
    }

    fn source_update(&self, part_name: &str, state_file: &Path) -> Result<(), ExecutionError> {
        call1!(self, "source_update", (part_name, state_file), ())
    }

    fn update_build_source(
        &self,
        part_name: &str,
        state_file: &Path,
    ) -> Result<(), ExecutionError> {
        call1!(self, "update_build_source", (part_name, state_file), ())
    }

    fn source_details(
        &self,
        part_name: &str,
    ) -> Result<Option<BTreeMap<String, Option<String>>>, ExecutionError> {
        call1!(
            self,
            "source_details",
            (part_name,),
            Option<BTreeMap<String, Option<String>>>
        )
    }

    fn project_options(&self) -> Result<crate::project_vars::ProjectOptions, ExecutionError> {
        Python::attach(|py| {
            let options = self.backend.call_method0(py, "get_project_options")?;
            let data = options.call_method0(py, "model_dump")?;
            let json = py
                .import("json")?
                .call_method1("dumps", (data,))?
                .extract::<String>()?;
            let value: serde_json::Value = serde_json::from_str(&json).map_err(|error| {
                PyErr::new::<pyo3::exceptions::PyValueError, _>(error.to_string())
            })?;
            crate::project_vars::ProjectOptions::from_marshaled(&value).ok_or_else(|| {
                PyErr::new::<pyo3::exceptions::PyValueError, _>("invalid project options").into()
            })
        })
    }

    fn ensure_all_parts(&self) -> Result<(), ExecutionError> {
        call0!(self, "ensure_all_parts", ())
    }

    fn make_dirs(&self, part_name: &str) -> Result<(), ExecutionError> {
        call1!(self, "make_dirs", (part_name,), ())
    }

    fn new_step_info(&self, part_name: &str, step: Step) -> Result<Py<PyAny>, ExecutionError> {
        Python::attach(|py| {
            let py_step = py
                .import("craft_parts.steps")?
                .getattr("Step")?
                .call1((step as i32,))?;
            Ok(self
                .backend
                .call_method1(py, "new_step_info", (part_name, py_step))?)
        })
    }

    fn attach_step_state(
        &self,
        step_info: &Py<PyAny>,
        part_name: &str,
        step: Step,
    ) -> Result<(), ExecutionError> {
        Python::attach(|py| {
            let py_step = py
                .import("craft_parts.steps")?
                .getattr("Step")?
                .call1((step as i32,))?;
            self.backend
                .call_method1(py, "attach_step_state", (step_info, part_name, py_step))?;
            Ok(())
        })
    }

    fn run_prologue(&self) -> Result<(), ExecutionError> {
        call0!(self, "run_prologue", ())
    }

    fn run_epilogue(&self) -> Result<(), ExecutionError> {
        call0!(self, "run_epilogue", ())
    }

    fn run_pre_step(&self, step_info: &Py<PyAny>) -> Result<(), ExecutionError> {
        call1!(self, "run_pre_step", (step_info,), ())
    }

    fn run_post_step(&self, step_info: &Py<PyAny>) -> Result<(), ExecutionError> {
        call1!(self, "run_post_step", (step_info,), ())
    }

    fn run_step_callback(&self, step_info: &Py<PyAny>) -> Result<(), ExecutionError> {
        call1!(self, "run_step_callback", (step_info,), ())
    }

    fn fetch_stage_packages(&self, part_name: &str) -> Result<Option<Vec<String>>, ExecutionError> {
        call1!(
            self,
            "fetch_stage_packages",
            (part_name,),
            Option<Vec<String>>
        )
    }

    fn fetch_stage_snaps(&self, part_name: &str) -> Result<Option<Vec<String>>, ExecutionError> {
        call1!(self, "fetch_stage_snaps", (part_name,), Option<Vec<String>>)
    }

    fn install_packages(&self, package_names: &[String]) -> Result<(), ExecutionError> {
        call1!(self, "install_packages", (package_names,), ())
    }

    fn install_build_snaps(&self, snaps: &[String], refresh: bool) -> Result<(), ExecutionError> {
        Python::attach(|py| {
            let snaps = pyo3::types::PySet::new(py, snaps)?;
            let kwargs = if refresh {
                let kwargs = PyDict::new(py);
                kwargs.set_item("refresh", true)?;
                Some(kwargs)
            } else {
                None
            };
            self.backend
                .call_method(py, "install_build_snaps", (snaps,), kwargs.as_ref())?;
            Ok(())
        })
    }

    fn remove_alias_symlinks(&self, initial_step: Step) -> Result<(), ExecutionError> {
        call1!(self, "remove_alias_symlinks", (initial_step as i32,), ())
    }

    fn is_inside_container(&self) -> Result<bool, ExecutionError> {
        call0!(self, "is_inside_container", bool)
    }

    fn get_installed_packages(&self) -> Result<Vec<String>, ExecutionError> {
        call0!(self, "get_installed_packages", Vec<String>)
    }

    fn get_installed_snaps(&self) -> Result<Vec<String>, ExecutionError> {
        call0!(self, "get_installed_snaps", Vec<String>)
    }

    fn get_system_info(&self) -> Result<String, ExecutionError> {
        call0!(self, "get_system_info", String)
    }

    fn is_deb_based(&self) -> Result<bool, ExecutionError> {
        call0!(self, "is_deb_based", bool)
    }

    fn set_stage_packages_filters(&self) -> Result<(), ExecutionError> {
        call0!(self, "set_stage_packages_filters", ())
    }

    fn fix_pkg_config(&self, part_name: &str, path: &Path) -> Result<(), ExecutionError> {
        call1!(self, "fix_pkg_config", (part_name, path), ())
    }

    fn remove_dir_all(&self, path: &Path) -> Result<(), ExecutionError> {
        call1!(self, "remove_dir_all", (path,), ())
    }

    fn apply_permissions(
        &self,
        target: &Path,
        relative_path: &Path,
        permissions: &[crate::permissions::Permissions],
    ) -> Result<(), ExecutionError> {
        Python::attach(|py| {
            let values = PyList::empty(py);
            let class = py
                .import("craft_parts.permissions")?
                .getattr("Permissions")?;
            for permission in permissions {
                let kwargs = PyDict::new(py);
                kwargs.set_item("path", &permission.path)?;
                kwargs.set_item("owner", permission.owner)?;
                kwargs.set_item("group", permission.group)?;
                kwargs.set_item("mode", &permission.mode)?;
                values.append(class.call((), Some(&kwargs))?)?;
            }
            self.backend
                .call_method1(py, "apply_permissions", (target, relative_path, values))?;
            Ok(())
        })
    }

    fn generate_step_environment(&self, step_info: &Py<PyAny>) -> Result<String, ExecutionError> {
        call1!(self, "generate_step_environment", (step_info,), String)
    }

    fn validate_build_environment(
        &self,
        step_info: &Py<PyAny>,
        environment: &str,
    ) -> Result<(), ExecutionError> {
        call1!(
            self,
            "validate_build_environment",
            (step_info, environment),
            ()
        )
    }

    fn run_chroot_scriptlet(
        &self,
        step_info: &Py<PyAny>,
        script: &str,
        scriptlet_name: &str,
        work_dir: &Path,
    ) -> Result<(), ExecutionError> {
        let (part_name, step) = Python::attach(|py| {
            Ok::<_, PyErr>((
                step_info.getattr(py, "part_name")?.extract::<String>(py)?,
                Step::from_name(
                    &step_info
                        .getattr(py, "step")?
                        .getattr(py, "name")?
                        .extract::<String>(py)?,
                )
                .ok_or_else(|| PyErr::new::<pyo3::exceptions::PyValueError, _>("invalid step"))?,
            ))
        })?;
        let environment = self.generate_step_environment(step_info)?;
        if step == Step::Build {
            self.validate_build_environment(step_info, &environment)?;
        }
        let default_commands = match step {
            Step::Overlay => self.get_overlay_chroot_commands(&part_name)?,
            Step::Build => self.get_build_commands(&part_name)?,
            _ => vec![],
        };
        let default_cwd = if step == Step::Build {
            Some(self.part_build_subdir(&part_name)?)
        } else {
            None
        };
        let script = crate::scriptlets::craftctl_shim_script(
            script,
            &default_commands,
            scriptlet_name,
            Some(&environment),
            default_cwd.as_deref(),
        );
        let unique = format!(
            "craft-parts-chroot-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let temporary = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&temporary).map_err(io_err)?;
        let script_path = temporary.join("scriptlet.sh");
        std::fs::write(&script_path, script).map_err(io_err)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755))
                .map_err(io_err)?;
        }
        let output = Command::new(&script_path)
            .current_dir(work_dir)
            .output()
            .map_err(io_err)?;
        let _ = std::fs::remove_dir_all(&temporary);
        forward_output(self.stdout_fd.get(), false, &output.stdout).map_err(io_err)?;
        forward_output(self.stderr_fd.get(), true, &output.stderr).map_err(io_err)?;
        if output.status.success() {
            return Ok(());
        }
        let stderr = if self.stderr_fd.get() == Some(-3) {
            Vec::new()
        } else {
            output.stderr.clone()
        };
        let exit_code = exit_status_code(&output.status);
        if step == Step::Build && has_default_failure_marker(&stderr) {
            let stderr = scrub_default_marker(&stderr);
            return Err(PartsError::PluginBuild {
                part_name: part_name.clone(),
                plugin_name: self.plugin_name(&part_name)?,
                stderr,
            }
            .into());
        }
        Err(PartsError::ScriptletRun {
            part_name,
            scriptlet_name: scriptlet_name.to_string(),
            exit_code,
            stderr,
        }
        .into())
    }

    fn run_scriptlet(
        &self,
        step_info: &Py<PyAny>,
        script: &str,
        scriptlet_name: &str,
        work_dir: &Path,
    ) -> Result<(), ExecutionError> {
        let (part_name, step) = Python::attach(|py| {
            Ok::<_, PyErr>((
                step_info.getattr(py, "part_name")?.extract::<String>(py)?,
                Step::from_name(
                    &step_info
                        .getattr(py, "step")?
                        .getattr(py, "name")?
                        .extract::<String>(py)?,
                )
                .ok_or_else(|| PyErr::new::<pyo3::exceptions::PyValueError, _>("invalid step"))?,
            ))
        })?;
        self.run_scriptlet_impl(
            step_info,
            &part_name,
            step,
            script,
            scriptlet_name,
            work_dir,
        )
    }

    fn get_scriptlet(&self, part_name: &str, step: Step) -> Result<Option<String>, ExecutionError> {
        Python::attach(|py| {
            let part = self.backend.call_method1(py, "part", (part_name,))?;
            let spec = part.getattr(py, "spec")?;
            let field = match step {
                Step::Pull => "override_pull",
                Step::Overlay => "override_overlay",
                Step::Build => "override_build",
                Step::Stage => "override_stage",
                Step::Prime => "override_prime",
            };
            let value = spec.getattr(py, field)?.extract::<Option<String>>(py)?;
            if step == Step::Overlay {
                let overlay_script = spec
                    .getattr(py, "overlay_script")?
                    .extract::<Option<String>>(py)?;
                if overlay_script
                    .as_deref()
                    .is_some_and(|script| !script.is_empty())
                {
                    return Ok(overlay_script);
                }
                return Ok(value);
            }
            Ok(value)
        })
    }

    fn unpack_stage_packages(&self, part_name: &str) -> Result<(), ExecutionError> {
        call1!(self, "unpack_stage_packages", (part_name,), ())
    }

    fn unpack_stage_snaps(&self, part_name: &str) -> Result<(), ExecutionError> {
        call1!(self, "unpack_stage_snaps", (part_name,), ())
    }

    fn read_origin_stage_package(&self, path: &Path) -> Result<Option<String>, ExecutionError> {
        call1!(self, "read_origin_stage_package", (path,), Option<String>)
    }

    fn verify_plugin_environment(&self, part_name: &str) -> Result<(), ExecutionError> {
        call1!(self, "verify_plugin_environment", (part_name,), ())
    }

    fn cut_build_slices(&self, slices: &[String], target_dir: &Path) -> Result<(), ExecutionError> {
        call1!(self, "cut_build_slices", (slices, target_dir), ())
    }

    fn build_slices_match(&self, slices: &[String]) -> Result<bool, ExecutionError> {
        call1!(self, "build_slices_match", (slices,), bool)
    }

    fn reapply_overlay(&self, part_name: &str) -> Result<(), ExecutionError> {
        call1!(self, "reapply_overlay", (part_name,), ())
    }

    fn fetch_overlay_packages(&self, part_name: &str) -> Result<(), ExecutionError> {
        call1!(self, "fetch_overlay_packages", (part_name,), ())
    }

    fn install_overlay_packages(&self, part_name: &str) -> Result<(), ExecutionError> {
        call1!(self, "install_overlay_packages", (part_name,), ())
    }

    fn clean_overlay_package_cache(&self, part_name: &str) -> Result<(), ExecutionError> {
        call1!(self, "clean_overlay_package_cache", (part_name,), ())
    }

    fn enter_layer_mount(&self, part_name: &str) -> Result<Py<PyAny>, ExecutionError> {
        call1!(
            self,
            "enter_layer_mount",
            (part_name,),
            pyo3::Py<pyo3::PyAny>
        )
    }

    fn enter_chroot_mount(&self, part_name: &str) -> Result<Py<PyAny>, ExecutionError> {
        call1!(
            self,
            "enter_chroot_mount",
            (part_name,),
            pyo3::Py<pyo3::PyAny>
        )
    }

    fn run_chroot_step(
        &self,
        context: &Py<PyAny>,
        operation: &Py<PyAny>,
    ) -> Result<Py<PyAny>, ExecutionError> {
        call1!(
            self,
            "run_chroot_step",
            (context, operation),
            pyo3::Py<pyo3::PyAny>
        )
    }

    fn run_build_slices_step(
        &self,
        part_name: &str,
        operation: &Py<PyAny>,
    ) -> Result<Py<PyAny>, ExecutionError> {
        call1!(
            self,
            "run_build_slices_step",
            (part_name, operation),
            pyo3::Py<pyo3::PyAny>
        )
    }

    fn exit_mount(&self, context: &Py<PyAny>) -> Result<(), ExecutionError> {
        Python::attach(|py| {
            context.call_method1(py, "__exit__", (py.None(), py.None(), py.None()))?;
            Ok(())
        })
    }

    fn overlay_cache_level(&self) -> Result<usize, ExecutionError> {
        call0!(self, "overlay_cache_level", usize)
    }

    fn overlay_mount_dir(&self) -> Result<PathBuf, ExecutionError> {
        call0!(self, "overlay_mount_dir", PathBuf)
    }

    fn base_layer_dir(&self) -> Result<Option<PathBuf>, ExecutionError> {
        call0!(self, "base_layer_dir", Option<PathBuf>)
    }

    fn default_filesystem_mount(
        &self,
    ) -> Result<crate::migration::FilesystemMountSpec, ExecutionError> {
        Python::attach(|py| {
            let value = self.backend.call_method0(py, "default_filesystem_mount")?;
            let mut mounts = Vec::new();
            for item in value.bind(py).try_iter()? {
                let item = item?;
                mounts.push((
                    item.getattr("mount")?.extract::<String>()?,
                    item.getattr("device")?.extract::<String>()?,
                ));
            }
            Ok(crate::migration::FilesystemMountSpec { mounts })
        })
    }

    fn enter_package_cache_mount(&self) -> Result<Py<PyAny>, ExecutionError> {
        call0!(self, "enter_package_cache_mount", pyo3::Py<pyo3::PyAny>)
    }

    fn run_configure_overlay(&self) -> Result<(), ExecutionError> {
        call0!(self, "run_configure_overlay", ())
    }

    fn refresh_overlay_packages(&self, context: &Py<PyAny>) -> Result<(), ExecutionError> {
        call1!(self, "refresh_overlay_packages", (context,), ())
    }

    fn update_project_vars(
        &self,
        part_name: &str,
        project_vars: &crate::project_vars::ProjectVarInfo,
    ) -> Result<(), ExecutionError> {
        Python::attach(|py| {
            let data = crate::bridge::json_to_py(py, &project_vars.marshal())?;
            let vars = py
                .import("craft_parts.infos")?
                .getattr("ProjectVarInfo")?
                .call_method1("unmarshal", (data,))?;
            self.backend
                .call_method1(py, "update_project_vars", (vars, part_name))?;
            Ok(())
        })
    }

    fn get_project_var(&self, step_info: &Py<PyAny>, name: &str) -> Result<String, ExecutionError> {
        call1!(self, "get_project_var", (step_info, name), String)
    }

    fn set_project_var(
        &self,
        step_info: &Py<PyAny>,
        name: &str,
        value: &str,
    ) -> Result<(), ExecutionError> {
        call1!(self, "set_project_var", (step_info, name, value), ())
    }

    fn consume_default_step(
        &self,
        part_name: &str,
        step: Step,
    ) -> Result<Option<crate::executor::ChrootResult>, ExecutionError> {
        Ok(self
            .default_contents
            .borrow_mut()
            .remove(&(part_name.to_string(), step as i32)))
    }
}

#[pyclass(unsendable)]
pub struct RustExecutionSession {
    backend: PyLifecycleBackend,
    parts: Vec<PartExecutionData>,
    work_dir: PathBuf,
    base_layer_hash: Option<Vec<u8>>,
    track_stage_packages: bool,
    overlay_enabled: bool,
    partitions_enabled: bool,
    partitions: Vec<String>,
}

impl RustExecutionSession {
    fn executor(&self) -> Executor<'_> {
        let mut executor = Executor::new(
            &self.backend,
            self.parts.clone(),
            &self.work_dir,
            self.base_layer_hash.clone(),
            self.track_stage_packages,
            self.overlay_enabled,
        );
        executor.set_partitions_enabled(self.partitions_enabled);
        executor.set_partitions(self.partitions.clone());
        executor
    }
}

#[pymethods]
impl RustExecutionSession {
    #[new]
    #[allow(clippy::too_many_arguments)]
    fn new(
        _py: Python<'_>,
        backend: Py<PyAny>,
        parts: &Bound<'_, PyList>,
        work_dir: &str,
        base_layer_hash: Option<Vec<u8>>,
        track_stage_packages: bool,
        overlay_enabled: bool,
        partitions_enabled: bool,
        partitions: Vec<String>,
    ) -> PyResult<Self> {
        let backend = PyLifecycleBackend::new(backend);
        let mut execution_parts = Vec::new();
        for item in parts.iter() {
            execution_parts.push(execution_part_from_py(&item)?);
        }
        let mut backend = backend;
        backend.configure(
            execution_parts.clone(),
            PathBuf::from(work_dir),
            base_layer_hash.clone(),
            track_stage_packages,
            overlay_enabled,
        );
        Ok(Self {
            backend,
            parts: execution_parts,
            work_dir: PathBuf::from(work_dir),
            base_layer_hash,
            track_stage_packages,
            overlay_enabled,
            partitions_enabled,
            partitions,
        })
    }

    fn prologue(&self) -> PyResult<()> {
        catch_execution(|| self.executor().prologue().map_err(map_execution_error))
    }

    fn epilogue(&self) -> PyResult<()> {
        catch_execution(|| self.executor().epilogue().map_err(map_execution_error))
    }

    #[pyo3(signature=(actions, stdout=None, stderr=None))]
    fn execute(
        &self,
        _py: Python<'_>,
        actions: &Bound<'_, PyAny>,
        stdout: Option<&Bound<'_, PyAny>>,
        stderr: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<()> {
        let actions = actions_from_py(actions)?;
        self.backend
            .set_streams(stream_fd(stdout)?, stream_fd(stderr)?);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.executor().execute(&actions)
        }));
        self.backend.set_streams(None, None);
        match result {
            Ok(result) => result.map_err(map_execution_error),
            Err(payload) => Err(panic_to_py_err(payload)),
        }
    }

    fn clean(&self, initial_step: &str, part_names: Option<Vec<String>>) -> PyResult<()> {
        let step = Step::from_name(initial_step)
            .ok_or_else(|| PyErr::new::<pyo3::exceptions::PyValueError, _>("invalid step"))?;
        catch_execution(|| {
            self.executor()
                .clean(step, part_names.as_deref(), &self.work_dir)
                .map_err(map_execution_error)
        })
    }
}

fn catch_execution<T>(operation: impl FnOnce() -> PyResult<T>) -> PyResult<T> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(operation)) {
        Ok(result) => result,
        Err(payload) => Err(panic_to_py_err(payload)),
    }
}

fn panic_to_py_err(payload: Box<dyn std::any::Any + Send>) -> PyErr {
    let details = if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_string()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "Rust execution panicked".to_string()
    };
    Python::attach(|py| {
        let error = crate::errors::PartsError::from_parts(
            "Rust execution panicked.".to_string(),
            Some(details),
            Some("Report this issue to the maintainers.".to_string()),
        );
        Bound::new(py, error)
            .map(|bound| PyErr::from_value(bound.into_any()))
            .unwrap_or_else(|error| error)
    })
}

fn stream_fd(stream: Option<&Bound<'_, PyAny>>) -> PyResult<Option<i32>> {
    let Some(stream) = stream else {
        return Ok(None);
    };
    if stream.is_none() {
        return Ok(None);
    }
    if let Ok(fd) = stream.extract::<i32>() {
        return Ok(Some(fd));
    }
    Ok(Some(stream.call_method0("fileno")?.extract()?))
}

fn execution_part_from_py(item: &Bound<'_, PyAny>) -> PyResult<PartExecutionData> {
    let name: String = item.getattr("name")?.extract()?;
    let properties = crate::bridge::json_value_from_py(&item.getattr("properties")?)?;
    let part_src_subdir = item.getattr("part_src_subdir")?.extract::<PathBuf>()?;
    let part_build_subdir = item.getattr("part_build_subdir")?.extract::<PathBuf>()?;
    let stage_files = item.getattr("stage_files")?.extract::<Vec<String>>()?;
    let partitions = item.getattr("partitions")?.extract::<Vec<String>>()?;
    let default_partition = item.getattr("default_partition")?.extract::<String>()?;
    let organize_files = item
        .getattr("organize_files")?
        .extract::<BTreeMap<String, String>>()?;
    let mut permissions = Vec::new();
    for permission in item.getattr("permissions")?.try_iter()? {
        let permission = permission?;
        permissions.push(crate::permissions::Permissions {
            path: permission.getattr("path")?.extract()?,
            owner: permission.getattr("owner")?.extract()?,
            group: permission.getattr("group")?.extract()?,
            mode: permission.getattr("mode")?.extract()?,
        });
    }
    Ok(PartExecutionData {
        name,
        properties,
        part_src_subdir,
        part_build_subdir,
        stage_files,
        partitions,
        default_partition,
        organize_files,
        permissions,
        has_overlay: item.getattr("has_overlay")?.extract()?,
        organizes_to_overlay: item.getattr("organizes_to_overlay")?.extract()?,
    })
}

fn actions_from_py(actions: &Bound<'_, PyAny>) -> PyResult<Vec<Action>> {
    let mut result = Vec::new();
    if actions.getattr("part_name").is_ok() {
        result.push(action_from_py(actions)?);
        return Ok(result);
    }
    for action in actions.try_iter()? {
        result.push(action_from_py(&action?)?);
    }
    Ok(result)
}

fn action_from_py(action: &Bound<'_, PyAny>) -> PyResult<Action> {
    let part_name = action.getattr("part_name")?.extract::<String>()?;
    let step_name = action
        .getattr("step")?
        .getattr("name")?
        .extract::<String>()?;
    let step = Step::from_name(&step_name)
        .ok_or_else(|| PyErr::new::<pyo3::exceptions::PyValueError, _>("invalid step"))?;
    let action_type = match action
        .getattr("action_type")?
        .getattr("value")?
        .extract::<i32>()?
    {
        0 => ActionType::Run,
        1 => ActionType::Rerun,
        2 => ActionType::Skip,
        3 => ActionType::Update,
        4 => ActionType::Reapply,
        value => {
            return Err(PyErr::new::<pyo3::exceptions::PyValueError, _>(format!(
                "invalid action type {value}"
            )));
        }
    };
    let reason = action.getattr("reason")?.extract::<Option<String>>()?;
    let properties = action.getattr("properties")?;
    let action_properties = ActionProperties {
        changed_files: properties.getattr("changed_files")?.extract()?,
        changed_dirs: properties.getattr("changed_dirs")?.extract()?,
    };
    let vars = action.getattr("project_vars")?.call_method0("marshal")?;
    let vars = crate::bridge::json_value_from_py(&vars)?;
    let project_vars = crate::project_vars::ProjectVarInfo::from_marshaled(
        &serde_json::Value::Object(vars.into_iter().collect()),
    )
    .unwrap_or_default();
    Ok(Action {
        part_name,
        step,
        action_type,
        reason,
        project_vars,
        properties: action_properties,
    })
}

#[pyclass(unsendable)]
pub struct RustChrootOperation {
    backend: PyLifecycleBackend,
    parts: Vec<PartExecutionData>,
    work_dir: PathBuf,
    base_layer_hash: Option<Vec<u8>>,
    track_stage_packages: bool,
    overlay_enabled: bool,
    build_update: bool,
    stdout_fd: Option<i32>,
    stderr_fd: Option<i32>,
    part_name: String,
    step: Step,
    step_info: Py<PyAny>,
}

impl RustChrootOperation {
    pub fn from_executor(
        executor: &Executor<'_>,
        part_name: &str,
        step: Step,
        step_info: &Py<PyAny>,
    ) -> Self {
        Self {
            backend: PyLifecycleBackend::new(Python::attach(|py| {
                executor
                    .backend
                    .backend_object(py)
                    .expect("Python execution backend")
            })),
            parts: executor.parts.clone(),
            work_dir: executor.work_dir.clone(),
            base_layer_hash: executor.base_layer_hash.clone(),
            track_stage_packages: executor.track_stage_packages,
            overlay_enabled: executor.overlay_enabled,
            build_update: executor.backend.build_update().unwrap_or(false),
            stdout_fd: executor.backend.output_fds().0,
            stderr_fd: executor.backend.output_fds().1,
            part_name: part_name.to_string(),
            step,
            step_info: Python::attach(|py| step_info.clone_ref(py)),
        }
    }
}

#[pymethods]
impl RustChrootOperation {
    fn __call__(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        self.backend.set_streams(self.stdout_fd, self.stderr_fd);
        self.backend
            .set_build_update(self.build_update)
            .map_err(map_execution_error)?;
        let executor = Executor::new(
            &self.backend,
            self.parts.clone(),
            &self.work_dir,
            self.base_layer_hash.clone(),
            self.track_stage_packages,
            self.overlay_enabled,
        );
        let result = executor
            .run_chroot_body(&self.part_name, self.step, &self.step_info)
            .map_err(map_execution_error)?;
        step_contents_to_py(py, &executor, &self.part_name, result)
    }
}

fn step_contents_to_py(
    py: Python<'_>,
    executor: &Executor<'_>,
    part_name: &str,
    result: crate::executor::ChrootResult,
) -> PyResult<Py<PyAny>> {
    let part = executor.part(part_name).expect("chroot part exists");
    let kwargs = PyDict::new(py);
    kwargs.set_item("partitions", &part.partitions)?;
    let contents = py
        .import("craft_parts.executor.step_handler")?
        .getattr("StepContents")?
        .call((), Some(&kwargs))?;
    let mapping = contents.getattr("partitions_contents")?;
    for partition in &part.partitions {
        let (files, directories) = result.0.get(partition).cloned().unwrap_or_default();
        let partition_contents = py
            .import("craft_parts.executor.step_handler")?
            .getattr("StepPartitionContents")?
            .call1((path_set(py, &files)?, path_set(py, &directories)?))?;
        mapping.set_item(partition, partition_contents)?;
    }
    Ok(contents.unbind())
}

fn path_set(py: Python<'_>, paths: &std::collections::BTreeSet<String>) -> PyResult<Py<PyAny>> {
    let path_class = py.import("pathlib")?.getattr("Path")?;
    let mut values = Vec::new();
    for path in paths {
        values.push(path_class.call1((path,))?);
    }
    Ok(pyo3::types::PySet::new(py, values)?.unbind().into())
}

pub fn step_contents_from_py(result: &Py<PyAny>) -> PyResult<crate::executor::ChrootResult> {
    Python::attach(|py| {
        let result = result.bind(py);
        let mapping = result.getattr("partitions_contents")?;
        let mut migrated = BTreeMap::new();
        for item in mapping.cast::<PyDict>()?.items() {
            let (partition, contents) = item.extract::<(String, Py<PyAny>)>()?;
            let contents = contents.bind(py);
            migrated.insert(
                partition,
                (
                    paths_from_py(contents, "files")?,
                    paths_from_py(contents, "dirs")?,
                ),
            );
        }
        Ok((migrated, None))
    })
}

fn paths_from_py(contents: &Bound<'_, PyAny>, attribute: &str) -> PyResult<BTreeSet<String>> {
    let mut paths = BTreeSet::new();
    for path in contents.getattr(attribute)?.try_iter()? {
        paths.insert(path?.to_string());
    }
    Ok(paths)
}

fn exit_status_code(status: &std::process::ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt as _;
        -status.signal().unwrap_or(1)
    }
    #[cfg(not(unix))]
    {
        1
    }
}

fn has_default_failure_marker(stderr: &[u8]) -> bool {
    stderr
        .windows(crate::scriptlets::CRAFTCTL_DEFAULT_FAILED_MARKER.len())
        .any(|window| window == crate::scriptlets::CRAFTCTL_DEFAULT_FAILED_MARKER.as_bytes())
}

fn scrub_default_marker(stderr: &[u8]) -> Vec<u8> {
    let marker = format!("{}\n", crate::scriptlets::CRAFTCTL_DEFAULT_FAILED_MARKER).into_bytes();
    if let Some(position) = stderr
        .windows(marker.len())
        .position(|window| window == marker)
    {
        let mut result = stderr.to_vec();
        result.drain(position..position + marker.len());
        result
    } else {
        stderr.to_vec()
    }
}

fn map_execution_error(error: ExecutionError) -> PyErr {
    match error {
        ExecutionError::Lifecycle(error) => {
            Python::attach(|py| crate::bridge::map_parts_error(py, error))
        }
        ExecutionError::Python(error) => error,
    }
}

fn forward_output(fd: Option<i32>, error: bool, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    if fd == Some(-3) {
        return Ok(());
    }
    if let Some(fd) = fd {
        let borrowed = unsafe { std::os::fd::BorrowedFd::borrow_raw(fd) };
        let mut file = std::fs::File::from(borrowed.try_clone_to_owned()?);
        file.write_all(bytes)
    } else if error {
        std::io::stderr().write_all(bytes)
    } else {
        std::io::stdout().write_all(bytes)
    }
}

fn io_err(error: std::io::Error) -> ExecutionError {
    PartsError::CopyIo {
        message: error.to_string(),
    }
    .into()
}

#[pymodule(submodule)]
pub mod execution {
    #[pymodule_export]
    use super::RustExecutionSession;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn import_python_modules<'py>(py: Python<'py>) -> Bound<'py, PyModule> {
        let importlib = py.import("importlib.util").unwrap();
        let extension_suffix = py
            .import("importlib.machinery")
            .unwrap()
            .getattr("EXTENSION_SUFFIXES")
            .unwrap()
            .extract::<Vec<String>>()
            .unwrap()
            .into_iter()
            .next()
            .unwrap();
        let extension_path = format!(
            "{}/craft_parts/_rs{}",
            env!("CARGO_MANIFEST_DIR"),
            extension_suffix
        );
        let spec = importlib
            .call_method1(
                "spec_from_file_location",
                ("craft_parts._rs", extension_path),
            )
            .unwrap();
        let module = importlib
            .call_method1("module_from_spec", (&spec,))
            .unwrap();
        py.import("sys")
            .unwrap()
            .getattr("modules")
            .unwrap()
            .set_item("craft_parts._rs", &module)
            .unwrap();
        spec.getattr("loader")
            .unwrap()
            .call_method1("exec_module", (&module,))
            .unwrap();
        let sys = py.import("sys").unwrap();
        let version_info = sys.getattr("version_info").unwrap();
        let site_packages = format!(
            "{}/.venv/lib/python{}.{}/site-packages",
            env!("CARGO_MANIFEST_DIR"),
            version_info
                .getattr("major")
                .unwrap()
                .extract::<u8>()
                .unwrap(),
            version_info
                .getattr("minor")
                .unwrap()
                .extract::<u8>()
                .unwrap(),
        );
        let path = sys.getattr("path").unwrap();
        path.call_method1("insert", (0, site_packages)).unwrap();
        path.call_method1("insert", (0, env!("CARGO_MANIFEST_DIR")))
            .unwrap();
        py.import("craft_parts.errors").unwrap()
    }

    #[test]
    fn panics_become_parts_errors_with_details() {
        Python::attach(|py| {
            let error =
                catch_execution(|| -> PyResult<()> { panic!("test panic payload") }).unwrap_err();
            let value = error.value(py);
            assert_eq!(value.get_type().name().unwrap(), "PartsError");
            assert!(
                value
                    .getattr("details")
                    .unwrap()
                    .extract::<String>()
                    .unwrap()
                    .contains("test panic payload")
            );
        });
    }

    #[test]
    fn chroot_step_contents_round_trip() {
        let backend = crate::backend::NullBackend::default();
        let executor = Executor::new(
            &backend,
            vec![PartExecutionData {
                name: "p1".to_string(),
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
            }],
            std::path::Path::new("/tmp"),
            None,
            false,
            false,
        );
        let expected: crate::executor::MigrationResult = [(
            "default".to_string(),
            (
                ["file.txt".to_string()].into_iter().collect(),
                ["dir".to_string()].into_iter().collect(),
            ),
        )]
        .into_iter()
        .collect();
        Python::attach(|py| {
            import_python_modules(py);
            let contents = step_contents_to_py(py, &executor, "p1", (expected.clone(), None))
                .expect("StepContents conversion");
            let actual = step_contents_from_py(&contents).expect("StepContents read-back");
            assert_eq!(actual.0, expected);
        });
    }
}
