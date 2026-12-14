# -*- Mode:Python; indent-tabs-mode:nil; tab-width:4 -*-
#
# Copyright 2021-2023 Canonical Ltd.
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

import textwrap
import time
from pathlib import Path

import pytest
from craft_parts import LifecycleManager
from craft_parts.actions import Action, ActionType
from craft_parts.steps import Step


def _lifecycle(parts: dict[str, dict[str, object]]) -> LifecycleManager:
    return LifecycleManager({"parts": parts}, application_name="test", cache_dir=Path())


@pytest.fixture(autouse=True)
def setup_feature(enable_overlay_feature):
    return


_pull_state_foo = textwrap.dedent(
    """\
    part-properties:
      plugin: nil
      source-subdir: ''
      source-type: ''
      source-depth: 0
      source-branch: ''
      source-tag: ''
      source-commit: ''
      source-submodules: null
      stage-packages: []
      stage-slices: []
      overlay-packages: []
      overlay-recommended-packages: []
    project_options:
      target_arch: amd64
    assets:
      stage-packages:
      - fake-package-foo=1
    """
)

_build_state_foo = textwrap.dedent(
    """\
    part-properties:
      plugin: nil
      after: []
      stage-packages: []
      disable-parallel: False
      build-packages: []
      build-snaps: []
      build-slices: []
      organize: {}
      build-attributes: []
      build-environment: []
    project_options:
      target_arch: amd64
    assets: {}
    """
)

_pull_state_bar = textwrap.dedent(
    """\
    part-properties:
      plugin: nil
      source-subdir: ''
      source-type: ''
      source-depth: 0
      source-branch: ''
      source-tag: ''
      source-commit: ''
      source-submodules: null
      stage-packages: []
      stage-slices: []
      overlay-packages: []
      overlay-recommended-packages: []
    project_options:
      target_arch: amd64
    assets:
      stage-packages:
      - fake-package-bar=2
    """
)


@pytest.fixture
def pull_state(new_dir):
    # build current state
    Path(new_dir / "parts/foo/state").mkdir(parents=True)
    Path(new_dir / "parts/bar/state").mkdir(parents=True)
    Path(new_dir / "parts/foo/state/pull").write_text(_pull_state_foo)
    Path(new_dir / "parts/bar/state/pull").write_text(_pull_state_bar)


@pytest.mark.usefixtures("new_dir")
class TestSequencerPlan:
    """Verify action planning sanity."""

    def test_plan_default_parts(self):
        lifecycle = _lifecycle(
            {
                "foo": {"plugin": "nil"},
                "bar": {"plugin": "nil"},
            }
        )

        actions = lifecycle.plan(Step.PRIME)
        assert actions == [
            Action("bar", Step.PULL, action_type=ActionType.RUN),
            Action("foo", Step.PULL, action_type=ActionType.RUN),
            Action("bar", Step.OVERLAY, action_type=ActionType.RUN),
            Action("foo", Step.OVERLAY, action_type=ActionType.RUN),
            Action("bar", Step.BUILD, action_type=ActionType.RUN),
            Action("foo", Step.BUILD, action_type=ActionType.RUN),
            Action("bar", Step.STAGE, action_type=ActionType.RUN),
            Action("foo", Step.STAGE, action_type=ActionType.RUN),
            Action("bar", Step.PRIME, action_type=ActionType.RUN),
            Action("foo", Step.PRIME, action_type=ActionType.RUN),
        ]

    def test_plan_dependencies(self):
        lifecycle = _lifecycle(
            {
                "foo": {"plugin": "nil", "after": ["bar"]},
                "bar": {"plugin": "nil"},
            }
        )

        # pylint: disable=line-too-long
        # fmt: off
        actions = lifecycle.plan(Step.PRIME)
        assert actions == [
            Action("bar", Step.PULL, action_type=ActionType.RUN),
            Action("foo", Step.PULL, action_type=ActionType.RUN),
            Action("bar", Step.OVERLAY, action_type=ActionType.RUN),
            Action("foo", Step.OVERLAY, action_type=ActionType.RUN),
            Action("bar", Step.BUILD, action_type=ActionType.RUN),
            Action("bar", Step.PULL, action_type=ActionType.SKIP, reason="already ran"),
            Action("bar", Step.OVERLAY, action_type=ActionType.SKIP, reason="already ran"),
            Action("bar", Step.BUILD, action_type=ActionType.SKIP, reason="already ran"),
            Action("bar", Step.STAGE, action_type=ActionType.RUN, reason="required to build 'foo'"),
            Action("foo", Step.BUILD, action_type=ActionType.RUN),
            Action("bar", Step.STAGE, action_type=ActionType.SKIP, reason="already ran"),
            Action("foo", Step.STAGE, action_type=ActionType.RUN),
            Action("bar", Step.PRIME, action_type=ActionType.RUN),
            Action("foo", Step.PRIME, action_type=ActionType.RUN),
        ]
        # fmt: on

    def test_plan_specific_part(self):
        lifecycle = _lifecycle(
            {
                "foo": {"plugin": "nil"},
                "bar": {"plugin": "nil"},
            }
        )

        actions = lifecycle.plan(Step.PRIME, part_names=["bar"])
        assert actions == [
            Action("bar", Step.PULL, action_type=ActionType.RUN),
            Action("bar", Step.OVERLAY, action_type=ActionType.RUN),
            Action("bar", Step.BUILD, action_type=ActionType.RUN),
            Action("bar", Step.STAGE, action_type=ActionType.RUN),
            Action("bar", Step.PRIME, action_type=ActionType.RUN),
        ]

    @pytest.mark.parametrize("rerun", [False, True])
    @pytest.mark.usefixtures("pull_state")
    def test_plan_requested_part_step(self, rerun):
        lifecycle = _lifecycle({"foo": {"plugin": "nil"}})

        actions = lifecycle.plan(Step.PULL, part_names=["foo"], rerun=rerun)

        if rerun:
            assert actions == [
                Action(
                    "foo", Step.PULL, action_type=ActionType.RERUN, reason="rerun step"
                ),
            ]
        else:
            assert actions == [
                Action(
                    "foo", Step.PULL, action_type=ActionType.SKIP, reason="already ran"
                ),
            ]

    @pytest.mark.usefixtures("pull_state")
    def test_plan_dirty_step(self):
        lifecycle = _lifecycle({"foo": {"plugin": "dump", "source": "."}})
        # Keep source consistent so the plugin is the only dirty property.
        Path("parts/foo/state/pull").write_text(
            _pull_state_foo.replace(
                "part-properties:\n  plugin: nil",
                "part-properties:\n  plugin: nil\n  source: .",
            )
        )

        actions = lifecycle.plan(Step.PULL)

        assert actions == [
            Action(
                part_name="foo",
                step=Step.PULL,
                action_type=ActionType.RERUN,
                reason="'plugin' property changed",
            ),
        ]

    @pytest.mark.usefixtures("pull_state")
    def test_plan_outdated_step(self):
        # touch pull step state
        Path("parts/foo/state/build").write_text(_build_state_foo)
        time.sleep(0.1)
        Path("parts/foo/state/pull").write_text(_pull_state_foo)

        lifecycle = _lifecycle({"foo": {"plugin": "nil"}})

        actions = lifecycle.plan(Step.BUILD)

        assert actions == [
            Action(
                part_name="foo",
                step=Step.PULL,
                action_type=ActionType.SKIP,
                reason="already ran",
            ),
            Action(part_name="foo", step=Step.OVERLAY),
            Action(
                part_name="foo",
                step=Step.BUILD,
                action_type=ActionType.UPDATE,
                reason="'PULL' step changed",
            ),
        ]


