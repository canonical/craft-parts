// Part snapshot building.
//
// Ports the Python-side part-snapshot construction
// (`craft_parts.snapshot.PartSnapshot` + `get_part_properties`) to Rust:
// parts arrive as Python `Part` objects and are flattened to plain data
// in one pass per part, removing the per-attribute PyO3 round trips of
// the previous approach.

use std::collections::{BTreeMap, BTreeSet};

use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList};

use crate::bridge::PartSnapshot;
use crate::sequencer::OverlayParams;

/// Extract a `list[str]` attribute from a Python object, treating a
/// missing attribute as empty (mirrors `PartSnapshot`'s optional fields).
fn get_str_list(obj: &Bound<'_, PyAny>, key: &str) -> PyResult<Vec<String>> {
    match obj.getattr(key) {
        Ok(list) => list.extract(),
        Err(_) => Ok(Vec::new()),
    }
}

/// Extract an optional string attribute; a missing attribute or `None`
/// maps to `None`.
fn get_opt_str(obj: &Bound<'_, PyAny>, key: &str) -> Option<String> {
    obj.getattr(key)
        .ok()
        .and_then(|v| v.extract::<Option<String>>().ok())
        .flatten()
}

/// Convert a Python mapping of primitive/JSON-compatible values to a
/// `serde_json` map, mirroring `bridge::json_value_from_py`.
fn json_map_from_py(value: &Bound<'_, PyAny>) -> PyResult<BTreeMap<String, serde_json::Value>> {
    let dict: Bound<'_, PyDict> = value
        .extract()
        .map_err(|_| PyValueError::new_err("properties must be a dict"))?;
    let mut out = BTreeMap::new();
    for (k, v) in dict.iter() {
        let key: String = k.extract()?;
        out.insert(key, scalar_json_from_py(&v)?);
    }
    Ok(out)
}

fn scalar_json_from_py(value: &Bound<'_, PyAny>) -> PyResult<serde_json::Value> {
    if value.is_none() {
        Ok(serde_json::Value::Null)
    } else if let Ok(b) = value.extract::<bool>() {
        Ok(serde_json::Value::Bool(b))
    } else if let Ok(i) = value.extract::<i64>() {
        Ok(serde_json::Value::Number(i.into()))
    } else if value.is_instance_of::<pyo3::types::PyInt>() {
        // Ints outside the signed 64-bit range can't round-trip the
        // planning boundary: serde_json maps them to u64/f64 lossily and
        // the state parser reads them back as lossy floats, so a matching
        // property would never compare equal again. Reject them outright,
        // mirroring Python's _validate_property_values.
        Err(PyValueError::new_err(format!(
            "unsupported property value type: integer {value} is outside \
             the range [-9223372036854775808, 9223372036854775807]"
        )))
    } else if let Ok(f) = value.extract::<f64>() {
        // Non-finite floats are rejected by Python's json.dumps
        // (allow_nan=False); mirror that instead of silently nulling.
        serde_json::Number::from_f64(f)
            .map(serde_json::Value::Number)
            .ok_or_else(|| {
                PyValueError::new_err(format!(
                    "unsupported property value type: float {value} is not JSON-compatible"
                ))
            })
    } else if let Ok(s) = value.extract::<String>() {
        Ok(serde_json::Value::String(s))
    } else if let Ok(list) = value.extract::<Bound<'_, PyList>>() {
        let mut arr = Vec::new();
        for item in list.iter() {
            arr.push(scalar_json_from_py(&item)?);
        }
        Ok(serde_json::Value::Array(arr))
    } else if let Ok(dict) = value.extract::<Bound<'_, PyDict>>() {
        let mut obj = serde_json::Map::new();
        for (k, v) in dict.iter() {
            let key: String = k.extract()?;
            obj.insert(key, scalar_json_from_py(&v)?);
        }
        Ok(serde_json::Value::Object(obj))
    } else {
        Err(PyValueError::new_err(format!(
            "unsupported property value type: {value}"
        )))
    }
}

/// Build the part snapshots for a lifecycle plan from Python `Part`
/// objects, mirroring `build_part_snapshots`.
///
/// The merged properties follow `get_part_properties`: the spec marshal
/// overlaid by the plugin properties marshal, with the project-wide
/// build-slices union applied unconditionally (all parts share one
/// sliced root environment, so any part's slices invalidate every
/// part's build state).
pub fn build_snapshots(part_list: &Bound<'_, PyList>) -> PyResult<Vec<PartSnapshot>> {
    // Project-wide build-slices union: computed once, applied to every
    // part (mirrors `parts.get_build_slices`).
    let mut build_slices: BTreeSet<String> = BTreeSet::new();
    for part in part_list.iter() {
        let spec = part.getattr("spec")?;
        let slices: Vec<String> = get_str_list(&spec, "build_slices")?;
        build_slices.extend(slices);
    }
    let slices_list: Vec<serde_json::Value> = build_slices
        .into_iter()
        .map(serde_json::Value::String)
        .collect();

    let mut out = Vec::new();
    for part in part_list.iter() {
        let name: String = part.getattr("name")?.extract()?;
        let spec = part.getattr("spec")?;
        let plugin_properties = part.getattr("plugin_properties")?;

        // Merged properties: spec.marshal() then plugin marshal overlay,
        // then the build-slices union. marshal() is by_alias.
        let spec_marshal = spec.call_method0("marshal")?;
        let mut properties = json_map_from_py(&spec_marshal)?;
        let plugin_marshal = plugin_properties.call_method0("marshal")?;
        for (k, v) in json_map_from_py(&plugin_marshal)? {
            properties.insert(k, v);
        }
        properties.insert(
            "build-slices".to_string(),
            serde_json::Value::Array(slices_list.clone()),
        );

        let dependencies = get_str_list(&part, "dependencies")?;
        let organizes_to_overlay: bool = part
            .getattr("organizes_to_overlay")
            .and_then(|v| v.extract())
            .unwrap_or(false);
        let has_overlay: bool = part
            .getattr("has_overlay")
            .and_then(|v| v.extract())
            .unwrap_or(false);

        let overlay = OverlayParams {
            overlay_packages: get_str_list(&spec, "overlay_packages")?,
            overlay_recommended_packages: get_str_list(&spec, "overlay_recommended_packages")?,
            overlay_files: get_str_list(&spec, "overlay_files")?,
            overlay_script: get_opt_str(&spec, "overlay_script"),
            override_overlay: get_opt_str(&spec, "override_overlay"),
        };

        out.push(PartSnapshot {
            name,
            properties_json: serde_json::Value::Object(properties.into_iter().collect()),
            organizes_to_overlay,
            has_overlay,
            dependencies,
            plugin_pull_properties: plugin_properties
                .call_method0("get_pull_properties")?
                .extract()?,
            plugin_build_properties: plugin_properties
                .call_method0("get_build_properties")?
                .extract()?,
            overlay,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    // Snapshot construction from Python objects is exercised through the
    // pymodule_export bridge tests in tests/unit/test_rs_lifecycle_bridge.py;
    // pure-Rust unit coverage lives in the ported helpers' callers.
}
