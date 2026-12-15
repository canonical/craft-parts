//! PyO3 bridge for the lifecycle engine's public planning API.
//!
//! Phase 5: LifecycleManager-facing entry points. `plan_actions` takes a
//! plain-data snapshot of the project (parts, states, options) and returns
//! the planned `Action` list, converted to Python `Action`/`ActionType`
//! objects at the caller. The Python LifecycleManager builds the
//! snapshot; live plugin/source operations stay behind LifecycleBackend.

use pyo3::exceptions::PyValueError;

use pyo3::prelude::*;
use pyo3::types::PyList;

use crate::actions::Action;
use crate::lifecycle_error::PartsError;
use crate::sequencer::{OverlayParams, Sequencer, SequencerPart};
use crate::state_manager::PartStateInfo;
use crate::steps::Step;

/// Per-plan-call source outdatedness (part → (files, dirs)).
type SourceOutdatedMap = std::collections::BTreeMap<String, (Vec<String>, Vec<String>)>;
type StateFingerprintMap = std::collections::BTreeMap<(String, Step), (u128, String)>;

struct PlannerSession {
    sequencer: Sequencer,
    state_files: StateFingerprintMap,
}

thread_local! {
    static SEQUENCER_CACHE: std::cell::RefCell<std::collections::BTreeMap<String, PlannerSession>> =
        const { std::cell::RefCell::new(std::collections::BTreeMap::new()) };
}

/// A single part's planning snapshot from Python.
#[derive(Clone)]
pub struct PartSnapshot {
    pub name: String,
    /// The MERGED part properties (spec.marshal() + plugin marshal +
    /// build-slices union), mirroring get_part_properties.
    pub properties_json: serde_json::Value,
    pub organizes_to_overlay: bool,
    pub has_overlay: bool,
    pub dependencies: Vec<String>,
    pub plugin_pull_properties: Vec<String>,
    pub plugin_build_properties: Vec<String>,
    pub overlay: OverlayParams,
}

