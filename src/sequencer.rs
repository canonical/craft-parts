//! Lifecycle action planning.
//!
//! Mirrors `craft_parts/sequencer.py`: `Sequencer::plan()` and its
//! decision tree (run/rerun/update/skip/reapply), overlay consistency
//! via layer hashes, and dependency processing. Parts arrive as plain
//! snapshot data; source-handler outdatedness is injected via callbacks.

use std::collections::BTreeMap;

use crate::actions::{Action, ActionType};
use crate::lifecycle_error::PartsError;
use crate::state_manager::{PartStateInfo, Report, StateManager, StateWrapper};
use crate::steps::{Step, dependency_prerequisite_step};
use crate::yaml_emitter::Value;
use sha1::{Digest, Sha1};

/// The overlay parameters feeding layer-hash computation.
#[derive(Debug, Clone, Default)]
pub struct OverlayParams {
    pub overlay_packages: Vec<String>,
    pub overlay_recommended_packages: Vec<String>,
    pub overlay_files: Vec<String>,
    pub overlay_script: Option<String>,
    pub override_overlay: Option<String>,
}

/// A part in the sequencer's snapshot.
#[derive(Debug, Clone)]
pub struct SequencerPart {
    pub name: String,
    pub organizes_to_overlay: bool,
    pub has_overlay: bool,
    pub overlay_params: OverlayParams,
    pub part_state: PartStateInfo,
}

/// SHA-1 layer hash mirroring `overlays.LayerHash`.
pub fn compute_layer_hash(part: &OverlayParams, previous_layer_hash: Option<&[u8]>) -> Vec<u8> {
    fn sha1(data: &[u8]) -> Vec<u8> {
        let mut hasher = Sha1::new();
        hasher.update(data);
        hasher.finalize().to_vec()
    }

    let mut hasher_input = Vec::new();
    if let Some(prev) = previous_layer_hash {
        hasher_input.extend_from_slice(prev);
    }
    for entry in &part.overlay_packages {
        hasher_input.extend_from_slice(entry.as_bytes());
    }
    for entry in &part.overlay_recommended_packages {
        hasher_input.extend_from_slice(entry.as_bytes());
    }
    let digest = sha1(&hasher_input);

    // Python: one hasher seeded with the round-1 digest, then every
    // overlay_files entry streamed into it (layers.py:65-71).
    let mut hasher2 = {
        let mut h = Sha1::new();
        h.update(&digest);
        h
    };
    for entry in &part.overlay_files {
        hasher2.update(entry.as_bytes());
    }
    let round2 = hasher2.finalize().to_vec();
    // Python: new hasher seeded with digest, then script/override text.
    // Python: one hasher seeded with the round-2 digest, then script
    // and override streamed into the same hasher.
    let mut hasher3 = {
        let mut h = Sha1::new();
        h.update(&round2);
        h
    };
    if let Some(script) = &part.overlay_script {
        hasher3.update(script.as_bytes());
    }
    if let Some(override_overlay) = &part.override_overlay {
        hasher3.update(override_overlay.as_bytes());
    }
    hasher3.finalize().to_vec()
}

/// Sort parts with the dependency-aware sort (mirrors parts.sort_parts).
fn sort_sequencer_parts(parts: Vec<SequencerPart>) -> Result<Vec<SequencerPart>, PartsError> {
    let nodes: Vec<crate::planner_helpers::PartNode> = parts
        .iter()
        .map(|p| crate::planner_helpers::PartNode {
            name: p.name.clone(),
            dependencies: p.part_state.dependencies.clone(),
            organizes_to_overlay: p.organizes_to_overlay,
            has_overlay: p.has_overlay,
            build_slices: vec![],
        })
        .collect();
    let sorted_names: Vec<String> = crate::planner_helpers::sort_parts(&nodes)?
        .into_iter()
        .map(|node| node.name)
        .collect();
    Ok(sorted_names
        .into_iter()
        .map(|name| {
            parts
                .iter()
                .find(|p| p.name == name)
                .expect("part exists")
                .clone()
        })
        .collect())
}

/// The sequencer, mirroring `sequencer.Sequencer`.
/// The PULL-step source outdatedness check: given a part name, return
/// (files, dirs) when the source is outdated, else None.
pub type SourceCheck = Box<dyn Fn(&str) -> Option<(Vec<String>, Vec<String>)>>;

