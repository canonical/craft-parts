//! Rust extensions for Craft Parts.
//!
//! Compiled to `craft_parts._rs`. These symbols must be re-exported as
//! public for downstream consumers.

use pyo3::prelude::*;

pub mod actions;
#[cfg(feature = "preview-executor")]
pub mod backend;
mod bridge;
#[cfg(feature = "preview-executor")]
pub mod collisions;
mod errors;
#[cfg(feature = "preview-executor")]
pub mod executor;
#[cfg(feature = "preview-executor")]
pub mod file_utils;
#[cfg(feature = "preview-executor")]
pub mod filesets;
#[cfg(feature = "preview-executor")]
pub mod glob;
pub mod lifecycle_error;
#[cfg(feature = "preview-executor")]
pub mod migration;
#[cfg(feature = "preview-executor")]
pub mod organize;
#[cfg(feature = "preview-executor")]
pub mod partitions;
#[cfg(feature = "preview-executor")]
pub mod permissions;
pub mod planner_helpers;
pub mod project_vars;
mod register_submodules;
#[cfg(feature = "preview-executor")]
pub mod scriptlets;
pub mod sequencer;
pub mod state_codec_py;
pub mod state_manager;
pub mod states;
pub mod steps;
pub mod yaml_emitter;

#[pymodule(name = "_rs")]
mod rs {
    use anyhow::Result;

    use super::*;

    #[pymodule_export]
    use crate::errors::errors;

    #[pymodule_export]
    use crate::state_codec_py::state_codec;

    #[pymodule_export]
    use crate::bridge::lifecycle;

    #[pymodule_init]
    fn init(m: &Bound<'_, PyModule>) -> Result<()> {
        use crate::register_submodules::RegisterSubmodules as _;

        m.register_submodules("craft_parts._rs")
    }
}
