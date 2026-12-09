//! Lifecycle actions.
//!
//! Mirrors `craft_parts/actions.py`: `ActionType`, `ActionProperties`,
//! and `Action`. These are the values Rust's planner returns to Python,
//! converted back to the existing Python `Action` dataclass at the
//! PyO3 boundary.

/// The type of action to be executed.
///
/// Mirrors `craft_parts.actions.ActionType` (IntEnum values 0..=4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ActionType {
    /// Execute the expected commands for step processing.
    Run = 0,
    /// Clear the existing data and state before proceeding.
    Rerun = 1,
    /// Don't execute this action.
    Skip = 2,
    /// Try to continue processing the step.
    Update = 3,
    /// Run the step commands without updating its state.
    Reapply = 4,
}

impl ActionType {
    /// Python `repr()` string (`ActionType.RUN`).
    pub fn repr(&self) -> String {
        let name = match self {
            ActionType::Run => "RUN",
            ActionType::Rerun => "RERUN",
            ActionType::Skip => "SKIP",
            ActionType::Update => "UPDATE",
            ActionType::Reapply => "REAPPLY",
        };
        format!("ActionType.{name}")
    }
}

/// Properties defined for an action.
///
/// Mirrors `craft_parts.actions.ActionProperties`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActionProperties {
    pub changed_files: Option<Vec<String>>,
    pub changed_dirs: Option<Vec<String>>,
}

/// The action to be executed for a given part.
///
/// Mirrors `craft_parts.actions.Action`. `project_vars` carries the
/// marshaled ProjectVarInfo values from a previous execution (used when
/// the action type is Skip).
#[derive(Debug, Clone, PartialEq)]
pub struct Action {
    pub part_name: String,
    pub step: crate::steps::Step,
    pub action_type: ActionType,
    pub reason: Option<String>,
    /// Marshaled project vars (`ProjectVarInfo.marshal()` shape).
    pub project_vars: crate::project_vars::ProjectVarInfo,
    pub properties: ActionProperties,
}

impl Action {
    pub fn new(part_name: &str, step: crate::steps::Step) -> Action {
        Action {
            part_name: part_name.to_string(),
            step,
            action_type: ActionType::Run,
            reason: None,
            project_vars: crate::project_vars::ProjectVarInfo::new(),
            properties: ActionProperties::default(),
        }
    }

    pub fn with_type(mut self, action_type: ActionType) -> Action {
        self.action_type = action_type;
        self
    }

    pub fn with_reason(mut self, reason: impl Into<String>) -> Action {
        self.reason = Some(reason.into());
        self
    }

    /// The verb used in dependency reason strings, mirroring
    /// `sequencer._step_verb` ("pull"/"build"/"stage"/"prime"/"overlay").
    pub fn step_verb(step: crate::steps::Step) -> &'static str {
        match step {
            crate::steps::Step::Pull => "pull",
            crate::steps::Step::Overlay => "overlay",
            crate::steps::Step::Build => "build",
            crate::steps::Step::Stage => "stage",
            crate::steps::Step::Prime => "prime",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::steps::Step;

    #[test]
    fn action_type_repr_matches_python() {
        assert_eq!(ActionType::Run.repr(), "ActionType.RUN");
        assert_eq!(ActionType::Reapply.repr(), "ActionType.REAPPLY");
    }

    #[test]
    fn action_defaults_match_python() {
        let action = Action::new("p1", Step::Build);
        assert_eq!(action.action_type, ActionType::Run);
        assert_eq!(action.reason, None);
        assert_eq!(action.properties, ActionProperties::default());
    }

    #[test]
    fn step_verbs_match_python() {
        for (step, verb) in [
            (Step::Pull, "pull"),
            (Step::Overlay, "overlay"),
            (Step::Build, "build"),
            (Step::Stage, "stage"),
            (Step::Prime, "prime"),
        ] {
            assert_eq!(Action::step_verb(step), verb);
        }
    }
}