pub struct Sequencer {
    parts: Vec<SequencerPart>,
    project_options: crate::project_vars::ProjectOptions,
    sm: StateManager,
    layer_hashes: BTreeMap<String, Option<Vec<u8>>>,
    base_layer_hash: Option<Vec<u8>>,
    actions: Vec<Action>,
    overlay_viewers: std::collections::HashSet<String>,
    overlay_enabled: bool,
}

impl Sequencer {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        parts: Vec<SequencerPart>,
        project_options: crate::project_vars::ProjectOptions,
        state_files: &[(
            String,
            Step,
            std::path::PathBuf,
            std::time::SystemTime,
            String,
        )],
        base_layer_hash: Option<Vec<u8>>,
        overlay_enabled: bool,
        source_check: SourceCheck,
    ) -> Result<Self, PartsError> {
        // Python: self._part_list = sort_parts(part_list) — parts are
        // processed in sort_parts order (dependency-aware).
        let parts = sort_sequencer_parts(parts)?;
        let part_infos: Vec<PartStateInfo> = parts.iter().map(|p| p.part_state.clone()).collect();
        let sm = StateManager::new(
            part_infos,
            project_options.clone(),
            state_files,
            Box::new(move |part_name, _| source_check(part_name)),
            overlay_enabled,
        )?;

        let mut layer_hashes = BTreeMap::new();
        for part in &parts {
            layer_hashes.insert(part.name.clone(), load_layer_hash(&part.name, state_files));
        }

        let overlay_viewers = compute_overlay_viewers(&parts);

        Ok(Sequencer {
            parts,
            project_options,
            sm,
            layer_hashes,
            base_layer_hash,
            actions: Vec::new(),
            overlay_viewers,
            overlay_enabled,
        })
    }

    /// The names of the (sorted) part list.
    pub fn part_names(&self) -> Vec<String> {
        self.parts.iter().map(|p| p.name.clone()).collect()
    }

    /// Refresh caller-owned inputs while preserving plan-generated state.
    pub fn refresh(
        &mut self,
        parts: Vec<SequencerPart>,
        project_options: crate::project_vars::ProjectOptions,
        source_check: SourceCheck,
    ) -> Result<(), PartsError> {
        let parts = sort_sequencer_parts(parts)?;
        let part_infos = parts.iter().map(|p| p.part_state.clone()).collect();
        self.sm.refresh(
            part_infos,
            project_options.clone(),
            Box::new(move |part_name, _| source_check(part_name)),
        );
        self.parts = parts;
        self.project_options = project_options;
        self.overlay_viewers = compute_overlay_viewers(&self.parts);
        Ok(())
    }

    pub fn reload_state_file(
        &mut self,
        part_name: &str,
        step: Step,
        mtime: std::time::SystemTime,
        yaml_text: &str,
    ) -> Result<(), PartsError> {
        self.sm.reload_state_file(part_name, step, mtime, yaml_text)
    }

    /// Set a part's stored layer hash (loaded from disk).
    pub fn set_layer_hash(&mut self, part_name: &str, hash: Option<Vec<u8>>) {
        self.layer_hashes.insert(part_name.to_string(), hash);
    }

    pub fn plan(
        &mut self,
        target_step: Step,
        part_names: Option<&[String]>,
        rerun: bool,
    ) -> Result<Vec<Action>, PartsError> {
        if target_step == Step::Overlay && !self.overlay_enabled {
            return Err(PartsError::Feature {
                message: "Overlay step is not supported.".to_string(),
                details: None,
            });
        }
        self.actions.clear();
        let selected: Vec<String> = match part_names {
            Some(names) if !names.is_empty() => {
                for name in names {
                    if self.part(name).is_none() {
                        return Err(PartsError::InvalidPartName {
                            part_name: name.clone(),
                        });
                    }
                }
                self.parts
                    .iter()
                    .filter(|part| names.contains(&part.name))
                    .map(|part| part.name.clone())
                    .collect()
            }
            _ => self.parts.iter().map(|p| p.name.clone()).collect(),
        };
        self.add_all_actions(target_step, &selected, None, rerun)?;
        Ok(std::mem::take(&mut self.actions))
    }

    fn add_all_actions(
        &mut self,
        target_step: Step,
        part_names: &[String],
        reason: Option<String>,
        rerun_target_step: bool,
    ) -> Result<(), PartsError> {
        for current_step in target_step
            .previous_steps(self.overlay_enabled)
            .into_iter()
            .chain(std::iter::once(target_step))
        {
            for name in part_names {
                self.add_step_actions(
                    current_step,
                    target_step,
                    name,
                    reason.clone(),
                    rerun_target_step,
                )?;
            }
        }
        Ok(())
    }

    fn part(&self, name: &str) -> Option<&SequencerPart> {
        self.parts.iter().find(|p| p.name == name)
    }

    fn add_step_actions(
        &mut self,
        current_step: Step,
        target_step: Step,
        part_name: &str,
        reason: Option<String>,
        rerun_target_step: bool,
    ) -> Result<(), PartsError> {
        let organizes_to_overlay = match self.part(part_name) {
            Some(part) => part.organizes_to_overlay,
            None => return Ok(()),
        };
        if !self.overlay_enabled && current_step == Step::Overlay {
            return Ok(());
        }

        if !self.sm.has_step_run(part_name, current_step) {
            self.run_step(part_name, current_step, reason, false);
            if organizes_to_overlay && current_step == Step::Overlay {
                self.run_step(
                    part_name,
                    Step::Build,
                    Some("organize contents to overlay".to_string()),
                    false,
                );
            }
            return Ok(());
        }

        if current_step == target_step && rerun_target_step {
            let reason = reason.or(Some("rerun step".to_string()));
            self.rerun_step(part_name, current_step, reason);
            return Ok(());
        }

        let dirty = self.sm.check_if_dirty(part_name, current_step);
        if let Some(report) = dirty {
            let reason = report.reason();
            self.rerun_step(part_name, current_step, Some(reason));
            return Ok(());
        }

        if self.check_overlay_dependencies(part_name, current_step) {
            return Ok(());
        }

        let outdated = self.sm.check_if_outdated(part_name, current_step);
        if let Some(report) = outdated {
            let (outdated_files, outdated_dirs) = match current_step {
                Step::Pull => match &report {
                    Report::Outdated {
                        outdated_files,
                        outdated_dirs,
                        ..
                    } => (outdated_files.clone(), outdated_dirs.clone()),
                    _ => (None, None),
                },
                Step::Build => (
                    self.sm.get_outdated_files(part_name),
                    self.sm.get_outdated_dirs(part_name),
                ),
                _ => (None, None),
            };

            let reason = report.reason();
            match current_step {
                Step::Pull | Step::Overlay | Step::Build => {
                    self.update_step(
                        part_name,
                        current_step,
                        Some(reason),
                        outdated_files.clone(),
                        outdated_dirs.clone(),
                    );
                    if organizes_to_overlay && current_step == Step::Overlay {
                        self.update_step(
                            part_name,
                            Step::Build,
                            Some("organize contents to overlay".to_string()),
                            outdated_files,
                            outdated_dirs,
                        );
                    }
                }
                _ => {
                    self.rerun_step(part_name, current_step, Some(reason));
                }
            }
            self.sm.mark_step_updated(part_name, current_step);
            return Ok(());
        }

        let project_vars = self.sm.project_vars(part_name, current_step);
        let action = Action::new(part_name, current_step)
            .with_type(ActionType::Skip)
            .with_reason("already ran");
        let action = Action {
            project_vars,
            ..action
        };
        self.actions.push(action);
        Ok(())
    }

    fn run_step(&mut self, part_name: &str, step: Step, reason: Option<String>, rerun: bool) {
        self.process_dependencies(part_name, step);

        if step == Step::Overlay {
            // Make sure all previous layers are in place before adding a
            // new layer to the overlay stack.
            let layer_hash = self.ensure_overlay_consistency(
                part_name,
                Some(format!("required to overlay '{part_name}'")),
                true,
            );
            self.layer_hashes.insert(part_name.to_string(), layer_hash);
        } else if (step == Step::Build && self.overlay_viewers.contains(part_name))
            || (step == Step::Stage && self.step_participates_in_overlay(part_name))
        {
            // The overlay step for all parts should run before building a
            // part with overlay visibility or staging an overlay part.
            let last_part = self
                .parts
                .last()
                .map(|p| p.name.clone())
                .unwrap_or_default();
            self.ensure_overlay_consistency(
                &last_part,
                Some(format!(
                    "required to {} '{part_name}'",
                    Action::step_verb(step)
                )),
                false,
            );
        }

        let action = if rerun {
            Action::new(part_name, step)
                .with_type(ActionType::Rerun)
                .with_reason(reason.unwrap_or_default())
        } else {
            let mut a = Action::new(part_name, step);
            a.reason = reason;
            a
        };
        self.actions.push(action);

        // Record the synthetic step state so subsequent planning sees
        // the step as having run. Serial ordering (not wall clock) keeps
        // synthetic states comparable with loaded ones the way Python's
        // serial-based wrapper does.
        let serial = self.sm.state_db.next_serial();
        let properties = self
            .part(part_name)
            .map(|p| {
                p.part_state
                    .properties
                    .iter()
                    .map(|(k, v)| (k.clone(), json_to_value(v)))
                    .collect::<Vec<(String, Value)>>()
            })
            .unwrap_or_default();
        // Build/Stage synthetic states record the live overlay chain hash
        // (mirrors sequencer._run_step).
        let overlay_hash = if matches!(step, Step::Build | Step::Stage) {
            Some(
                self.overlay_hash_chain()
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>(),
            )
        } else {
            None
        };
        let state = crate::states::synthetic_for_with_overlay_hash(
            step,
            properties,
            &self.project_options,
            overlay_hash,
        );
        self.sm.state_db.set(
            part_name,
            step,
            StateWrapper {
                state,
                serial,
                step_updated: false,
            },
        );
    }

    fn step_participates_in_overlay(&self, part_name: &str) -> bool {
        self.part(part_name)
            .map(|p| p.has_overlay || p.organizes_to_overlay)
            .unwrap_or(false)
    }

    fn rerun_step(&mut self, part_name: &str, step: Step, reason: Option<String>) {
        if step != Step::Overlay {
            self.sm.clean_part(part_name, step, self.overlay_enabled);
        }
        self.run_step(part_name, step, reason, true);
    }

    fn update_step(
        &mut self,
        part_name: &str,
        step: Step,
        reason: Option<String>,
        outdated_files: Option<Vec<String>>,
        outdated_dirs: Option<Vec<String>>,
    ) {
        let action = Action {
            part_name: part_name.to_string(),
            step,
            action_type: ActionType::Update,
            reason,
            project_vars: Default::default(),
            properties: crate::actions::ActionProperties {
                changed_files: outdated_files.clone(),
                changed_dirs: outdated_dirs.clone(),
            },
        };
        self.actions.push(action);
        self.sm.update_state_timestamp(part_name, step);
        if step == Step::Pull {
            let properties = self
                .part(part_name)
                .map(|p| {
                    p.part_state
                        .properties
                        .iter()
                        .map(|(k, v)| (k.clone(), json_to_value(v)))
                        .collect::<Vec<(String, Value)>>()
                })
                .unwrap_or_default();
            let state = crate::states::synthetic_pull(
                properties,
                &self.project_options,
                outdated_files,
                outdated_dirs,
            );
            let serial = self.sm.state_db.next_serial();
            self.sm.state_db.set(
                part_name,
                step,
                StateWrapper {
                    state,
                    serial,
                    step_updated: false,
                },
            );
        }
    }

    fn reapply_layer(&mut self, part_name: &str, layer_hash: Vec<u8>, reason: Option<String>) {
        self.layer_hashes
            .insert(part_name.to_string(), Some(layer_hash));
        let action = Action::new(part_name, Step::Overlay)
            .with_type(ActionType::Reapply)
            .with_reason(reason.unwrap_or_default());
        self.actions.push(action);
    }

    fn process_dependencies(&mut self, part_name: &str, step: Step) {
        let Some(part) = self.part(part_name) else {
            return;
        };
        let deps = part.part_state.dependencies.clone();
        let organizes = part.organizes_to_overlay;
        for dep in deps {
            let Some(dep_part) = self.part(&dep) else {
                continue;
            };
            let prerequisite = dependency_prerequisite_step(
                step,
                organizes,
                dep_part.organizes_to_overlay,
                dep_part.has_overlay,
            );
            let Some(prerequisite) = prerequisite else {
                continue;
            };
            if !self
                .sm
                .should_step_run(&dep, prerequisite, self.overlay_enabled)
            {
                continue;
            }
            let reason = format!("required to {} '{part_name}'", Action::step_verb(step));
            let _ = self.add_all_actions(prerequisite, &[dep], Some(reason), false);
        }
    }

    fn ensure_overlay_consistency(
        &mut self,
        top_part: &str,
        reason: Option<String>,
        skip_last: bool,
    ) -> Option<Vec<u8>> {
        let mut result = None;
        let parts_snapshot: Vec<(String, OverlayParams)> = self
            .parts
            .iter()
            .map(|p| (p.name.clone(), p.overlay_params.clone()))
            .collect();
        let mut index = 0;
        // Compute previous-layer hash chain in part order.
        let mut previous: Option<Vec<u8>> = self.base_layer_hash.clone();
        for (name, params) in &parts_snapshot {
            let layer_hash = compute_layer_hash(params, previous.as_deref());
            if !(skip_last && name == top_part) {
                let state_hash = self.layer_hashes.get(name).cloned().flatten();
                if Some(&layer_hash) != state_hash.as_ref() {
                    let reason = reason.clone();
                    let _ = self.add_all_actions(
                        Step::Overlay,
                        std::slice::from_ref(name),
                        reason,
                        false,
                    );
                    self.layer_hashes
                        .insert(name.clone(), Some(layer_hash.clone()));
                }
            }
            previous = Some(layer_hash.clone());
            if name == top_part {
                result = Some(layer_hash);
                break;
            }
            index += 1;
        }
        let _ = index;
        result
    }

    /// Compute the layer hash for a part, chaining from the PREVIOUS
    /// part's stored/computed hash (mirrors
    /// LayerStateManager.compute_layer_hash, layers.py:134-149): part
    /// index 0 seeds from the base layer hash; later parts chain from
    /// the previous part's hash in sorted part order.
    fn compute_layer_hash_for(&self, part_name: &str) -> Option<Vec<u8>> {
        let index = self.parts.iter().position(|p| p.name == part_name)?;
        let previous: Option<Vec<u8>> = if index == 0 {
            self.base_layer_hash.clone()
        } else {
            // The previous part's hash: from the stored map, else
            // compute it recursively (chains preserve the stack).
            match self.layer_hashes.get(&self.parts[index - 1].name) {
                Some(Some(h)) => Some(h.clone()),
                Some(None) | None => self.compute_layer_hash_for(&self.parts[index - 1].name),
            }
        };
        let part = &self.parts[index];
        Some(compute_layer_hash(
            &part.overlay_params,
            previous.as_deref(),
        ))
    }

    fn check_overlay_dependencies(&mut self, part_name: &str, step: Step) -> bool {
        match step {
            Step::Overlay => {
                let Some(current) = self.compute_layer_hash_for(part_name) else {
                    return false;
                };
                let stored = self.layer_hashes.get(part_name).cloned().flatten();
                if Some(&current) != stored.as_ref() {
                    self.reapply_layer(
                        part_name,
                        current,
                        Some("previous layer changed".to_string()),
                    );
                    return true;
                }
                false
            }
            Step::Build => {
                let current = self.overlay_hash_chain();
                let stored = self.sm.get_step_state_overlay_hash(part_name, step);
                if self.overlay_viewers.contains(part_name) && current != stored {
                    self.rerun_step(part_name, step, Some("overlay changed".to_string()));
                    return true;
                }
                false
            }
            Step::Stage => {
                let current = self.overlay_hash_chain();
                let stored = self.sm.get_step_state_overlay_hash(part_name, step);
                let is_overlay_part = self
                    .part(part_name)
                    .map(|p| p.has_overlay || p.organizes_to_overlay)
                    .unwrap_or(false);
                if is_overlay_part && current != stored {
                    self.rerun_step(part_name, step, Some("overlay changed".to_string()));
                    return true;
                }
                false
            }
            _ => false,
        }
    }

    /// The final overlay hash: the stored hash of the last part in the
    /// layer stack (mirrors LayerStateManager.get_overlay_hash).
    fn overlay_hash_chain(&self) -> Vec<u8> {
        let Some(last_part) = self.parts.last() else {
            return vec![];
        };
        self.layer_hashes
            .get(&last_part.name)
            .cloned()
            .flatten()
            .unwrap_or_default()
    }
}

