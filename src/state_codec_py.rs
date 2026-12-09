//! PyO3 boundary for the state codec.
//!
//! Exposes the Rust state serialization to Python for the compatibility
//! tests (and, in later phases, for the lifecycle engine's Python-facing
//! API). Functions operate on plain dictionaries matching the state
//! `model_dump()` shape, so the Python tests can round-trip real state
//! objects through Rust without live-object coupling.

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList};

use crate::states::{StepStateData, yaml_value};
use crate::steps::Step;

/// Convert a Python mapping into a `serde_json`-like walkable structure is
/// overkill for the codec: instead, the bridge accepts the state as a
/// YAML *string* (what Python's `state.write()` produces) and returns YAML
/// strings. This keeps the boundary in the exact wire format the plan
/// pins.
fn parse_state_step(step_name: &str) -> PyResult<Step> {
    match step_name.to_ascii_uppercase().as_str() {
        "PULL" => Ok(Step::Pull),
        "OVERLAY" => Ok(Step::Overlay),
        "BUILD" => Ok(Step::Build),
        "STAGE" => Ok(Step::Stage),
        "PRIME" => Ok(Step::Prime),
        other => Err(PyErr::new::<pyo3::exceptions::PyValueError, _>(format!(
            "invalid step {other:?}"
        ))),
    }
}

/// Read a state YAML string (as Python's `yaml.safe_dump(model_dump())`
/// produces) and re-emit it through the Rust codec, validating that the
/// state loads. Returns the re-emitted YAML bytes.
#[pyfunction]
pub fn roundtrip_state_yaml(step: &str, yaml_text: &str) -> PyResult<String> {
    let step = parse_state_step(step)?;
    let parsed = yaml_value::parse_yaml(yaml_text)
        .map_err(PyErr::new::<pyo3::exceptions::PyValueError, _>)?;
    let state = StepStateData::from_yaml_data(step, &parsed)
        .map_err(PyErr::new::<pyo3::exceptions::PyValueError, _>)?;
    Ok(state.to_yaml())
}

/// Parse a state YAML string and return the normalized field values as a
/// Python dict (what the codec understood), for semantic round-trip
/// assertions.
#[pyfunction]
pub fn load_state_yaml<'py>(
    py: Python<'py>,
    step: &str,
    yaml_text: &str,
) -> PyResult<Bound<'py, PyDict>> {
    let step = parse_state_step(step)?;
    let parsed = yaml_value::parse_yaml(yaml_text)
        .map_err(PyErr::new::<pyo3::exceptions::PyValueError, _>)?;
    let state = StepStateData::from_yaml_data(step, &parsed)
        .map_err(PyErr::new::<pyo3::exceptions::PyValueError, _>)?;

    let result = PyDict::new(py);
    let base = state.base();
    result.set_item(
        "partition",
        base.partition.as_deref().into_pyobject(py)?.into_any(),
    )?;
    result.set_item("files", &base.files)?;
    result.set_item("directories", &base.directories)?;
    let partitions = PyDict::new(py);
    for (name, contents) in &base.partitions_contents {
        let pc = PyDict::new(py);
        pc.set_item("files", &contents.files)?;
        pc.set_item("directories", &contents.directories)?;
        partitions.set_item(name, pc)?;
    }
    result.set_item("partitions_contents", partitions)?;
    let pp = PyDict::new(py);
    for (key, value) in &base.part_properties {
        pp.set_item(key, value_to_python(py, value)?)?;
    }
    result.set_item("part_properties", pp)?;
    let po = PyDict::new(py);
    po.set_item("application_name", &base.project_options.application_name)?;
    po.set_item("arch_triplet", &base.project_options.arch_triplet)?;
    po.set_item("target_arch", &base.project_options.target_arch)?;
    po.set_item(
        "project_vars_part_name",
        base.project_options.project_vars_part_name.as_deref(),
    )?;
    let pv_marshaled = base.project_options.project_vars.marshal();
    po.set_item("project_vars", json_to_python(py, &pv_marshaled)?)?;
    result.set_item("project_options", po)?;

    match &state {
        StepStateData::Pull(s) => {
            result.set_item(
                "assets",
                json_to_python(py, &serde_json::Value::Object(s.assets.clone()))?,
            )?;
            result.set_item("outdated_dirs", s.outdated_dirs.clone())?;
            result.set_item("outdated_files", s.outdated_files.clone())?;
        }
        StepStateData::Overlay(_) => {}
        StepStateData::Build(s) => {
            result.set_item(
                "assets",
                json_to_python(py, &serde_json::Value::Object(s.assets.clone()))?,
            )?;
            result.set_item("overlay_hash", s.overlay_hash.clone())?;
        }
        StepStateData::Stage(s) => {
            result.set_item("backstage_files", &s.backstage_files)?;
            result.set_item("backstage_directories", &s.backstage_directories)?;
            result.set_item("overlay_hash", s.overlay_hash.clone())?;
        }
        StepStateData::Prime(s) => {
            result.set_item("dependency_paths", &s.dependency_paths)?;
            result.set_item("primed_stage_packages", &s.primed_stage_packages)?;
        }
    }
    Ok(result)
}

