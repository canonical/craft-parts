//! Rust extensions for Craft Parts.
//!
//! Compiled to `craft_parts._rs`. These symbols must be re-exported as
//! public for downstream consumers.

use pyo3::prelude::*;

pub mod actions;
pub mod backend;
mod bridge;
pub mod collisions;
mod errors;
pub mod execution_bridge;
pub mod executor;
pub mod file_utils;
pub mod filesets;
pub mod glob;
pub mod lifecycle_error;
pub mod migration;
pub mod organize;
pub mod partitions;
pub mod permissions;
pub mod planner_helpers;
pub mod project_vars;
mod register_submodules;
pub mod scriptlets;
pub mod sequencer;
pub mod snapshot_builder;
pub mod source_check;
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

    #[pymodule_export]
    use crate::execution_bridge::execution;

    #[pymodule_init]
    fn init(m: &Bound<'_, PyModule>) -> Result<()> {
        use crate::register_submodules::RegisterSubmodules as _;

        m.register_submodules("craft_parts._rs")
    }
}