fn compute_overlay_viewers(parts: &[SequencerPart]) -> std::collections::HashSet<String> {
    let nodes = planner_nodes(parts);
    let mut overlay_viewers = std::collections::HashSet::new();
    for part in parts {
        let viewers: Vec<String> = overlay_viewers.iter().cloned().collect();
        if crate::planner_helpers::has_overlay_visibility(
            &crate::planner_helpers::PartNode {
                name: part.name.clone(),
                dependencies: part.part_state.dependencies.clone(),
                organizes_to_overlay: part.organizes_to_overlay,
                has_overlay: part.has_overlay,
                build_slices: vec![],
            },
            &nodes,
            Some(&viewers),
        ) || part.has_overlay
        {
            overlay_viewers.insert(part.name.clone());
        }
    }
    overlay_viewers
}

fn planner_nodes(parts: &[SequencerPart]) -> Vec<crate::planner_helpers::PartNode> {
    parts
        .iter()
        .map(|p| crate::planner_helpers::PartNode {
            name: p.name.clone(),
            dependencies: p.part_state.dependencies.clone(),
            organizes_to_overlay: p.organizes_to_overlay,
            has_overlay: p.has_overlay,
            build_slices: vec![],
        })
        .collect()
}

fn json_to_value(json: &serde_json::Value) -> Value {
    match json {
        serde_json::Value::Null => Value::Null,
        serde_json::Value::Bool(b) => Value::Bool(*b),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Value::Int(i)
            } else {
                Value::Float(n.as_f64().unwrap_or(0.0))
            }
        }
        serde_json::Value::String(s) => Value::Str(s.clone()),
        serde_json::Value::Array(items) => Value::Seq(items.iter().map(json_to_value).collect()),
        serde_json::Value::Object(map) => Value::Map(
            map.iter()
                .map(|(k, v)| (k.clone(), json_to_value(v)))
                .collect(),
        ),
    }
}

