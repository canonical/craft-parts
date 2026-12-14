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

import pytest
from craft_parts import ActionType, LifecycleManager, Step
from craft_parts.infos import ProjectOptions
from craft_parts.snapshot import compute_source_outdated
from craft_parts.sources import sources as source_registry
from craft_parts.sources.errors import SourceUpdateUnsupported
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


def test_source_handler_receives_project_cache_dir(tmp_path: Path, mocker: Any) -> None:
    lifecycle = _local_source_manager(tmp_path)
    _write_pull_state(lifecycle)
    handler_factory = mocker.patch(
        "craft_parts.snapshot.get_source_handler", return_value=None
    )

    lifecycle.plan(Step.PULL)

    assert handler_factory.call_args.kwargs["cache_dir"] == (
        lifecycle.project_info.cache_dir
    )


def test_source_handler_not_constructed_without_pull_state(
    tmp_path: Path, mocker: Any
) -> None:
    lifecycle = _local_source_manager(tmp_path)
    handler_factory = mocker.patch(
        "craft_parts.snapshot.get_source_handler", return_value=None
    )

    actions = lifecycle.plan(Step.PULL)

    assert [action.action_type for action in actions] == [ActionType.RUN]
    handler_factory.assert_not_called()


def test_ignore_outdated_patterns_reach_source_handler(
    tmp_path: Path, mocker: Any
) -> None:
    lifecycle = LifecycleManager(
        {"parts": {"p1": {"plugin": "nil", "source": str(tmp_path)}}},
        application_name="test",
        cache_dir=tmp_path / "cache",
        work_dir=tmp_path,
        ignore_local_sources=["local/*"],
        ignore_outdated=["ignored/*"],
    )
    _write_pull_state(lifecycle)
    handler = mocker.Mock()
    handler.check_if_outdated.return_value = False
    handler_factory = mocker.patch(
        "craft_parts.snapshot.get_source_handler", return_value=handler
    )

    lifecycle.plan(Step.PULL)

    assert handler_factory.call_args.kwargs["ignore_patterns"] == ["local/*"]
    handler.check_if_outdated.assert_called_once_with(
        str(tmp_path / "parts" / "p1" / "state" / "pull"),
        ignore_files=["ignored/*", "local/*"],
    )


def test_source_construction_errors_propagate(tmp_path: Path, mocker: Any) -> None:
    lifecycle = _local_source_manager(tmp_path)
    _write_pull_state(lifecycle)
    mocker.patch(
        "craft_parts.snapshot.get_source_handler",
        side_effect=RuntimeError("invalid source configuration"),
    )

    with pytest.raises(RuntimeError, match="invalid source configuration"):
        lifecycle.plan(Step.PULL)


def test_source_check_errors_propagate(tmp_path: Path, mocker: Any) -> None:
    lifecycle = _local_source_manager(tmp_path)
    _write_pull_state(lifecycle)
    handler = mocker.Mock()
    handler.check_if_outdated.side_effect = OSError("source check failed")
    mocker.patch("craft_parts.snapshot.get_source_handler", return_value=handler)

    with pytest.raises(OSError, match="source check failed"):
        lifecycle.plan(Step.PULL)


def test_source_update_unsupported_is_suppressed(tmp_path: Path, mocker: Any) -> None:
    lifecycle = _local_source_manager(tmp_path)
    _write_pull_state(lifecycle)
    handler = mocker.Mock()
    handler.check_if_outdated.side_effect = SourceUpdateUnsupported("test")
    mocker.patch("craft_parts.snapshot.get_source_handler", return_value=handler)

    actions = lifecycle.plan(Step.PULL)

    assert [action.action_type for action in actions] == [ActionType.SKIP]
    assert actions[0].reason == "already ran"
    handler.check_if_outdated.assert_called_once()


def test_same_source_handler_instance_supplies_outdated_files(
    tmp_path: Path, mocker: Any
) -> None:
    lifecycle = _local_source_manager(tmp_path)
    _write_pull_state(lifecycle)
    handler = mocker.Mock()
    handler.check_if_outdated.return_value = True
    handler.get_outdated_files.return_value = (["file.txt"], ["directory"])
    mocker.patch("craft_parts.snapshot.get_source_handler", return_value=handler)

    outdated = compute_source_outdated(
        lifecycle._part_list, tmp_path, cache_dir=lifecycle.project_info.cache_dir
    )

    assert outdated == {"p1": (["file.txt"], ["directory"])}
    handler.check_if_outdated.assert_called_once_with(
        str(tmp_path / "parts" / "p1" / "state" / "pull")
    )
    handler.get_outdated_files.assert_called_once_with()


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
