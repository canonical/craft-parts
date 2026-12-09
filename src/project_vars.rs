//! Project variables and project options.
//!
//! Mirrors the value-model subset of `craft_parts/infos.py` that the Rust
//! lifecycle engine owns: `ProjectVar`, `ProjectVarInfo`, and
//! `ProjectOptions`. The live Python objects remain the source of truth
//! for callbacks; these structures are the snapshot-side representation.

/// A project variable that can be updated using craftctl.
///
/// Mirrors `craft_parts.infos.ProjectVar` (pydantic model with hyphen
/// aliases: `part-name`).
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectVar {
    /// The value of the project variable.
    pub value: Option<String>,
    /// Whether the variable has already been updated.
    pub updated: bool,
    /// The name of the part that can update the project variable.
    pub part_name: Option<String>,
}

impl ProjectVar {
    /// Deserialize from a marshaled dict (accepts `part-name` alias and
    /// `part_name` field name, as pydantic does with
    /// `populate_by_name=True`).
    pub fn from_marshaled(data: &serde_json::Value) -> Option<ProjectVar> {
        let obj = data.as_object()?;
        // pydantic coerces numbers to strings for `value`
        // (coerce_numbers_to_str=True).
        let value = match obj.get("value") {
            None | Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::String(s)) => Some(s.clone()),
            Some(serde_json::Value::Number(n)) => Some(n.to_string()),
            Some(serde_json::Value::Bool(b)) => Some(b.to_string()),
            Some(other) => Some(other.to_string()),
        };
        let updated = match obj.get("updated") {
            Some(serde_json::Value::Bool(b)) => *b,
            _ => false,
        };
        let part_name = match obj.get("part-name").or_else(|| obj.get("part_name")) {
            None | Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::String(s)) => Some(s.clone()),
            Some(_) => return None,
        };
        Some(ProjectVar {
            value,
            updated,
            part_name,
        })
    }

    /// Serialize with hyphen aliases, matching `marshal()` output
    /// (`model_dump(mode="json", by_alias=True)`).
    pub fn marshal(&self) -> serde_json::Value {
        serde_json::json!({
            "value": self.value,
            "updated": self.updated,
            "part-name": self.part_name,
        })
    }
}

/// A nested dictionary of project variables.
///
/// Mirrors `craft_parts.infos.ProjectVarInfo` (RootModel wrapping
/// `dict[str, ProjectVar | ProjectVarInfo]`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProjectVarInfo {
    root: Vec<(String, ProjectVarNode)>,
}

/// Either a leaf variable or a nested subtree.
#[derive(Debug, Clone, PartialEq)]
pub enum ProjectVarNode {
    Var(ProjectVar),
    Sub(ProjectVarInfo),
}

impl ProjectVarInfo {
    pub fn new() -> ProjectVarInfo {
        ProjectVarInfo { root: Vec::new() }
    }

    /// Build from a marshaled dict (`marshal()` output or pydantic dump).
    pub fn from_marshaled(data: &serde_json::Value) -> Option<ProjectVarInfo> {
        let obj = data.as_object()?;
        let mut root = Vec::new();
        for (key, value) in obj {
            if value.get("part-name").is_some()
                || value.get("part_name").is_some()
                || (value.get("value").is_some() && value.get("updated").is_some())
            {
                root.push((
                    key.clone(),
                    ProjectVarNode::Var(ProjectVar::from_marshaled(value)?),
                ));
            } else {
                root.push((
                    key.clone(),
                    ProjectVarNode::Sub(ProjectVarInfo::from_marshaled(value)?),
                ));
            }
        }
        Some(ProjectVarInfo { root })
    }

    /// Serialize matching `marshal()` (`model_dump(mode="json",
    /// by_alias=True)` — hyphen aliases on the nested vars).
    pub fn marshal(&self) -> serde_json::Value {
        let mut map = serde_json::Map::new();
        for (key, node) in &self.root {
            let value = match node {
                ProjectVarNode::Var(var) => var.marshal(),
                ProjectVarNode::Sub(sub) => sub.marshal(),
            };
            map.insert(key.clone(), value);
        }
        serde_json::Value::Object(map)
    }

    /// Serialize to part names only, matching `marshal("part_name")` —
    /// the shape the state manager uses for dirty checking.
    pub fn marshal_part_names(&self) -> serde_json::Value {
        let mut map = serde_json::Map::new();
        for (key, node) in &self.root {
            let value = match node {
                ProjectVarNode::Var(var) => match &var.part_name {
                    Some(name) => serde_json::Value::String(name.clone()),
                    None => serde_json::Value::Null,
                },
                ProjectVarNode::Sub(sub) => sub.marshal_part_names(),
            };
            map.insert(key.clone(), value);
        }
        serde_json::Value::Object(map)
    }

