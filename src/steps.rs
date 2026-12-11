//! Lifecycle steps and step ordering.
//!
//! Mirrors `craft_parts/steps.py`. The feature flag input (`overlay`)
//! comes from the project snapshot — the Rust engine never reads the
//! Python `Features()` singleton.

/// The lifecycle steps, in execution order.
///
/// Mirrors `craft_parts.steps.Step` (IntEnum values 1..=5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Step {
    Pull = 1,
    Overlay = 2,
    Build = 3,
    Stage = 4,
    Prime = 5,
}

impl Step {
    /// Python `repr()` string (`Step.BUILD`), used in action serialization
    /// and error messages.
    pub fn repr(&self) -> String {
        format!("Step.{}", self.name())
    }

    pub fn name(&self) -> &'static str {
        match self {
            Step::Pull => "PULL",
            Step::Overlay => "OVERLAY",
            Step::Build => "BUILD",
            Step::Stage => "STAGE",
            Step::Prime => "PRIME",
        }
    }

    /// Lowercase name, used for state file names (`parts/<name>/state/build`).
    pub fn state_file_name(&self) -> &'static str {
        match self {
            Step::Pull => "pull",
            Step::Overlay => "overlay",
            Step::Build => "build",
            Step::Stage => "stage",
            Step::Prime => "prime",
        }
    }

    /// List the steps that should happen before the current step.
    ///
    /// Mirrors `Step.previous_steps`; the overlay inclusion depends on the
    /// `enable_overlay` feature from the snapshot.
    pub fn previous_steps(&self, overlay_enabled: bool) -> Vec<Step> {
        let mut steps = Vec::new();
        if *self >= Step::Overlay {
            steps.push(Step::Pull);
        }
        if *self >= Step::Build && overlay_enabled {
            steps.push(Step::Overlay);
        }
        if *self >= Step::Stage {
            steps.push(Step::Build);
        }
        if *self >= Step::Prime {
            steps.push(Step::Stage);
        }
        steps
    }

    /// List the steps that should happen after the current step.
    ///
    /// Mirrors `Step.next_steps`.
    pub fn next_steps(&self, overlay_enabled: bool) -> Vec<Step> {
        let mut steps = Vec::new();
        if *self == Step::Pull && overlay_enabled {
            steps.push(Step::Overlay);
        }
        if *self <= Step::Overlay {
            steps.push(Step::Build);
        }
        if *self <= Step::Build {
            steps.push(Step::Stage);
        }
        if *self <= Step::Stage {
            steps.push(Step::Prime);
        }
        steps
    }

    /// Parse a step from its Python name (e.g. "BUILD") or lowercase state
    /// file name.
    pub fn from_name(name: &str) -> Option<Step> {
        match name.to_ascii_uppercase().as_str() {
            "PULL" => Some(Step::Pull),
            "OVERLAY" => Some(Step::Overlay),
            "BUILD" => Some(Step::Build),
            "STAGE" => Some(Step::Stage),
            "PRIME" => Some(Step::Prime),
            _ => None,
        }
    }

    /// All steps, in execution order (mirrors Python `list(Step)`).
    pub const fn all() -> [Step; 5] {
        [
            Step::Pull,
            Step::Overlay,
            Step::Build,
            Step::Stage,
            Step::Prime,
        ]
    }
}

/// Obtain the step a given step may depend on.
///
/// Mirrors `dependency_prerequisite_step`. The `part_organizes_to_overlay`
/// / `dependency_organizes_to_overlay` / `dependency_has_overlay` flags
/// are precomputed part properties passed in from the snapshot.
pub fn dependency_prerequisite_step(
    step: Step,
    part_organizes_to_overlay: bool,
    dependency_organizes_to_overlay: bool,
    dependency_has_overlay: bool,
) -> Option<Step> {
    use Step::*;

    // With V2 plugins we don't need to repull if dependency is restaged.
    if step <= Overlay {
        return None;
    }

    // Organize-to-overlay parts run their overlay-producing build step
    // before other parts. See [ST-158].
    if step == Build && part_organizes_to_overlay {
        if dependency_organizes_to_overlay {
            return Some(Build);
        }
        if dependency_has_overlay {
            return Some(Overlay);
        }
    }

    if step <= Stage {
        return Some(Stage);
    }

    Some(step)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordering() {
        assert!(Step::Pull < Step::Overlay);
        assert!(Step::Overlay < Step::Build);
        assert!(Step::Build < Step::Stage);
        assert!(Step::Stage < Step::Prime);
    }

    #[test]
    fn repr_matches_python() {
        assert_eq!(Step::Build.repr(), "Step.BUILD");
        assert_eq!(Step::Pull.repr(), "Step.PULL");
    }

    #[test]
    fn previous_steps_without_overlay() {
        assert_eq!(Step::Pull.previous_steps(false), vec![]);
        assert_eq!(Step::Build.previous_steps(false), vec![Step::Pull]);
        assert_eq!(
            Step::Stage.previous_steps(false),
            vec![Step::Pull, Step::Build]
        );
        assert_eq!(
            Step::Prime.previous_steps(false),
            vec![Step::Pull, Step::Build, Step::Stage]
        );
    }

    #[test]
    fn previous_steps_with_overlay() {
        assert_eq!(
            Step::Build.previous_steps(true),
            vec![Step::Pull, Step::Overlay]
        );
        assert_eq!(
            Step::Prime.previous_steps(true),
            vec![Step::Pull, Step::Overlay, Step::Build, Step::Stage]
        );
        // OVERLAY's own previous steps don't include PULL twice
        assert_eq!(Step::Overlay.previous_steps(true), vec![Step::Pull]);
    }

    #[test]
    fn next_steps() {
        assert_eq!(Step::Prime.next_steps(false), vec![]);
        assert_eq!(
            Step::Pull.next_steps(false),
            vec![Step::Build, Step::Stage, Step::Prime]
        );
        assert_eq!(
            Step::Pull.next_steps(true),
            vec![Step::Overlay, Step::Build, Step::Stage, Step::Prime]
        );
        assert_eq!(
            Step::Overlay.next_steps(true),
            vec![Step::Build, Step::Stage, Step::Prime]
        );
    }

    #[test]
    fn prerequisite_steps() {
        // pull/overlay have no prerequisites
        assert_eq!(
            dependency_prerequisite_step(Step::Pull, false, false, false),
            None
        );
        assert_eq!(
            dependency_prerequisite_step(Step::Overlay, false, false, false),
            None
        );
        // build/stage depend on the dependency's stage
        assert_eq!(
            dependency_prerequisite_step(Step::Build, false, false, false),
            Some(Step::Stage)
        );
        assert_eq!(
            dependency_prerequisite_step(Step::Stage, false, false, false),
            Some(Step::Stage)
        );
        // prime depends on the dependency's prime
        assert_eq!(
            dependency_prerequisite_step(Step::Prime, false, false, false),
            Some(Step::Prime)
        );
    }

    #[test]
    fn organize_to_overlay_prerequisites() {
        // part organizes to overlay: build depends on the dependency's
        // overlay-producing build or overlay step
        assert_eq!(
            dependency_prerequisite_step(Step::Build, true, true, false),
            Some(Step::Build)
        );
        assert_eq!(
            dependency_prerequisite_step(Step::Build, true, false, true),
            Some(Step::Overlay)
        );
        // dependency neither organizes nor has overlay: normal rule
        assert_eq!(
            dependency_prerequisite_step(Step::Build, true, false, false),
            Some(Step::Stage)
        );
    }
}
