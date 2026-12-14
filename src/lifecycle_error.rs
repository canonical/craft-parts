//! Rust-side error values for the lifecycle engine.
//!
//! The Rust planner/executor surfaces failures as data; the PyO3 boundary
//! maps each variant onto the matching Python `PartsError` subclass with
//! the same brief/details/resolution strings the Python code raises today
//! (per the plan's error-mapping rule). This keeps the engine free of
//! pyo3 types so it stays unit-testable.

/// Errors the lifecycle engine can produce.
#[derive(Debug)]
pub enum ExecutionError {
    Lifecycle(PartsError),
    Python(pyo3::PyErr),
}

impl From<PartsError> for ExecutionError {
    fn from(error: PartsError) -> Self {
        Self::Lifecycle(error)
    }
}

impl From<pyo3::PyErr> for ExecutionError {
    fn from(error: pyo3::PyErr) -> Self {
        Self::Python(error)
    }
}

/// Errors the lifecycle engine can produce.
#[derive(Debug, Clone, PartialEq)]
pub enum PartsError {
    /// A dependency cycle in the parts definition
    /// (Python: `errors.PartDependencyCycle`).
    DependencyCycle { part_names: Option<Vec<String>> },
    /// An operation requires an unavailable feature (Python: `errors.FeatureError`).
    Feature {
        message: String,
        details: Option<String>,
    },
    /// A requested part is absent (Python: `errors.InvalidPartName`).
    InvalidPartName { part_name: String },
    /// An invalid fileset entry (Python: `errors.FilesetError`).
    Fileset { name: String, message: String },
    /// Source file missing on copy (Python: `errors.CopyFileNotFound`).
    FileCopyNotFound { message: String },
    /// Tree copy precondition failure (Python: `errors.CopyTreeError`).
    CopyTree { message: String },
    /// I/O failure during a copy operation.
    CopyIo { message: String },
    /// Link failure surfaced from link_or_copy's fallback path.
    CopyLink { message: String },
    /// An organize failure (Python: `errors.FileOrganizeError`).
    Organize { part_name: String, message: String },
    /// Sort-parts failure carrying the dependency-cycle error.
    SortParts(#[allow(dead_code)] Box<PartsError>),
    /// An invalid action request (Python: `errors.InvalidAction`).
    InvalidAction { message: String },
    /// Build-slices root is missing bash (Python: `errors.BuildSlicesEnvironmentError`).
    BuildSlicesEnvironment,
    /// Scriptlet execution failure (Python: `errors.ScriptletRunError`).
    ScriptletRun {
        part_name: String,
        scriptlet_name: String,
        exit_code: i32,
        stderr: Vec<u8>,
    },
    /// Plugin build command failure (Python: `errors.PluginBuildError`).
    PluginBuild {
        part_name: String,
        plugin_name: String,
        stderr: Vec<u8>,
    },
    /// Plugin pull command failure (Python: `errors.PluginPullError`).
    PluginPull { part_name: String },
    /// Conflicting files between two parts (Python: `errors.PartFilesConflict`).
    PartFilesConflict {
        part_name: String,
        other_part_name: String,
        conflicting_files: Vec<String>,
        partition: Option<String>,
    },
    /// Part content conflicting with the overlay
    /// (Python: `errors.OverlayStageConflict`).
    OverlayStageConflict {
        part_name: String,
        overlay_part_name: String,
        conflicting_files: Vec<String>,
        partition: Option<String>,
    },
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
            PartsError::Feature { .. } => "FeatureError",
            PartsError::InvalidPartName { .. } => "InvalidPartName",
            PartsError::Fileset { .. } => "FilesetError",
            PartsError::FileCopyNotFound { .. } => "CopyFileNotFound",
            PartsError::CopyTree { .. } => "CopyTreeError",
            PartsError::CopyIo { .. } | PartsError::CopyLink { .. } => "OSError",
            PartsError::Organize { .. } => "FileOrganizeError",
            PartsError::SortParts(_) => "PartDependencyCycle",
            PartsError::InvalidAction { .. } => "InvalidAction",
            PartsError::BuildSlicesEnvironment => "BuildSlicesEnvironmentError",
            PartsError::ScriptletRun { .. } => "ScriptletRunError",
            PartsError::PluginBuild { .. } => "PluginBuildError",
            PartsError::PluginPull { .. } => "PluginPullError",
            PartsError::PartFilesConflict { .. } => "PartFilesConflict",
            PartsError::OverlayStageConflict { .. } => "OverlayStageConflict",
        }
    }

    /// The `brief` string, matching the Python class.
    pub fn brief(&self) -> String {
        match self {
            PartsError::DependencyCycle { .. } => {
                "A circular dependency chain was detected.".to_string()
            }
            PartsError::Feature { message, .. } => message.clone(),
            PartsError::InvalidPartName { part_name } => {
                format!("A part named {part_name:?} is not defined in the parts list.")
            }
            PartsError::Fileset { name, .. } => {
                format!("Error processing fileset {name:?}")
            }
            PartsError::Organize { part_name, message } => {
                format!("Failed to organize part {part_name:?}: {message}.")
            }
            PartsError::SortParts(_) => "A circular dependency chain was detected.".to_string(),
            PartsError::InvalidAction { message } => message.clone(),
            PartsError::BuildSlicesEnvironment => {
                "Build environment created from build-slices is missing '/bin/bash'.".to_string()
            }
            PartsError::ScriptletRun {
                part_name,
                scriptlet_name,
                exit_code,
                ..
            } => format!("'{scriptlet_name}' in part '{part_name}' failed with code {exit_code}."),
            PartsError::PluginBuild { part_name, .. } => {
                format!("Failed to run the build script for part {part_name:?}.")
            }
            PartsError::PluginPull { part_name } => {
                format!("Failed to run the pull script for part {part_name:?}.")
            }
            PartsError::PartFilesConflict {
                part_name,
                other_part_name,
                conflicting_files,
                partition,
            } => {
                let _ = (other_part_name, conflicting_files, partition);
                format!("Parts {part_name:?} and {other_part_name:?} have conflicting files")
            }
            PartsError::OverlayStageConflict { .. } => {
                "Overlay content conflicting with part content".to_string()
            }
            PartsError::FileCopyNotFound { message } => {
                format!("Failed to copy {message:?}: no such file or directory.")
            }
            PartsError::CopyTree { message } => message.clone(),
            PartsError::CopyIo { message } | PartsError::CopyLink { message } => message.clone(),
        }
    }

    /// The `details` string, matching the Python class.
    pub fn details(&self) -> Option<String> {
        match self {
            PartsError::DependencyCycle { part_names } => part_names
                .as_ref()
                .map(|names| format!("Part processing order: {}", names.join(" -> "))),
            PartsError::Feature { details, .. } => details.clone(),
            PartsError::InvalidPartName { .. } => None,
            PartsError::Fileset { message, .. } => Some(message.clone()),
            PartsError::FileCopyNotFound { .. }
            | PartsError::CopyTree { .. }
            | PartsError::CopyIo { .. }
            | PartsError::CopyLink { .. }
            | PartsError::Organize { .. }
            | PartsError::PartFilesConflict { .. }
            | PartsError::OverlayStageConflict { .. }
            | PartsError::InvalidAction { .. }
            | PartsError::PluginPull { .. }
            | PartsError::SortParts(_) => None,
            PartsError::BuildSlicesEnvironment => Some(
                "Add 'bash_bins' and 'base-files_base' to the 'build-slices' key of one of the parts that declare build slices or to the root-level 'build-slices' key.".to_string(),
            ),
            PartsError::ScriptletRun { .. } => Some(
                "Review the scriptlet and make sure it's correct.".to_string(),
            ),
            PartsError::PluginBuild { stderr, .. } => Some(String::from_utf8_lossy(stderr).into_owned()),
        }
    }

    /// The `resolution` string, matching the Python class.
    pub fn resolution(&self) -> Option<String> {
        match self {
            PartsError::DependencyCycle { .. } => {
                Some("Review the parts definition to remove dependency cycles.".to_string())
            }
            PartsError::Feature { .. } => Some("This operation cannot be executed.".to_string()),
            PartsError::InvalidPartName { .. } => {
                Some("Review the parts definition and make sure it's correct.".to_string())
            }
            PartsError::Fileset { .. } => None,
            PartsError::FileCopyNotFound { .. }
            | PartsError::CopyTree { .. }
            | PartsError::CopyIo { .. }
            | PartsError::CopyLink { .. }
            | PartsError::Organize { .. }
            | PartsError::PartFilesConflict { .. }
            | PartsError::OverlayStageConflict { .. }
            | PartsError::InvalidAction { .. }
            | PartsError::PluginPull { .. }
            | PartsError::SortParts(_) => None,
            PartsError::BuildSlicesEnvironment => Some(
                "Add 'bash_bins' and 'base-files_base' to the 'build-slices' key of one of the parts that declare build slices or to the root-level 'build-slices' key.".to_string(),
            ),
            PartsError::ScriptletRun { .. } => Some(
                "Review the scriptlet and make sure it's correct.".to_string(),
            ),
            PartsError::PluginBuild { plugin_name, .. } => Some(format!(
                "Check the build output and verify the project can work with the {plugin_name:?} plugin."
            )),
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
