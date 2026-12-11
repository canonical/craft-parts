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

from craft_parts import ActionType, LifecycleManager, Step
from craft_parts.infos import ProjectOptions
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