impl PartSnapshot {
    fn to_sequencer_part(&self) -> SequencerPart {
        let properties: std::collections::BTreeMap<String, serde_json::Value> = self
            .properties_json
            .as_object()
            .map(|obj| obj.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default();
        let plugin_properties = [
            ("pull".to_string(), self.plugin_pull_properties.clone()),
            ("build".to_string(), self.plugin_build_properties.clone()),
        ]
        .into_iter()
        .collect();
        SequencerPart {
            name: self.name.clone(),
            organizes_to_overlay: self.organizes_to_overlay,
            has_overlay: self.has_overlay,
            overlay_params: self.overlay.clone(),
            part_state: PartStateInfo {
                name: self.name.clone(),
                properties,
                plugin_properties,
                dependencies: self.dependencies.clone(),
                organizes_to_overlay: self.organizes_to_overlay,
                has_overlay: self.has_overlay,
            },
        }
    }
}

fn source_check(source_map: SourceOutdatedMap) -> crate::sequencer::SourceCheck {
    Box::new(move |part_name| source_map.get(part_name).cloned())
}

/// The snapshot entry point: plan actions for a project snapshot.
#[pyfunction(signature = (
    parts,
    target_step,
    project_vars_part_name,
    project_vars,
    state_files,
    overlay_enabled,
    rerun = false,
    part_names = None,
    base_layer_hash = None,
    state_dir = None,
    source_specs = None,
    session_id = ""
))]
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub fn plan_actions(
    py: Python<'_>,
    parts: &Bound<'_, PyList>,
    target_step: &str,
    project_vars_part_name: Option<&str>,
    project_vars: &str,
    state_files: Vec<(String, String, String, i64)>, // (part, step, yaml, mtime_ns)
    overlay_enabled: bool,
    rerun: bool,
    part_names: Option<Vec<String>>,
    base_layer_hash: Option<Vec<u8>>,
    state_dir: Option<String>,
    source_specs: Option<
        Vec<(String, String, Option<String>, Vec<String>)>, // (part, source, source_type, ignore)
    >,
    session_id: &str,
) -> PyResult<Vec<pyo3::Py<pyo3::PyAny>>> {
    let target = Step::from_name(target_step)
        .ok_or_else(|| PyValueError::new_err(format!("invalid step {target_step:?}")))?;

    // Convert parts (list of snapshot dicts) into SequencerParts.
    let mut sequencer_parts: Vec<SequencerPart> = Vec::new();
    for item in parts.iter() {
        let part = part_snapshot_from_py(&item)?;
        sequencer_parts.push(part.to_sequencer_part());
    }

    // Project vars JSON -> ProjectVarInfo via the states module's parser.
    let vars_json: serde_json::Value = serde_json::from_str(project_vars)
        .map_err(|err| PyValueError::new_err(format!("invalid project vars: {err}")))?;
    let options = crate::project_vars::ProjectOptions {
        project_vars_part_name: project_vars_part_name.map(str::to_string),
        project_vars: crate::project_vars::ProjectVarInfo::from_marshaled(&vars_json)
            .unwrap_or_default(),
        ..Default::default()
    };

    // State files: (part_name, step_name, yaml_text, mtime_ns) 4-tuples.
    // Python may pass them explicitly (tests); production callers pass a
    // state_dir and the files are collected here.
    let state_files = if state_files.is_empty() {
        if let Some(dir) = &state_dir {
            collect_state_files(dir)?
        } else {
            state_files
        }
    } else {
        state_files
    };
    let mut state_specs: Vec<(
        String,
        Step,
        std::path::PathBuf,
        std::time::SystemTime,
        String,
    )> = Vec::new();
    let mut fingerprints = StateFingerprintMap::new();
    for (part_name, step_name, yaml_text, mtime_ns) in state_files {
        let Some(step) = Step::from_name(&step_name) else {
            return Err(PyValueError::new_err(format!(
                "invalid step in state file list: {step_name:?}"
            )));
        };
        let mtime = std::time::UNIX_EPOCH + std::time::Duration::from_nanos(mtime_ns.max(0) as u64);
        fingerprints.insert(
            (part_name.clone(), step),
            (
                crate::state_manager::systemtime_nanos(&mtime),
                yaml_text.clone(),
            ),
        );
        state_specs.push((part_name, step, std::path::PathBuf::new(), mtime, yaml_text));
    }

    // Source outdatedness: computed here from the source specs (local
    // sources only).
    let outdated: Vec<(String, Vec<String>, Vec<String>)> = match (&source_specs, &state_dir) {
        (Some(specs), Some(dir)) => compute_source_outdated(dir, specs.clone())?,
        _ => Vec::new(),
    };
    let source_map: std::collections::BTreeMap<String, (Vec<String>, Vec<String>)> = outdated
        .into_iter()
        .map(|(name, files, dirs)| (name, (files, dirs)))
        .collect();

    let cache_key = if session_id.is_empty() {
        state_dir.clone().unwrap_or_default()
    } else {
        session_id.to_string()
    };
    let cached = SEQUENCER_CACHE.with(|cache| cache.borrow_mut().remove(&cache_key));
    let mut session = match cached {
        Some(session) => {
            let mut session = session;
            session
                .sequencer
                .refresh(sequencer_parts, options, source_check(source_map))
                .map_err(|err| map_parts_error(py, err))?;
            for (part_name, step, _path, mtime, yaml_text) in &state_specs {
                let key = (part_name.clone(), *step);
                let fingerprint = (
                    crate::state_manager::systemtime_nanos(mtime),
                    yaml_text.clone(),
                );
                if session.state_files.get(&key) != Some(&fingerprint) {
                    session
                        .sequencer
                        .reload_state_file(part_name, *step, *mtime, yaml_text)
                        .map_err(|err| map_parts_error(py, err))?;
                }
            }
            session
        }
        None => PlannerSession {
            sequencer: Sequencer::new(
                sequencer_parts,
                options,
                &state_specs,
                base_layer_hash,
                overlay_enabled,
                source_check(source_map),
            )
            .map_err(|err| map_parts_error(py, err))?,
            state_files: StateFingerprintMap::new(),
        },
    };

    // Load stored layer hashes for overlay planning (parts/<name>/state/
    // layer_hash under state_dir).
    if let Some(state_dir) = &state_dir {
        for name in session.sequencer.part_names() {
            let hash = crate::sequencer::load_layer_hash_file(
                &name,
                &std::path::Path::new(state_dir)
                    .join("parts")
                    .join(&name)
                    .join("state"),
            );
            session.sequencer.set_layer_hash(&name, hash);
        }
    }

    let actions = session
        .sequencer
        .plan(target, part_names.as_deref(), rerun)
        .map_err(|err| map_parts_error(py, err))?;

    session.state_files = fingerprints;
    SEQUENCER_CACHE.with(|cache| {
        cache.borrow_mut().insert(cache_key, session);
    });

    // Convert to Python Action objects with one shared class context.
    let ctx = ActionContext::new(py)?;
    let mut py_actions = Vec::new();
    for action in actions {
        py_actions.push(action_to_py(py, action, &ctx)?);
    }
    Ok(py_actions)
}

