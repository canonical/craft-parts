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

import json
import logging
from contextlib import suppress
from pathlib import Path
from typing import TYPE_CHECKING

from craft_parts._rs.lifecycle import invalidate_session as _invalidate_session
from craft_parts._rs.lifecycle import plan_actions
from craft_parts.dirs import ProjectDirs
from craft_parts.state_manager.state_manager import get_part_properties

if TYPE_CHECKING:
    from craft_parts.parts import Part
    from craft_parts.steps import Step

logger = logging.getLogger(__name__)

# Ints outside the signed 64-bit range can't round-trip the planning
# boundary: serde_json maps them to u64/f64 lossily and the state parser
# reads them back as lossy floats, so a matching property would never
# compare equal again. The old per-value extractor rejected them outright.
_I64_MIN = -(2**63)
_I64_MAX = 2**63 - 1


def _validate_property_values(value: object) -> None:
    """Reject property values the JSON boundary would silently corrupt.

    ``json.dumps`` itself accepts every int, but the old PyO3 extractor
    raised ValueError for integers outside the signed 64-bit range; keep
    that rejection instead of letting such a property plan and then
    permanently dirty-check as changed. Non-JSON types are left for
    ``json.dumps`` to reject with its TypeError (mapped to ValueError by
    the caller). Deliberately accepted widenings versus the old extractor:
    finite floats round-trip (non-finite floats are rejected by
    ``allow_nan=False``), tuples serialize as arrays, and non-string
    mapping keys are coerced to strings — none of which are producible by
    the built-in marshaling, and each compares coherently across the state
    boundary.
    """
    if isinstance(value, (bool, str, float)) or value is None:
        return
    if isinstance(value, int):
        if not _I64_MIN <= value <= _I64_MAX:
            raise ValueError(
                f"unsupported property value type: integer {value} is outside "
                f"the range [{_I64_MIN}, {_I64_MAX}]"
            )
        return
    if isinstance(value, dict):
        for item in value.values():
            _validate_property_values(item)
    elif isinstance(value, (list, tuple)):
        for item in value:
            _validate_property_values(item)


class PartSnapshot:
    """A plain-data projection of a part for the Rust planner."""

    def __init__(self, part: Part, *, part_list: list[Part]) -> None:
        self.name = part.name
        self.properties = get_part_properties(part, part_list=part_list)
        # The properties cross the private planning boundary as a single
        # JSON string, serialized once here instead of being walked
        # attribute-by-attribute in Rust for every part on every plan.
        try:
            _validate_property_values(self.properties)
            self.properties_json = json.dumps(self.properties, allow_nan=False)
        except TypeError as err:
            raise ValueError(f"unsupported property value type: {err}") from err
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


def invalidate_session(session_id: str) -> None:
    """Invalidate the cached planner session for one lifecycle manager."""
    _invalidate_session(session_id)


def source_specs_for_parts(
    part_list: list[Part],
    work_dir: Path,
    ignore_outdated: list[str] | None = None,
) -> list[tuple[str, str, str | None, list[str]]]:
    """Build the raw source specs the Rust outdatedness walk consumes.

    Each spec is ``(part name, source string, source type, ignore
    patterns)``. The ignore patterns mirror the ones
    ``LocalSource.__init__`` derives from the layout: when the work dir is
    the source dir (or inside it), its top-level parts/stage/prime/overlay
    directories must never register as changed sources.
    """
    dirs = ProjectDirs(work_dir=work_dir)
    work_dir_abs = work_dir.resolve()
    source_specs: list[tuple[str, str, str | None, list[str]]] = []
    for part in part_list:
        source = part.spec.source or ""
        ignore_patterns = list(ignore_outdated or [])
        if source:
            source_abspath = Path(source).absolute()
            if work_dir_abs == source_abspath:
                ignore_patterns.extend(
                    directory.name
                    for directory in (
                        dirs.parts_dir,
                        dirs.stage_dir,
                        dirs.prime_dir,
                        dirs.overlay_dir,
                        dirs.partition_dir,
                    )
                )
            else:
                with suppress(ValueError):
                    rel_work_dir = work_dir_abs.relative_to(source_abspath)
                    # Deep workdirs are cut at the first component.
                    ignore_patterns.append(rel_work_dir.parts[0])
        source_specs.append(
            (part.name, source, part.spec.source_type or None, ignore_patterns)
        )
    return source_specs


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
    ignore_outdated: list[str] | None = None,
    session_id: str = "",
) -> list:
    """Plan via the Rust engine; returns Python Action objects."""
    base_hash_arg = list(base_layer_hash) if base_layer_hash is not None else None
    part_snapshots = build_part_snapshots(part_list)
    # Source outdatedness and state files are collected Rust-side from
    # work_dir; Python supplies the work_dir path and the raw source
    # specs for the outdatedness walk.
    source_specs = source_specs_for_parts(part_list, work_dir, ignore_outdated)

    return plan_actions(
        part_snapshots,
        target_step.name,
        project_vars_part_name,
        project_vars_json,
        # State files are collected Rust-side from work_dir: an empty list
        # makes the bridge walk <work_dir>/parts/<part>/state/ itself.
        [],
        overlay_enabled,
        rerun,
        part_names,
        base_hash_arg,
        str(work_dir),
        source_specs,
        session_id,
    )
