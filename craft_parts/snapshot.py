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
from typing import TYPE_CHECKING

from craft_parts._rs.lifecycle import invalidate_session as _invalidate_session
from craft_parts._rs.lifecycle import plan_actions
from craft_parts.dirs import ProjectDirs
from craft_parts.sources import get_source_handler
from craft_parts.sources.errors import SourceUpdateUnsupported
from craft_parts.state_manager.state_manager import get_part_properties
from craft_parts.steps import Step

if TYPE_CHECKING:
    from pathlib import Path

    from craft_parts.executor.backend import LifecycleBackend
    from craft_parts.parts import Part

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
        # get_part_properties: spec + plugin marshal + build-slices union.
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


def compute_source_outdated(
    part_list: list,
    work_dir: Path,
    *,
    cache_dir: Path,
    ignore_outdated: list[str] | None = None,
    backend: LifecycleBackend | None = None,
) -> dict[str, tuple[list[str], list[str]]]:
    """Compute per-part source outdatedness (files, dirs) via source handlers.

    Mirrors the check the Python StateManager does in check_if_outdated
    for the PULL step: a part's source handler is asked if the pulled
    sources changed relative to the state file; if so, its outdated
    files/dirs lists are recorded.
    """
    out: dict[str, tuple[list[str], list[str]]] = {}
    for part in part_list:
        if not part.spec.source:
            continue
        state_file = work_dir / "parts" / part.name / "state" / Step.PULL.name.lower()
        if not state_file.is_file():
            continue
        if backend is not None:
            try:
                if backend.source_check_if_outdated(
                    part.name, state_file, ignore_files=ignore_outdated
                ):
                    out[part.name] = backend.source_get_outdated_files(part.name)
            except SourceUpdateUnsupported:
                continue
            continue
        handler = get_source_handler(
            cache_dir=cache_dir,
            part=part,
            project_dirs=ProjectDirs(work_dir=work_dir),
            ignore_patterns=ignore_outdated,
        )
        if handler is None:
            continue
        try:
            if handler.check_if_outdated(str(state_file)):
                files, dirs = handler.get_outdated_files()
                out[part.name] = (list(files), list(dirs))
        except SourceUpdateUnsupported:
            continue
    return out


def collect_state_files_from(work_dir: Path) -> list[tuple[str, str, str, int]]:
    """Collect (part_name, step_name, yaml_text, mtime_ns) for on-disk states."""
    out: list[tuple[str, str, str, int]] = []
    parts_dir = work_dir / "parts"
    if not parts_dir.is_dir():
        return out
    for part_dir in parts_dir.iterdir():
        state_dir = part_dir / "state"
        if not state_dir.is_dir():
            continue
        for step in list(Step):
            path = state_dir / step.name.lower()
            if path.is_file():
                out.append(
                    (
                        part_dir.name,
                        step.name,
                        path.read_text(),
                        path.stat().st_mtime_ns,
                    )
                )
    return out


def invalidate_session(session_id: str) -> None:
    """Invalidate the cached planner session for one lifecycle manager."""
    _invalidate_session(session_id)


# Too many parameters mirrors the Rust engine's planning inputs.
def plan_with_rust(  # noqa: PLR0913
    part_list: list,
    target_step: Step,
    *,
    rerun: bool,
    part_names: list[str] | None,
    project_vars_json: str,
    project_vars_part_name: str | None,
    overlay_enabled: bool,
    base_layer_hash: bytes | None,
    work_dir: Path,
    cache_dir: Path,
    ignore_outdated: list[str] | None = None,
    session_id: str = "",
    backend: LifecycleBackend | None = None,
) -> list:
    """Plan via the Rust engine; returns Python Action objects."""
    base_hash_arg = list(base_layer_hash) if base_layer_hash is not None else None
    part_snapshots = build_part_snapshots(part_list)
    source_outdated = compute_source_outdated(
        part_list,
        work_dir,
        cache_dir=cache_dir,
        ignore_outdated=ignore_outdated,
        backend=backend,
    )
    source_outdated_flat = [
        (name, files, dirs) for name, (files, dirs) in source_outdated.items()
    ]

    return plan_actions(
        part_snapshots,
        target_step.name,
        project_vars_part_name,
        project_vars_json,
        collect_state_files_from(work_dir),
        overlay_enabled,
        rerun,
        part_names,
        base_hash_arg,
        str(work_dir),
        source_outdated_flat,
        session_id,
    )