#[pyfunction]
pub fn invalidate_session(session_id: &str) {
    SEQUENCER_CACHE.with(|cache| {
        cache.borrow_mut().remove(session_id);
    });
}

pub(crate) fn map_parts_error(py: Python<'_>, err: PartsError) -> PyErr {
    match build_python_error(py, err) {
        Ok(error) => error,
        Err(error) => error,
    }
}

fn build_python_error(py: Python<'_>, err: PartsError) -> PyResult<PyErr> {
    if let PartsError::CopyIo { message } | PartsError::CopyLink { message } = &err {
        return Ok(pyo3::exceptions::PyOSError::new_err(message.clone()));
    }
    let error_class = py
        .import("craft_parts.errors")?
        .getattr(err.python_class())?;
    let kwargs = pyo3::types::PyDict::new(py);
    match err {
        PartsError::SortParts(inner) => Ok(map_parts_error(py, *inner)),
        PartsError::DependencyCycle { part_names } => {
            kwargs.set_item("part_names", part_names)?;
            Ok(PyErr::from_value(error_class.call((), Some(&kwargs))?))
        }
        PartsError::Feature { message, details } => {
            kwargs.set_item("message", message)?;
            kwargs.set_item("details", details)?;
            Ok(PyErr::from_value(error_class.call((), Some(&kwargs))?))
        }
        PartsError::InvalidPartName { part_name } => {
            Ok(PyErr::from_value(error_class.call1((part_name,))?))
        }
        PartsError::Fileset { name, message } => {
            kwargs.set_item("name", name)?;
            kwargs.set_item("message", message)?;
            Ok(PyErr::from_value(error_class.call((), Some(&kwargs))?))
        }
        PartsError::FileCopyNotFound { message } => {
            Ok(PyErr::from_value(error_class.call1((message,))?))
        }
        PartsError::CopyTree { message } => Ok(PyErr::from_value(error_class.call1((message,))?)),
        PartsError::CopyIo { message } | PartsError::CopyLink { message } => {
            Ok(pyo3::exceptions::PyOSError::new_err(message))
        }
        PartsError::Organize { part_name, message } => {
            kwargs.set_item("part_name", part_name)?;
            kwargs.set_item("message", message)?;
            Ok(PyErr::from_value(error_class.call((), Some(&kwargs))?))
        }
        PartsError::InvalidAction { message } => {
            Ok(PyErr::from_value(error_class.call1((message,))?))
        }
        PartsError::BuildSlicesEnvironment => Ok(PyErr::from_value(error_class.call((), None)?)),
        PartsError::ScriptletRun {
            part_name,
            scriptlet_name,
            exit_code,
            stderr,
        } => {
            kwargs.set_item("part_name", part_name)?;
            kwargs.set_item("scriptlet_name", scriptlet_name)?;
            kwargs.set_item("exit_code", exit_code)?;
            kwargs.set_item("stderr", pyo3::types::PyBytes::new(py, stderr.as_slice()))?;
            Ok(PyErr::from_value(error_class.call((), Some(&kwargs))?))
        }
        PartsError::PluginBuild {
            part_name,
            plugin_name,
            stderr,
        } => {
            kwargs.set_item("part_name", part_name)?;
            kwargs.set_item("plugin_name", plugin_name)?;
            kwargs.set_item("stderr", pyo3::types::PyBytes::new(py, stderr.as_slice()))?;
            Ok(PyErr::from_value(error_class.call((), Some(&kwargs))?))
        }
        PartsError::PluginPull { part_name } => {
            kwargs.set_item("part_name", part_name)?;
            Ok(PyErr::from_value(error_class.call((), Some(&kwargs))?))
        }
        PartsError::PartFilesConflict {
            part_name,
            other_part_name,
            conflicting_files,
            partition,
        } => {
            kwargs.set_item("part_name", part_name)?;
            kwargs.set_item("other_part_name", other_part_name)?;
            kwargs.set_item("conflicting_files", python_paths(py, conflicting_files)?)?;
            kwargs.set_item("partition", partition)?;
            Ok(PyErr::from_value(error_class.call((), Some(&kwargs))?))
        }
        PartsError::OverlayStageConflict {
            part_name,
            overlay_part_name,
            conflicting_files,
            partition,
        } => {
            kwargs.set_item("part_name", part_name)?;
            kwargs.set_item("overlay_part_name", overlay_part_name)?;
            kwargs.set_item("conflicting_files", python_paths(py, conflicting_files)?)?;
            kwargs.set_item("partition", partition)?;
            Ok(PyErr::from_value(error_class.call((), Some(&kwargs))?))
        }
    }
}

