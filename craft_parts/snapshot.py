# -*- Mode:Python; indent-tabs-mode:nil; tab-width:4 -*-
#
# Copyright 2026 Canonical Ltd.
#
# This program is free software; you can redistribute it and/or
# modify it under the terms of the GNU Lesser General Public
# License version 3 as published by the Free Software Foundation.
#
# This program is distributed in the hope that it will be useful,
# but WITHOUT ANY WARRANTY; without even the implied warranty of
# MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the GNU
# Lesser General Public License for more details.
#
# You should have received a copy of the GNU Lesser General Public License
# along with this program.  If not, see <http://www.gnu.org/licenses/>.

"""LifecycleManager snapshot building and Rust delegation helpers.

The snapshot is plain data (JSON-compatible) consumed by the Rust
planning engine via ``craft_parts._rs.lifecycle.plan_actions``.
"""

from __future__ import annotations

import logging
from typing import TYPE_CHECKING

from craft_parts._rs.lifecycle import plan_actions

if TYPE_CHECKING:
    from pathlib import Path

    from craft_parts.parts import Part
    from craft_parts.steps import Step

logger = logging.getLogger(__name__)


class PartSnapshot:
    """A plain-data projection of a part for the Rust planner."""

    def __init__(self, part: Part, *, part_list: list[Part]) -> None:
        self.name = part.name
        # get_part_properties: spec + plugin marshal + build-slices union.
        from craft_parts.state_manager.state_manager import (  # noqa: PLC0415
            get_part_properties,
        )

        self.properties = get_part_properties(part, part_list=part_list)
        self.organizes_to_overlay = part.organizes_to_overlay
        self.has_overlay = part.has_overlay
        self.dependencies = list(part.dependencies)
        self.plugin_pull_properties = part.plugin_properties.get_pull_properties()
        self.plugin_build_properties = part.plugin_properties.get_build_properties()
        self.overlay_packages = list(part.spec.overlay_packages)
        self.overlay_recommended_packages = list(part.spec.overlay_recommended_packages)
        self.overlay_files = list(part.spec.overlay_files)
        self.overlay_script = part.spec.overlay_script
        self.override_overlay = part.spec.override_overlay


def build_part_snapshots(part_list: list[Part]) -> list[PartSnapshot]:
    """Build snapshots for all parts (with the build-slices union)."""
    return [PartSnapshot(part, part_list=part_list) for part in part_list]


# Too many parameters mirrors the Rust engine's planning inputs.
def plan_with_rust(  # noqa: PLR0913
    part_list: list[Part],
    target_step: Step,
    *,
    rerun: bool,
    part_names: list[str] | None,
    project_vars_json: str,
    project_vars_part_name: str | None,
    overlay_enabled: bool,
    base_layer_hash: bytes | None,
    work_dir: Path,
    session_id: str = "",
) -> list:
    """Plan via the Rust engine; returns Python Action objects."""
    base_hash_arg = list(base_layer_hash) if base_layer_hash is not None else None
    part_snapshots = build_part_snapshots(part_list)
    # Source outdatedness and state files are collected Rust-side from
    # work_dir; Python only supplies the work_dir path.
    return plan_actions(
        part_snapshots,
        target_step.name,
        project_vars_part_name,
        project_vars_json,
        [],
        overlay_enabled,
        rerun,
        part_names,
        base_hash_arg,
        str(work_dir),
        None,
        session_id,
    )