    /// Get the leaf variable at a structured path.
    ///
    /// Mirrors `ProjectVarInfo.get(*keys)`.
    pub fn get(&self, keys: &[&str]) -> Option<&ProjectVar> {
        match keys {
            [] => None,
            [key] => match self.lookup(key)? {
                ProjectVarNode::Var(var) => Some(var),
                ProjectVarNode::Sub(_) => None,
            },
            [key, rest @ ..] => match self.lookup(key)? {
                ProjectVarNode::Sub(sub) => sub.get(rest),
                ProjectVarNode::Var(_) => None,
            },
        }
    }

    fn lookup(&self, key: &str) -> Option<&ProjectVarNode> {
        self.root
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, node)| node)
    }

    fn lookup_mut(&mut self, key: &str) -> Option<&mut ProjectVarNode> {
        self.root
            .iter_mut()
            .find(|(k, _)| k == key)
            .map(|(_, node)| node)
    }

    /// Whether a structured path exists.
    ///
    /// Mirrors `ProjectVarInfo.has_key(*keys)`.
    pub fn has_key(&self, keys: &[&str]) -> bool {
        match keys {
            [] => false,
            [key] => matches!(self.lookup(key), Some(ProjectVarNode::Var(_))),
            [key, rest @ ..] => match self.lookup(key) {
                Some(ProjectVarNode::Sub(sub)) => sub.has_key(rest),
                _ => false,
            },
        }
    }

    /// Set the value at a structured path.
    ///
    /// Mirrors `ProjectVarInfo.set(*keys, value=, overwrite=)`.
    pub fn set(&mut self, keys: &[&str], value: &str, overwrite: bool) -> Result<(), String> {
        if keys.len() < 2 {
            return Err("cannot set the top-level variable container".to_string());
        }
        let [key, rest @ ..] = keys else {
            unreachable!()
        };
        if rest.is_empty() {
            match self.lookup_mut(key) {
                Some(ProjectVarNode::Var(var)) => {
                    if var.updated && !overwrite {
                        return Err(format!("variable {key:?} can be set only once"));
                    }
                    var.value = Some(value.to_string());
                    var.updated = true;
                    Ok(())
                }
                _ => Err(format!("variable {key:?} not in project variables")),
            }
        } else {
            match self.lookup_mut(key) {
                Some(ProjectVarNode::Sub(sub)) => sub.set(rest, value, overwrite),
                _ => Err(format!("variable {key:?} not in project variables")),
            }
        }
    }
}

/// A collection of project-wide options.
///
/// Mirrors `craft_parts.infos.ProjectOptions`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProjectOptions {
    pub application_name: String,
    pub arch_triplet: String,
    pub target_arch: String,
    pub project_vars_part_name: Option<String>,
    pub project_vars: ProjectVarInfo,
}

impl ProjectOptions {
    /// Deserialize from a state-file `project_options` mapping.
    pub fn from_marshaled(data: &serde_json::Value) -> Option<ProjectOptions> {
        let obj = data.as_object()?;
        let str_field = |name: &str| -> Option<String> {
            match obj.get(name) {
                None | Some(serde_json::Value::Null) => Some(String::new()),
                Some(serde_json::Value::String(s)) => Some(s.clone()),
                _ => None,
            }
        };
        let project_vars_part_name = match obj.get("project_vars_part_name") {
            None | Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::String(s)) => Some(s.clone()),
            _ => return None,
        };
        let project_vars = match obj.get("project_vars") {
            None | Some(serde_json::Value::Null) => ProjectVarInfo::new(),
            Some(v) => ProjectVarInfo::from_marshaled(v)?,
        };
        Some(ProjectOptions {
            application_name: str_field("application_name")?,
            arch_triplet: str_field("arch_triplet")?,
            target_arch: str_field("target_arch")?,
            project_vars_part_name,
            project_vars,
        })
    }

    /// Serialize matching the on-disk state shape (`model_dump()`, with
    /// underscore field names).
    pub fn marshal(&self) -> crate::yaml_emitter::Value {
        crate::yaml_emitter::Value::map(vec![
            (
                "application_name",
                crate::yaml_emitter::Value::from(self.application_name.as_str()),
            ),
            (
                "arch_triplet",
                crate::yaml_emitter::Value::from(self.arch_triplet.as_str()),
            ),
            (
                "target_arch",
                crate::yaml_emitter::Value::from(self.target_arch.as_str()),
            ),
            (
                "project_vars_part_name",
                match &self.project_vars_part_name {
                    Some(name) => crate::yaml_emitter::Value::from(name.as_str()),
                    None => crate::yaml_emitter::Value::Null,
                },
            ),
            ("project_vars", project_vars_to_value(&self.project_vars)),
        ])
    }
}