fn python_paths<'py>(py: Python<'py>, paths: Vec<String>) -> PyResult<Bound<'py, PyList>> {
    let path_class = py.import("pathlib")?.getattr("Path")?;
    let result = PyList::empty(py);
    for path in paths {
        result.append(path_class.call1((path,))?)?;
    }
    Ok(result)
}

/// Per-plan Python class lookups for converting returned actions.
///
/// Importing the classes once per `plan_actions()` call avoids re-importing
/// `craft_parts.actions`, `craft_parts.steps`, and `craft_parts.infos` for
/// every returned action, without extending the lookups' lifetime beyond
/// the call (which would need GIL-scoped global storage).
struct ActionContext<'py> {
    action_cls: Bound<'py, PyAny>,
    action_type_cls: Bound<'py, PyAny>,
    step_cls: Bound<'py, PyAny>,
    props_cls: Bound<'py, PyAny>,
    project_var_cls: Bound<'py, PyAny>,
}

impl ActionContext<'_> {
    fn new(py: Python<'_>) -> PyResult<ActionContext<'_>> {
        let actions = py.import("craft_parts.actions")?;
        let steps = py.import("craft_parts.steps")?;
        let infos = py.import("craft_parts.infos")?;
        Ok(ActionContext {
            action_cls: actions.getattr("Action")?,
            action_type_cls: actions.getattr("ActionType")?,
            step_cls: steps.getattr("Step")?,
            props_cls: actions.getattr("ActionProperties")?,
            project_var_cls: infos.getattr("ProjectVarInfo")?,
        })
    }
}

fn action_to_py(
    py: Python<'_>,
    action: Action,
    ctx: &ActionContext<'_>,
) -> PyResult<pyo3::Py<pyo3::PyAny>> {
    // Step is an IntEnum: construct from its integer value.
    let py_step = ctx.step_cls.call((action.step as i32,), None)?;
    // ActionType is an IntEnum: construct from its integer value.
    let py_action_type = ctx
        .action_type_cls
        .call((action.action_type as i32,), None)?;
    let project_vars = project_vars_to_py(py, &ctx.project_var_cls, &action.project_vars)?;
    let properties = {
        let props_kwargs = pyo3::types::PyDict::new(py);
        if let Some(changed_files) = action.properties.changed_files {
            props_kwargs.set_item("changed_files", changed_files)?;
        } else {
            props_kwargs.set_item("changed_files", py.None())?;
        }
        if let Some(changed_dirs) = action.properties.changed_dirs {
            props_kwargs.set_item("changed_dirs", changed_dirs)?;
        } else {
            props_kwargs.set_item("changed_dirs", py.None())?;
        }
        ctx.props_cls.call((), Some(&props_kwargs))?
    };
    // Construct the frozen dataclass directly with all field values, the
    // equivalent of the previous build-then-`dataclasses.replace` dance.
    let kwargs = pyo3::types::PyDict::new(py);
    kwargs.set_item("reason", action.reason.clone())?;
    kwargs.set_item("project_vars", &project_vars)?;
    kwargs.set_item("properties", properties)?;
    let py_action = ctx
        .action_cls
        .call((action.part_name, py_step, py_action_type), Some(&kwargs))?;
    Ok(py_action.into())
}