fn value_to_python(py: Python<'_>, value: &crate::yaml_emitter::Value) -> PyResult<Py<PyAny>> {
    match value {
        crate::yaml_emitter::Value::Null => Ok(py.None().into_any()),
        crate::yaml_emitter::Value::Bool(b) => {
            let flag = *b;
            let obj = pyo3::types::PyBool::new(py, flag);
            Ok(obj.to_owned().into_any().unbind())
        }
        crate::yaml_emitter::Value::Int(i) => Ok((*i).into_pyobject(py)?.into_any().unbind()),
        crate::yaml_emitter::Value::Float(f) => Ok((*f).into_pyobject(py)?.into_any().unbind()),
        crate::yaml_emitter::Value::Str(s) => Ok(s.into_pyobject(py)?.into_any().unbind()),
        crate::yaml_emitter::Value::Seq(items) => {
            let list = PyList::empty(py);
            for item in items {
                list.append(value_to_python(py, item)?)?;
            }
            Ok(list.into_any().unbind())
        }
        crate::yaml_emitter::Value::Map(entries) => {
            let dict = PyDict::new(py);
            for (key, item) in entries {
                dict.set_item(key, value_to_python(py, item)?)?;
            }
            Ok(dict.into_any().unbind())
        }
        crate::yaml_emitter::Value::Set(items) => {
            let list = PyList::empty(py);
            for item in items {
                list.append(item.into_pyobject(py)?.into_any())?;
            }
            Ok(list.into_any().unbind())
        }
    }
}

fn json_to_python(py: Python<'_>, value: &serde_json::Value) -> PyResult<Py<PyAny>> {
    match value {
        serde_json::Value::Null => Ok(py.None().into_any()),
        serde_json::Value::Bool(b) => {
            let flag = *b;
            let obj = pyo3::types::PyBool::new(py, flag);
            Ok(obj.to_owned().into_any().unbind())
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
                list.append(json_to_python(py, item)?)?;
            }
            Ok(list.into_any().unbind())
        }
        serde_json::Value::Object(map) => {
            let dict = PyDict::new(py);
            for (key, item) in map {
                dict.set_item(key, json_to_python(py, item)?)?;
            }
            Ok(dict.into_any().unbind())
        }
    }
}

/// The Python-facing state codec submodule (`craft_parts._rs.state_codec`).
#[pymodule(submodule)]
pub mod state_codec {
    #[pymodule_export]
    use super::load_state_yaml;
    #[pymodule_export]
    use super::roundtrip_state_yaml;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project_vars::ProjectOptions;

    #[test]
    fn roundtrip_preserves_semantics() {
        let yaml_text = "assets: {}\ndirectories: !!set {}\nfiles: !!set {}\noutdated_dirs:\n- src/old\noutdated_files: null\npart_properties:\n  plugin: nil\npartition: null\npartitions_contents: {}\nproject_options:\n  application_name: test\n  arch_triplet: ''\n  project_vars: {}\n  project_vars_part_name: null\n  target_arch: amd64\n";
        let reparsed = roundtrip_state_yaml("PULL", yaml_text).expect("roundtrip");
        let state_parsed = yaml_value::parse_yaml(&reparsed).expect("reparse");
        let state = StepStateData::from_yaml_data(Step::Pull, &state_parsed).expect("valid");
        if let StepStateData::Pull(pull) = state {
            assert_eq!(pull.outdated_dirs, Some(vec!["src/old".to_string()]));
            assert_eq!(pull.outdated_files, None);
        } else {
            panic!("wrong kind");
        }
    }

    #[test]
    fn project_options_round_trip() {
        let opts = ProjectOptions::default();
        let value = opts.marshal();
        let yaml = crate::yaml_emitter::to_yaml(&value);
        assert!(yaml.contains("project_vars: {}\n"));
    }
}