/// Convert ProjectVarInfo to the YAML emitter's Value shape (alphabetical
/// order is applied by the emitter).
fn project_vars_to_value(info: &ProjectVarInfo) -> crate::yaml_emitter::Value {
    use crate::yaml_emitter::Value;
    let entries: Vec<(String, Value)> = info
        .root
        .iter()
        .map(|(key, node)| {
            let value = match node {
                ProjectVarNode::Var(var) => Value::map(vec![
                    (
                        "part_name",
                        match &var.part_name {
                            Some(name) => Value::from(name.as_str()),
                            None => Value::Null,
                        },
                    ),
                    ("updated", Value::Bool(var.updated)),
                    (
                        "value",
                        match &var.value {
                            Some(v) => Value::from(v.as_str()),
                            None => Value::Null,
                        },
                    ),
                ]),
                ProjectVarNode::Sub(sub) => project_vars_to_value(sub),
            };
            (key.clone(), value)
        })
        .collect();
    Value::Map(entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn project_var_marshals_with_aliases() {
        let var = ProjectVar {
            value: Some("1.0".to_string()),
            updated: false,
            part_name: Some("p1".to_string()),
        };
        assert_eq!(
            var.marshal(),
            json!({"value": "1.0", "updated": false, "part-name": "p1"})
        );
    }

    #[test]
    fn project_var_accepts_both_key_forms() {
        let by_alias =
            ProjectVar::from_marshaled(&json!({"part-name": "p1", "value": "x", "updated": true}));
        let by_name =
            ProjectVar::from_marshaled(&json!({"part_name": "p1", "value": "x", "updated": true}));
        assert_eq!(by_alias, by_name);
        assert_eq!(by_alias.expect("parses").part_name, Some("p1".to_string()));
    }

    #[test]
    fn project_var_coerces_numbers() {
        // pydantic coerce_numbers_to_str=True
        let var = ProjectVar::from_marshaled(&json!({"value": 12})).expect("parses");
        assert_eq!(var.value, Some("12".to_string()));
    }

    #[test]
    fn var_info_nested_round_trip() {
        let data = json!({
            "version": {"part-name": "p1", "updated": false, "value": "1.0"},
            "grp": {"sub": {"part-name": "p2", "updated": false, "value": null}}
        });
        let info = ProjectVarInfo::from_marshaled(&data).expect("parses");
        assert_eq!(info.marshal(), data);

        // structured access
        assert!(info.has_key(&["version"]));
        assert!(info.has_key(&["grp", "sub"]));
        assert!(!info.has_key(&["nope"]));
        assert_eq!(
            info.get(&["grp", "sub"]).expect("exists").part_name,
            Some("p2".to_string())
        );

        // part-names projection (state manager shape)
        assert_eq!(
            info.marshal_part_names(),
            json!({"version": "p1", "grp": {"sub": "p2"}})
        );
    }

    #[test]
    fn project_options_round_trip() {
        let data = json!({
            "application_name": "test",
            "arch_triplet": "x86_64-linux-gnu",
            "target_arch": "amd64",
            "project_vars_part_name": null,
            "project_vars": {
                "version": {"part-name": "p1", "updated": false, "value": "1.0"}
            }
        });
        let opts = ProjectOptions::from_marshaled(&data).expect("parses");
        assert_eq!(opts.application_name, "test");
        assert_eq!(opts.target_arch, "amd64");
        assert!(opts.project_vars_part_name.is_none());
        assert!(opts.project_vars.has_key(&["version"]));
    }

    #[test]
    fn project_options_marshals_to_state_shape() {
        let opts = ProjectOptions {
            application_name: "test".to_string(),
            arch_triplet: String::new(),
            target_arch: "amd64".to_string(),
            project_vars_part_name: None,
            project_vars: ProjectVarInfo::new(),
        };
        let yaml = crate::yaml_emitter::to_yaml(&opts.marshal());
        assert_eq!(
            yaml,
            "application_name: test\narch_triplet: ''\nproject_vars: {}\nproject_vars_part_name: null\ntarget_arch: amd64\n"
        );
    }
}