fn project_vars_to_py(
    py: Python<'_>,
    cls: &Bound<'_, PyAny>,
    info: &crate::project_vars::ProjectVarInfo,
) -> PyResult<pyo3::Py<pyo3::PyAny>> {
    let marshaled = info.marshal().to_string();
    let unmarshal = cls.getattr("unmarshal")?;
    let data: serde_json::Value = serde_json::from_str(&marshaled)
        .map_err(|err| PyValueError::new_err(format!("project vars: {err}")))?;
    let py_data = json_to_py(py, &data)?;
    unmarshal.call((py_data,), None).map(Into::into)
}

pub(crate) fn json_to_py(
    py: Python<'_>,
    value: &serde_json::Value,
) -> PyResult<pyo3::Py<pyo3::PyAny>> {
    match value {
        serde_json::Value::Null => Ok(py.None()),
        serde_json::Value::Bool(b) => {
            let flag = *b;
            let borrowed = pyo3::types::PyBool::new(py, flag);
            let owned: pyo3::Bound<'_, pyo3::types::PyBool> = borrowed.to_owned();
            Ok(owned.into_any().unbind())
        }
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(i.into_pyobject(py)?.into_any().unbind())
            } else {
                Ok(n.as_f64()
                    .unwrap_or(0.0)
                    .into_pyobject(py)?
                    .into_any()
                    .unbind())
            }
        }
        serde_json::Value::String(s) => Ok(s.into_pyobject(py)?.into_any().unbind()),
        serde_json::Value::Array(items) => {
            let list = PyList::empty(py);
            for item in items {
                list.append(json_to_py(py, item)?)?;
            }
            Ok(list.into_any().unbind())
        }
        serde_json::Value::Object(map) => {
            let dict = pyo3::types::PyDict::new(py);
            for (k, v) in map {
                dict.set_item(k, json_to_py(py, v)?)?;
            }
            Ok(dict.into_any().unbind())
        }
    }
}

pub(crate) fn json_value_from_py(
    value: &Bound<'_, PyAny>,
) -> PyResult<std::collections::BTreeMap<String, serde_json::Value>> {
    // Expect a mapping of primitive JSON-compatible values.
    let dict: Bound<'_, pyo3::types::PyDict> = value
        .extract()
        .map_err(|_| PyValueError::new_err("properties must be a dict"))?;
    let mut out = std::collections::BTreeMap::new();
    for (k, v) in dict.iter() {
        let key: String = k.extract()?;
        out.insert(key, scalar_json_from_py(&v)?);
    }
    Ok(out)
}

fn scalar_json_from_py(value: &Bound<'_, PyAny>) -> PyResult<serde_json::Value> {
    use pyo3::types::PyAnyMethods;
    if value.is_none() {
        Ok(serde_json::Value::Null)
    } else if let Ok(b) = value.extract::<bool>() {
        Ok(serde_json::Value::Bool(b))
    } else if let Ok(i) = value.extract::<i64>() {
        Ok(serde_json::Value::Number(i.into()))
    } else if let Ok(s) = value.extract::<String>() {
        Ok(serde_json::Value::String(s))
    } else if let Ok(list) = value.extract::<Bound<'_, pyo3::types::PyList>>() {
        let mut arr = Vec::new();
        for item in list.iter() {
            arr.push(scalar_json_from_py(&item)?);
        }
        Ok(serde_json::Value::Array(arr))
    } else if let Ok(dict) = value.extract::<Bound<'_, pyo3::types::PyDict>>() {
        let mut obj = serde_json::Map::new();
        for (k, v) in dict.iter() {
            let key: String = k.extract()?;
            obj.insert(key, scalar_json_from_py(&v)?);
        }
        Ok(serde_json::Value::Object(obj))
    } else if let Ok(s) = value.extract::<String>() {
        // Multi-line and other exotic str subclasses extract as strings.
        Ok(serde_json::Value::String(s))
    } else {
        Err(PyValueError::new_err(format!(
            "unsupported property value type: {value}"
        )))
    }
}

