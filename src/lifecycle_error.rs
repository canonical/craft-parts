//! Rust-side error values for the lifecycle engine.
//!
//! The Rust planner/executor surfaces failures as data; the PyO3 boundary
//! maps each variant onto the matching Python `PartsError` subclass with
//! the same brief/details/resolution strings the Python code raises today
//! (per the plan's error-mapping rule). This keeps the engine free of
//! pyo3 types so it stays unit-testable.

/// Errors the lifecycle engine can produce.
#[derive(Debug, Clone, PartialEq)]
pub enum PartsError {
    /// A dependency cycle in the parts definition
    /// (Python: `errors.PartDependencyCycle`).
    DependencyCycle { part_names: Option<Vec<String>> },
    /// An invalid fileset entry (Python: `errors.FilesetError`).
    Fileset { name: String, message: String },
}

/// Type alias for readability at construction sites.
pub type FilesetKindError = PartsError;

impl PartsError {
    /// Build a dependency-cycle error, optionally carrying the cycle chain.
    pub fn dependency_cycle(part_names: Option<Vec<String>>) -> PartsError {
        PartsError::DependencyCycle { part_names }
    }

    /// The Python error class name this maps to.
    pub fn python_class(&self) -> &'static str {
        match self {
            PartsError::DependencyCycle { .. } => "PartDependencyCycle",
            PartsError::Fileset { .. } => "FilesetError",
        }
    }

    /// The `brief` string, matching the Python class.
    pub fn brief(&self) -> String {
        match self {
            PartsError::DependencyCycle { .. } => {
                "A circular dependency chain was detected.".to_string()
            }
            PartsError::Fileset { name, .. } => {
                format!("Error processing fileset {name:?}")
            }
        }
    }

    /// The `details` string, matching the Python class.
    pub fn details(&self) -> Option<String> {
        match self {
            PartsError::DependencyCycle { part_names } => part_names
                .as_ref()
                .map(|names| format!("Part processing order: {}", names.join(" -> "))),
            PartsError::Fileset { message, .. } => Some(message.clone()),
        }
    }

    /// The `resolution` string, matching the Python class.
    pub fn resolution(&self) -> Option<String> {
        match self {
            PartsError::DependencyCycle { .. } => {
                Some("Review the parts definition to remove dependency cycles.".to_string())
            }
            PartsError::Fileset { .. } => None,
        }
    }
}

impl std::fmt::Display for PartsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.brief())?;
        if let Some(details) = self.details() {
            write!(f, "\n{details}")?;
        }
        if let Some(resolution) = self.resolution() {
            write!(f, "\n{resolution}")?;
        }
        Ok(())
    }
}

impl std::error::Error for PartsError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dependency_cycle_message_matches_python() {
        let err = PartsError::dependency_cycle(Some(vec!["a".into(), "b".into(), "a".into()]));
        assert_eq!(err.brief(), "A circular dependency chain was detected.");
        assert_eq!(
            err.details(),
            Some("Part processing order: a -> b -> a".to_string())
        );
        assert_eq!(
            err.resolution(),
            Some("Review the parts definition to remove dependency cycles.".to_string())
        );
        assert_eq!(
            format!("{err}"),
            "A circular dependency chain was detected.\nPart processing order: a -> b -> a\nReview the parts definition to remove dependency cycles."
        );
        assert_eq!(err.python_class(), "PartDependencyCycle");
    }

    #[test]
    fn dependency_cycle_without_chain() {
        let err = PartsError::dependency_cycle(None);
        assert_eq!(err.details(), None);
    }
}