@pytest.mark.usefixtures("new_dir", "pull_state")
class TestSequencerStates:
    """Check existing state loading."""

    def test_plan_load_state(self):
        lifecycle = _lifecycle(
            {
                "foo": {"plugin": "nil"},
                "bar": {"plugin": "nil"},
            }
        )

        actions = lifecycle.plan(Step.BUILD)
        assert actions == [
            Action("bar", Step.PULL, action_type=ActionType.SKIP, reason="already ran"),
            Action("foo", Step.PULL, action_type=ActionType.SKIP, reason="already ran"),
            Action("bar", Step.OVERLAY, action_type=ActionType.RUN),
            Action("foo", Step.OVERLAY, action_type=ActionType.RUN),
            Action("bar", Step.BUILD, action_type=ActionType.RUN),
            Action("foo", Step.BUILD, action_type=ActionType.RUN),
        ]

    def test_plan_reload_state(self):
        lifecycle = _lifecycle(
            {
                "foo": {"plugin": "nil"},
                "bar": {"plugin": "nil"},
            }
        )

        lifecycle.plan(Step.PULL)
        Path("parts/foo/state/pull").unlink()
        Path("parts/bar/state/pull").unlink()

        actions = lifecycle.plan(Step.BUILD)
        assert actions == [
            Action("bar", Step.PULL, action_type=ActionType.SKIP, reason="already ran"),
            Action("foo", Step.PULL, action_type=ActionType.SKIP, reason="already ran"),
            Action("bar", Step.OVERLAY, action_type=ActionType.RUN),
            Action("foo", Step.OVERLAY, action_type=ActionType.RUN),
            Action("bar", Step.BUILD, action_type=ActionType.RUN),
            Action("foo", Step.BUILD, action_type=ActionType.RUN),
        ]

        lifecycle.reload_state()

        actions = lifecycle.plan(Step.BUILD)
        assert actions == [
            Action("bar", Step.PULL, action_type=ActionType.RUN),
            Action("foo", Step.PULL, action_type=ActionType.RUN),
            Action("bar", Step.OVERLAY, action_type=ActionType.RUN),
            Action("foo", Step.OVERLAY, action_type=ActionType.RUN),
            Action("bar", Step.BUILD, action_type=ActionType.RUN),
            Action("foo", Step.BUILD, action_type=ActionType.RUN),
        ]