fn part_snapshot_from_py(item: &Bound<'_, PyAny>) -> PyResult<PartSnapshot> {
    let get_str_list = |key: &str| -> PyResult<Vec<String>> {
        match item.getattr(key) {
            Ok(list) => {
                let result: Vec<String> = list.extract()?;
                Ok(result)
            }
            Err(_) => Ok(vec![]),
        }
    };
    let name: String = item.getattr("name")?.extract()?;
    // Properties arrive as one JSON string serialized Python-side; parse it
    // once here instead of walking Python values attribute-by-attribute.
    let properties_str: String = item
        .getattr("properties_json")?
        .extract()
        .map_err(|_| PyValueError::new_err("properties_json must be a string"))?;
    let properties_value: serde_json::Value = serde_json::from_str(&properties_str)
        .map_err(|err| PyValueError::new_err(format!("invalid properties JSON: {err}")))?;
    let properties: std::collections::BTreeMap<String, serde_json::Value> = match properties_value {
        serde_json::Value::Object(map) => map.into_iter().collect(),
        _ => {
            return Err(PyValueError::new_err(
                "part snapshot properties must be a JSON object",
            ));
        }
    };
    let organizes_to_overlay: bool = item
        .getattr("organizes_to_overlay")
        .and_then(|v| v.extract())
        .unwrap_or(false);
    let has_overlay: bool = item
        .getattr("has_overlay")
        .and_then(|v| v.extract())
        .unwrap_or(false);
    let dependencies = get_str_list("dependencies")?;
    let plugin_pull_properties = get_str_list("plugin_pull_properties")?;
    let plugin_build_properties = get_str_list("plugin_build_properties")?;

    let overlay_packages = get_str_list("overlay_packages")?;
    let overlay_recommended_packages = get_str_list("overlay_recommended_packages")?;
    let overlay_files = get_str_list("overlay_files")?;
    let overlay_script: Option<String> = item
        .getattr("overlay_script")
        .and_then(|v| v.extract())
        .ok();
    let override_overlay: Option<String> = item
        .getattr("override_overlay")
        .and_then(|v| v.extract())
        .ok();

    Ok(PartSnapshot {
        name,
        properties_json: serde_json::Value::Object(properties.into_iter().collect()),
        organizes_to_overlay,
        has_overlay,
        dependencies,
        plugin_pull_properties,
        plugin_build_properties,
        overlay: OverlayParams {
            overlay_packages,
            overlay_recommended_packages,
            overlay_files,
            overlay_script,
            override_overlay,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_converts_to_sequencer_part() {
        let snapshot = PartSnapshot {
            name: "p1".to_string(),
            properties_json: serde_json::json!({"plugin": "nil"}),
            organizes_to_overlay: false,
            has_overlay: false,
            dependencies: vec![],
            plugin_pull_properties: vec![],
            plugin_build_properties: vec![],
            overlay: OverlayParams::default(),
        };
        let part = snapshot.to_sequencer_part();
        assert_eq!(part.name, "p1");
        assert_eq!(
            part.part_state.properties.get("plugin"),
            Some(&serde_json::json!("nil"))
        );
    }

    fn import_python_errors<'py>(py: Python<'py>) -> Bound<'py, PyModule> {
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
        let sys = py.import("sys").unwrap();
        sys.getattr("modules")
            .unwrap()
            .set_item("craft_parts._rs", &module)
            .unwrap();
        spec.getattr("loader")
            .unwrap()
            .call_method1("exec_module", (&module,))
            .unwrap();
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

    fn assert_error_matches(
        actual: &Bound<'_, pyo3::exceptions::PyBaseException>,
        expected: &Bound<'_, PyAny>,
        attributes: &[&str],
    ) {
        assert!(actual.is_instance(&expected.get_type()).unwrap());
        assert_eq!(
            actual.str().unwrap().to_string_lossy(),
            expected.str().unwrap().to_string_lossy()
        );
        for attribute in attributes {
            assert_eq!(
                actual
                    .getattr(attribute)
                    .unwrap()
                    .repr()
                    .unwrap()
                    .to_string_lossy(),
                expected
                    .getattr(attribute)
                    .unwrap()
                    .repr()
                    .unwrap()
                    .to_string_lossy(),
                "mismatched {attribute}"
            );
        }
    }

    #[test]
    fn mapped_conflict_error_preserves_constructor_attributes() {
        Python::attach(|py| {
            use pyo3::types::{PyDict, PyList};

            let errors = import_python_errors(py);
            let path_class = py.import("pathlib").unwrap().getattr("Path").unwrap();
            let files = PyList::empty(py);
            for name in ["file1", "file2"] {
                files.append(path_class.call1((name,)).unwrap()).unwrap();
            }
            let kwargs = PyDict::new(py);
            kwargs.set_item("part_name", "foo").unwrap();
            kwargs.set_item("other_part_name", "bar").unwrap();
            kwargs.set_item("conflicting_files", files).unwrap();
            kwargs.set_item("partition", "test").unwrap();
            let expected = errors
                .getattr("PartFilesConflict")
                .unwrap()
                .call((), Some(&kwargs))
                .unwrap();
            let error = map_parts_error(
                py,
                PartsError::PartFilesConflict {
                    part_name: "foo".to_string(),
                    other_part_name: "bar".to_string(),
                    conflicting_files: vec!["file1".to_string(), "file2".to_string()],
                    partition: Some("test".to_string()),
                },
            );

            assert_error_matches(
                error.value(py),
                &expected,
                &[
                    "brief",
                    "details",
                    "resolution",
                    "part_name",
                    "other_part_name",
                    "conflicting_files",
                    "partition",
                ],
            );
        });
    }

    #[test]
    fn mapped_scriptlet_error_preserves_constructor_attributes() {
        Python::attach(|py| {
            use pyo3::types::{PyBytes, PyDict};

            let errors = import_python_errors(py);
            let kwargs = PyDict::new(py);
            kwargs.set_item("part_name", "foo").unwrap();
            kwargs.set_item("scriptlet_name", "override-build").unwrap();
            kwargs.set_item("exit_code", 42).unwrap();
            kwargs
                .set_item("stderr", PyBytes::new(py, b"first\n+ command\nfailure"))
                .unwrap();
            let expected = errors
                .getattr("ScriptletRunError")
                .unwrap()
                .call((), Some(&kwargs))
                .unwrap();
            let error = map_parts_error(
                py,
                PartsError::ScriptletRun {
                    part_name: "foo".to_string(),
                    scriptlet_name: "override-build".to_string(),
                    exit_code: 42,
                    stderr: b"first\n+ command\nfailure".to_vec(),
                },
            );

            assert_error_matches(
                error.value(py),
                &expected,
                &[
                    "brief",
                    "details",
                    "resolution",
                    "part_name",
                    "scriptlet_name",
                    "exit_code",
                    "stderr",
                ],
            );
        });
    }

    #[test]
    fn mapped_io_error_uses_builtin_os_error() {
        Python::attach(|py| {
            import_python_errors(py);
            let expected = py
                .import("builtins")
                .unwrap()
                .getattr("OSError")
                .unwrap()
                .call1(("io failed",))
                .unwrap();
            let error = map_parts_error(
                py,
                PartsError::CopyIo {
                    message: "io failed".to_string(),
                },
            );

            assert_error_matches(error.value(py), &expected, &["args"]);
        });
    }

    #[test]
    fn collect_state_files_empty_dir() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(
            collect_state_files(dir.path().to_str().expect("utf8"))
                .expect("collect")
                .is_empty()
        );
    }

    #[test]
    fn collect_state_files_missing_dir() {
        assert!(
            collect_state_files("/nonexistent-path-for-test")
                .expect("collect")
                .is_empty()
        );
    }

    #[test]
    fn collect_state_files_finds_states() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state_dir = dir.path().join("parts").join("p1").join("state");
        std::fs::create_dir_all(&state_dir).expect("mkdir");
        std::fs::write(state_dir.join("pull"), "part-properties: {}\n").expect("write");
        std::fs::write(state_dir.join("build"), "part-properties: {}\n").expect("write");
        // A non-step file must be ignored.
        std::fs::write(state_dir.join("layer_hash"), "abcd").expect("write");

        let collected = collect_state_files(dir.path().to_str().expect("utf8")).expect("collect");
        let mut steps: Vec<&str> = collected
            .iter()
            .map(|(_, step, _, _)| step.as_str())
            .collect();
        steps.sort();
        assert_eq!(steps, vec!["BUILD", "PULL"]);
        assert!(
            collected
                .iter()
                .all(|(_, _, yaml, _)| yaml.contains("part-properties"))
        );
        assert!(collected.iter().all(|(_, _, _, mtime)| *mtime > 0));
    }
}

