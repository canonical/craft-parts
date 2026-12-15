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

"""Source-freshness tests for the Rust planning snapshot boundary."""

import os
from pathlib import Path
from typing import Any

from craft_parts import ActionType, LifecycleManager, Step
from craft_parts._rs.lifecycle import plan_actions as rs_plan_actions
from craft_parts.infos import ProjectOptions
from craft_parts.snapshot import source_specs_for_parts
from craft_parts.sources import sources as source_registry
from craft_parts.state_manager import states
from craft_parts.state_manager.state_manager import get_part_properties


def setup_function() -> None:
    source_registry._SOURCES.clear()


def _local_source_manager(work_dir: Path) -> LifecycleManager:
    source = work_dir / "source"
    source.mkdir(exist_ok=True)
    return LifecycleManager(
        {"parts": {"p1": {"plugin": "nil", "source": str(source)}}},
        application_name="test",
        cache_dir=work_dir / "cache",
        work_dir=work_dir,
    )


def _write_pull_state(lifecycle: LifecycleManager) -> Path:
    part = lifecycle._part_list[0]
    state_path = part.part_state_dir / "pull"
    states.PullState(
        part_properties=get_part_properties(part, part_list=lifecycle._part_list),
        project_options=ProjectOptions.from_project_info(lifecycle.project_info),
    ).write(state_path)
    return state_path


def _capture_source_specs(
    lifecycle: LifecycleManager, mocker: Any
) -> dict[str, list[tuple[str, str, str | None, list[str]]]]:
    """Run a plan and return the source specs handed to the Rust bridge."""
    captured: dict[str, list[tuple[str, str, str | None, list[str]]]] = {}

    def spy(*args: Any, **kwargs: Any) -> Any:
        captured["source_specs"] = args[10]
        return rs_plan_actions(*args, **kwargs)

    mocker.patch("craft_parts.snapshot.plan_actions", spy)
    lifecycle.plan(Step.PULL)
    return captured


def test_source_specs_carry_ignore_outdated(tmp_path: Path, mocker: Any) -> None:
    source = tmp_path / "source"
    source.mkdir()
    lifecycle = LifecycleManager(
        {"parts": {"p1": {"plugin": "nil", "source": str(source)}}},
        application_name="test",
        cache_dir=tmp_path / "cache",
        work_dir=tmp_path,
        ignore_outdated=["ignored/*"],
    )
    _write_pull_state(lifecycle)

    captured = _capture_source_specs(lifecycle, mocker)

    assert captured["source_specs"] == [("p1", str(source), None, ["ignored/*"])]


def test_source_specs_ignore_work_dir_tree(tmp_path: Path, mocker: Any) -> None:
    lifecycle = LifecycleManager(
        {"parts": {"p1": {"plugin": "nil", "source": str(tmp_path)}}},
        application_name="test",
        cache_dir=tmp_path / "cache",
        work_dir=tmp_path,
    )
    _write_pull_state(lifecycle)

    captured = _capture_source_specs(lifecycle, mocker)

    assert captured["source_specs"] == [
        (
            "p1",
            str(tmp_path),
            None,
            ["parts", "stage", "prime", "overlay", "partitions"],
        )
    ]


def test_ignore_outdated_patterns_skip_changed_sources(tmp_path: Path) -> None:
    source = tmp_path / "source"
    source.mkdir()
    (source / "skipped.txt").write_text("content")
    lifecycle = LifecycleManager(
        {"parts": {"p1": {"plugin": "nil", "source": str(source)}}},
        application_name="test",
        cache_dir=tmp_path / "cache",
        work_dir=tmp_path,
        ignore_outdated=["skipped.txt"],
    )
    state_path = _write_pull_state(lifecycle)
    new_mtime = state_path.stat().st_mtime_ns + 1_000_000
    os.utime(source / "skipped.txt", ns=(new_mtime, new_mtime))

    actions = lifecycle.plan(Step.PULL)

    assert len(actions) == 1
    assert actions[0].action_type == ActionType.SKIP
    assert actions[0].reason == "already ran"


def test_source_specs_for_parts_work_dir_inside_source(tmp_path: Path) -> None:
    source = tmp_path / "src"
    source.mkdir()
    lifecycle = LifecycleManager(
        {"parts": {"p1": {"plugin": "nil", "source": str(source)}}},
        application_name="test",
        cache_dir=tmp_path / "cache",
        work_dir=source / "build",
    )

    specs = source_specs_for_parts(
        lifecycle._part_list, source / "build", ["ignored/*"]
    )

    # The work dir sits inside the source tree: its first component is
    # ignored, matching LocalSource.__init__.
    assert specs == [("p1", str(source), None, ["ignored/*", "build"])]


def test_changed_local_source_produces_update(tmp_path: Path) -> None:
    lifecycle = _local_source_manager(tmp_path)
    source_file = tmp_path / "source" / "file.txt"
    source_file.write_text("before")
    state_path = _write_pull_state(lifecycle)
    source_file.write_text("after")
    new_mtime = state_path.stat().st_mtime_ns + 1_000_000
    os.utime(source_file, ns=(new_mtime, new_mtime))

    actions = lifecycle.plan(Step.PULL)

    assert len(actions) == 1
    action = actions[0]
    assert action.action_type == ActionType.UPDATE
    assert action.reason == "source changed"
    assert action.properties.changed_files == ["file.txt"]
    assert action.properties.changed_dirs == []


def test_unchanged_local_source_skips(tmp_path: Path) -> None:
    lifecycle = _local_source_manager(tmp_path)
    (tmp_path / "source" / "file.txt").write_text("content")
    _write_pull_state(lifecycle)

    actions = lifecycle.plan(Step.PULL)

    assert len(actions) == 1
    assert actions[0].action_type == ActionType.SKIP
    assert actions[0].reason == "already ran"