fn load_layer_hash(
    part_name: &str,
    state_files: &[(
        String,
        Step,
        std::path::PathBuf,
        std::time::SystemTime,
        String,
    )],
) -> Option<Vec<u8>> {
    // Layer hashes are loaded from parts/<name>/state/layer_hash files;
    // the Python-side bridge supplies them via state_files extensions.
    // For the pure planning unit tests this returns None (no saved hash).
    let _ = (part_name, state_files);
    None
}

/// Save the part layer validation hash to persistent state
/// (mirrors `LayerHash.save`, layers.py:95-99).
pub fn save_layer_hash(
    _part_name: &str,
    state_dir: &std::path::Path,
    digest: &[u8],
) -> std::io::Result<()> {
    std::fs::create_dir_all(state_dir)?;
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    std::fs::write(state_dir.join("layer_hash"), hex)
}

/// Load a part layer validation hash (mirrors `LayerHash.load`).
pub fn load_layer_hash_file(_part_name: &str, state_dir: &std::path::Path) -> Option<Vec<u8>> {
    let path = state_dir.join("layer_hash");
    let hex_string = std::fs::read_to_string(path).ok()?;
    let hex_string = hex_string.lines().next().unwrap_or("");
    (0..hex_string.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex_string[i..i + 2], 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::states::StepStateData;

    #[test]
    fn layer_hash_matches_python() {
        // Verified against Python LayerHash.for_part with previous hash
        // b"previous": script-only and script+override configs.
        let params = OverlayParams {
            overlay_packages: vec!["pkg1".to_string()],
            overlay_recommended_packages: vec!["pkg2".to_string()],
            overlay_files: vec!["*".to_string()],
            overlay_script: Some("ls".to_string()),
            override_overlay: None,
        };
        let hash = compute_layer_hash(&params, Some(b"previous"));
        let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, "01886cde53218410358b723eb639ba37a446ece1");

        // Both script AND override set: streams into one SHA-1 pass.
        let params = OverlayParams {
            overlay_packages: vec!["pkg1".to_string()],
            overlay_recommended_packages: vec![],
            overlay_files: vec!["*".to_string()],
            overlay_script: Some("ls".to_string()),
            override_overlay: Some("echo hi".to_string()),
        };
        let hash = compute_layer_hash(&params, Some(b"previous"));
        let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, "ff3fc677adfe81e9840207b00fce42e8d8314a6e");
    }

    #[test]
    fn layer_hash_round_two_streams_all_files() {
        // Verified against Python: multiple overlay_files stream into ONE
        // SHA-1 pass (the old code re-hashed per entry and diverged with
        // != 1 entries).
        let params = OverlayParams {
            overlay_packages: vec!["pkg1".to_string()],
            overlay_recommended_packages: vec![],
            overlay_files: vec![
                "file1".to_string(),
                "file2".to_string(),
                "file3".to_string(),
            ],
            overlay_script: None,
            override_overlay: None,
        };
        let hash = compute_layer_hash(&params, Some(b"previous"));
        let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, "6986441076c49c2873a01d49e4a213a751af8bea");

        // Zero overlay files: Python still hashes the digest
        // (sha1(digest)), it does not pass it through.
        let params = OverlayParams {
            overlay_packages: vec![],
            overlay_recommended_packages: vec![],
            overlay_files: vec![],
            overlay_script: None,
            override_overlay: None,
        };
        let hash = compute_layer_hash(&params, Some(b"previous"));
        let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, "65e053510c4589cf364d251e3b787f5a244089a3");
    }

    fn part(name: &str) -> SequencerPart {
        SequencerPart {
            name: name.to_string(),
            organizes_to_overlay: false,
            has_overlay: false,
            overlay_params: OverlayParams::default(),
            part_state: crate::state_manager::PartStateInfo {
                name: name.to_string(),
                properties: [("plugin".to_string(), serde_json::json!("nil"))]
                    .into_iter()
                    .collect(),
                plugin_properties: Default::default(),
                dependencies: vec![],
                organizes_to_overlay: false,
                has_overlay: false,
            },
        }
    }

    #[test]
    fn plan_runs_all_steps_for_fresh_part() {
        let sequencer = Sequencer::new(
            vec![part("p1")],
            Default::default(),
            &[],
            None,
            false,
            Box::new(|_| None),
        )
        .unwrap();
        let mut sequencer = sequencer;
        let actions = sequencer.plan(Step::Prime, None, false).unwrap();
        // fresh part: RUN actions for pull, build, stage, prime
        let steps: Vec<&str> = actions.iter().map(|a| a.step.name()).collect();
        assert_eq!(steps, vec!["PULL", "BUILD", "STAGE", "PRIME"]);
        assert!(actions.iter().all(|a| a.action_type == ActionType::Run));
        assert!(actions.iter().all(|a| a.reason.is_none()));
    }

    #[test]
    fn plan_rerun_flag_makes_rerun_actions() {
        // Matches Python: fresh plan runs all; second plan with rerun=True
        // skips earlier steps and RERUNs only the target step.
        let mut sequencer = Sequencer::new(
            vec![part("p1")],
            Default::default(),
            &[],
            None,
            false,
            Box::new(|_| None),
        )
        .unwrap();
        let _ = sequencer.plan(Step::Prime, None, false).unwrap();
        let actions = sequencer.plan(Step::Prime, None, true).unwrap();
        let last = actions.last().expect("non-empty");
        assert_eq!(last.action_type, ActionType::Rerun);
        assert_eq!(last.reason.as_deref(), Some("rerun step"));
        assert!(
            actions[..actions.len() - 1]
                .iter()
                .all(|a| a.action_type == ActionType::Skip)
        );
    }

    #[test]
    fn plan_skips_already_ran_steps() {
        let mut sequencer = Sequencer::new(
            vec![part("p1")],
            Default::default(),
            &[],
            None,
            false,
            Box::new(|_| None),
        )
        .unwrap();
        let _ = sequencer.plan(Step::Build, None, false).unwrap();
        let actions = sequencer.plan(Step::Build, None, false).unwrap();
        // Second plan after states exist: SKIP with "already ran".
        assert_eq!(actions.len(), 2); // pull, build
        assert!(actions.iter().all(|a| a.action_type == ActionType::Skip));
    }

    #[test]
    fn plan_skip_and_rerun_matrix() {
        for (rerun, target_type, target_reason) in [
            (false, ActionType::Skip, "already ran"),
            (true, ActionType::Rerun, "rerun step"),
        ] {
            for step in [Step::Pull, Step::Build, Step::Stage, Step::Prime] {
                let mut sequencer = Sequencer::new(
                    vec![part("p1")],
                    Default::default(),
                    &[],
                    None,
                    false,
                    Box::new(|_| None),
                )
                .unwrap();
                sequencer.sm.state_db.set(
                    "p1",
                    step,
                    crate::state_manager::StateWrapper {
                        state: crate::states::synthetic_for_with_overlay_hash(
                            step,
                            vec![(
                                "plugin".to_string(),
                                crate::yaml_emitter::Value::Str("nil".to_string()),
                            )],
                            &Default::default(),
                            Some(String::new()),
                        ),
                        serial: 0,
                        step_updated: true,
                    },
                );

                let actions = sequencer.plan(step, None, rerun).unwrap();

                let actual: Vec<(Step, ActionType, Option<String>)> = actions
                    .iter()
                    .map(|action| (action.step, action.action_type, action.reason.clone()))
                    .collect();
                let expected: Vec<(Step, ActionType, Option<String>)> = step
                    .previous_steps(false)
                    .into_iter()
                    .map(|previous| (previous, ActionType::Run, None))
                    .chain(std::iter::once((
                        step,
                        target_type,
                        Some(target_reason.to_string()),
                    )))
                    .collect();
                assert_eq!(actual, expected, "step {step:?}, rerun={rerun}");
            }
        }
    }

    #[test]
    fn plan_synthesizes_complete_step_states() {
        let mut sequencer = Sequencer::new(
            vec![part("p1")],
            Default::default(),
            &[],
            None,
            false,
            Box::new(|_| None),
        )
        .unwrap();
        sequencer.plan(Step::Prime, None, false).unwrap();
        let base = crate::states::MigrationState {
            partition: None,
            files: vec![],
            directories: vec![],
            partitions_contents: vec![],
            part_properties: vec![(
                "plugin".to_string(),
                crate::yaml_emitter::Value::Str("nil".to_string()),
            )],
            project_options: Default::default(),
        };
        let expected = [
            (
                Step::Pull,
                StepStateData::Pull(crate::states::PullState {
                    base: base.clone(),
                    assets: Default::default(),
                    outdated_dirs: None,
                    outdated_files: None,
                }),
            ),
            (
                Step::Build,
                StepStateData::Build(crate::states::BuildState {
                    base: base.clone(),
                    assets: Default::default(),
                    overlay_hash: Some(String::new()),
                }),
            ),
            (
                Step::Stage,
                StepStateData::Stage(crate::states::StageState {
                    base: base.clone(),
                    backstage_files: vec![],
                    backstage_directories: vec![],
                    overlay_hash: Some(String::new()),
                }),
            ),
            (
                Step::Prime,
                StepStateData::Prime(crate::states::PrimeState {
                    base,
                    dependency_paths: vec![],
                    primed_stage_packages: vec![],
                }),
            ),
        ];

        for (step, expected) in expected {
            let actual = &sequencer.sm.state_db.get("p1", step).unwrap().state;
            assert_eq!(actual, &expected);
        }
    }

    #[test]
    fn overlay_consistency_skip_last_matrix() {
        let mut sequencer = Sequencer::new(
            vec![part("p1"), part("p2")],
            Default::default(),
            &[],
            None,
            true,
            Box::new(|_| None),
        )
        .unwrap();
        let p1_hash = compute_layer_hash(&OverlayParams::default(), None);
        sequencer.set_layer_hash("p1", Some(p1_hash.clone()));
        let expected = compute_layer_hash(&OverlayParams::default(), Some(&p1_hash));

        let value = sequencer.ensure_overlay_consistency("p2", None, true);
        assert_eq!(value, Some(expected.clone()));
        assert!(sequencer.actions.is_empty());

        let value = sequencer.ensure_overlay_consistency("p2", None, false);
        assert_eq!(value, Some(expected.clone()));
        assert_eq!(sequencer.actions.len(), 2);
        assert!(sequencer.actions.iter().any(|action| {
            action.part_name == "p2"
                && action.step == Step::Overlay
                && action.action_type == ActionType::Run
        }));

        sequencer.actions.clear();
        sequencer.set_layer_hash("p1", Some(vec![0]));
        let value = sequencer.ensure_overlay_consistency("p2", Some("test".to_string()), true);
        assert_eq!(value, Some(expected));
        assert!(sequencer.actions.iter().any(|action| {
            action.part_name == "p1"
                && action.step == Step::Overlay
                && action.reason.as_deref() == Some("test")
        }));
    }

    #[test]
    fn stage_overlay_hash_skip_and_rerun() {
        let mut overlay_part = part("p1");
        overlay_part.has_overlay = true;
        overlay_part.part_state.has_overlay = true;
        let mut sequencer = Sequencer::new(
            vec![overlay_part],
            Default::default(),
            &[],
            None,
            true,
            Box::new(|_| None),
        )
        .unwrap();
        sequencer.set_layer_hash("p1", Some(vec![0; 4]));
        for (overlay_hash, should_rerun) in [("00000000", false), ("11111111", true)] {
            sequencer.sm.state_db.set(
                "p1",
                Step::Stage,
                crate::state_manager::StateWrapper {
                    state: crate::states::synthetic_for_with_overlay_hash(
                        Step::Stage,
                        vec![],
                        &Default::default(),
                        Some(overlay_hash.to_string()),
                    ),
                    serial: 0,
                    step_updated: false,
                },
            );

            assert_eq!(
                sequencer.check_overlay_dependencies("p1", Step::Stage),
                should_rerun
            );
        }
        let stage_action = sequencer
            .actions
            .iter()
            .find(|action| action.step == Step::Stage)
            .unwrap();
        assert_eq!(stage_action.action_type, ActionType::Rerun);
        assert_eq!(stage_action.reason.as_deref(), Some("overlay changed"));
    }
}