/// Collect (part_name, step_name, yaml_text, mtime_ns) for every on-disk
/// state file under `<state_dir>/parts/<part>/state/<step>`, replacing the
/// former Python-side collector.
#[pyfunction]
pub fn collect_state_files(state_dir: &str) -> PyResult<Vec<(String, String, String, i64)>> {
    let parts_dir = std::path::Path::new(state_dir).join("parts");
    let mut out: Vec<(String, String, String, i64)> = Vec::new();
    if !parts_dir.is_dir() {
        return Ok(out);
    }

    let entries = std::fs::read_dir(&parts_dir).map_err(|err| {
        PyValueError::new_err(format!("cannot read {}: {err}", parts_dir.display()))
    })?;
    for part_dir in entries {
        let part_dir = part_dir.map_err(|err| PyValueError::new_err(format!("readdir: {err}")))?;
        let state_dir = part_dir.path().join("state");
        if !state_dir.is_dir() {
            continue;
        }
        for step in Step::all() {
            let path = state_dir.join(step.state_file_name());
            if !path.is_file() {
                continue;
            }
            let yaml_text = std::fs::read_to_string(&path).map_err(|err| {
                PyValueError::new_err(format!("cannot read {}: {err}", path.display()))
            })?;
            let mtime_ns = path
                .metadata()
                .map_err(|err| PyValueError::new_err(format!("stat {}: {err}", path.display())))?
                .modified()
                .map_err(|err| PyValueError::new_err(format!("mtime {}: {err}", path.display())))?
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos() as i64)
                .unwrap_or(0);
            out.push((
                part_dir.file_name().to_string_lossy().to_string(),
                step.name().to_string(),
                yaml_text,
                mtime_ns,
            ));
        }
    }
    Ok(out)
}

/// Per-part source outdatedness result (part → (files, dirs)).
type SourceOutdatedList = Vec<(String, Vec<String>, Vec<String>)>;

/// Compute per-part source outdatedness for local sources, mirroring the
/// `LocalSource.check_if_outdated` walk. Receives the raw source specs
/// (part name, source string, source type, ignore patterns) plus the
/// work dir, and returns one `(part_name, files, dirs)` triple per part
/// whose source changed. Sources whose handler doesn't support update
/// checks are omitted, mirroring `SourceUpdateUnsupported` suppression.
#[pyfunction]
#[pyo3(signature = (work_dir, source_specs))]
pub fn compute_source_outdated(
    work_dir: &str,
    source_specs: Vec<(String, String, Option<String>, Vec<String>)>, // (part_name, source, source_type, ignore_patterns)
) -> PyResult<SourceOutdatedList> {
    let mut out = Vec::new();
    for (part_name, source, source_type, ignore_patterns) in source_specs {
        let spec = crate::source_check::SourceSpec {
            part_name,
            source,
            source_type,
            ignore_patterns,
        };
        if let Some(contents) =
            crate::source_check::source_outdated_for_part(std::path::Path::new(work_dir), &spec)
            && (!contents.files.is_empty() || !contents.dirs.is_empty())
        {
            // Python only records a part when `check_if_outdated` returned
            // true; an empty walk result means "not outdated".
            out.push((spec.part_name, contents.files, contents.dirs));
        }
    }
    Ok(out)
}

/// The Python-facing lifecycle bridge submodule
/// (`craft_parts._rs.lifecycle`).
#[pymodule(submodule)]
pub mod lifecycle {
    #[pymodule_export]
    use super::{collect_state_files, compute_source_outdated, invalidate_session, plan_actions};
}
