# -*- Mode:Python; indent-tabs-mode:nil; tab-width:4 -*-
#
# Copyright 2021-2024 Canonical Ltd.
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

import os
import sys
import textwrap
from pathlib import Path

import craft_parts
import pytest
import yaml
from craft_parts import (
    Action,
    ActionType,
    Part,
    ProjectVar,
    ProjectVarInfo,
    Step,
    errors,
)
from craft_parts.state_manager import states

from tests import TESTS_DIR


@pytest.fixture(autouse=True)
def setup_feature(enable_overlay_feature):
    return


@pytest.fixture(autouse=True)
def setup_fixture(new_dir, mocker):
    craftctl = Path("craftctl")
    craftctl.write_text(f"#!{sys.executable}\nfrom craft_parts import ctl\nctl.main()")
    craftctl.chmod(0o755)

    mocker.patch.dict(
        os.environ,
        {
            "PATH": "/bin" + os.pathsep + str(new_dir),
            "PYTHONPATH": str(TESTS_DIR.parent),
        },
    )

    mocker.patch("craft_parts.utils.os_utils.mount")
    mocker.patch("craft_parts.utils.os_utils.mount_overlayfs")
    mocker.patch("craft_parts.utils.os_utils.umount")


def test_craftctl_default(new_dir, partitions, capfd, mocker):
    mocker.patch("craft_parts.lifecycle_manager._ensure_overlay_supported")
    mocker.patch("craft_parts.overlays.OverlayManager.refresh_packages_list")

    parts_yaml = textwrap.dedent(
        """\
        parts:
          foo:
            plugin: dump
            source: foo
            override-pull: |
              echo "pull step"
              craftctl default
            overlay-script: |
              echo "overlay step"
            override-build: |
              echo "build step"
              craftctl default
            override-stage: |
              echo "stage step"
              craftctl default
            override-prime: |
              echo "prime step"
              craftctl default
        """
    )
    parts = yaml.safe_load(parts_yaml)

    Path("foo").mkdir()
    Path("foo/foo.txt").touch()

    lf = craft_parts.LifecycleManager(
        parts,
        application_name="test_ctl",
        cache_dir=new_dir,
        base_layer_dir=new_dir,
        base_layer_hash=b"hash",
        partitions=partitions,
    )

    # Check if planning resulted in the correct list of actions.
    actions = lf.plan(Step.PRIME)
    assert actions == [
        Action("foo", Step.PULL),
        Action("foo", Step.OVERLAY),
        Action("foo", Step.BUILD),
        Action("foo", Step.STAGE),
        Action("foo", Step.PRIME),
    ]

    # Execute each step and verify if scriptlet and built-in handler
    # ran as expected.

    with lf.action_executor() as ctx:
        # Execute the pull step. The source file must have been
        # copied to the part src directory.
        ctx.execute(actions[0])
        captured = capfd.readouterr()
        assert captured.out == "pull step\n"
        assert Path("parts/foo/src/foo.txt").exists()
        assert Path("parts/foo/install/foo.txt").exists() is False
        assert Path("stage/foo.txt").exists() is False
        assert Path("prime/foo.txt").exists() is False

        # Execute the overlay step and add a file to the overlay
        # directory to track file migration.
        ctx.execute(actions[1])
        captured = capfd.readouterr()
        Path("parts/foo/layer/ovl.txt").touch()
        assert captured.out == "overlay step\n"

        # Execute the build step. The source file must have been
        # copied to the part install directory.
        ctx.execute(actions[2])
        captured = capfd.readouterr()
        assert captured.out == "build step\n"
        assert Path("parts/foo/install/foo.txt").exists()
        assert Path("stage/foo.txt").exists() is False
        assert Path("stage/ovl.txt").exists() is False
        assert Path("prime/foo.txt").exists() is False
        assert Path("prime/ovl.txt").exists() is False

        # Execute the stage step. Both source and overlay files
        # must be in the stage directory.
        ctx.execute(actions[3])
        captured = capfd.readouterr()
        assert captured.out == "stage step\n"
        assert Path("stage/foo.txt").exists()
        assert Path("stage/ovl.txt").exists()
        assert Path("prime/foo.txt").exists() is False
        assert Path("prime/ovl.txt").exists() is False

        # Execute the prime step. Both source and overlay files
        # must be in the prime directory.
        ctx.execute(actions[4])
        captured = capfd.readouterr()
        assert captured.out == "prime step\n"
        assert Path("prime/foo.txt").exists()
        assert Path("prime/ovl.txt").exists()


def test_craftctl_default_arguments(new_dir, partitions, capfd):
    parts_yaml = textwrap.dedent(
        """\
        parts:
          foo:
            plugin: nil
            override-pull: craftctl default argument
        """
    )
    parts = yaml.safe_load(parts_yaml)

    lf = craft_parts.LifecycleManager(
        parts,
        application_name="test_ctl",
        cache_dir=new_dir,
        base_layer_dir=new_dir,
        base_layer_hash=b"hash",
        partitions=partitions,
    )

    expected = "override-pull' in part 'foo' failed with code 1"
    with pytest.raises(errors.ScriptletRunError, match=expected):
        with lf.action_executor() as ctx:
            ctx.execute(Action("foo", Step.PULL))

    captured = capfd.readouterr()
    assert "invalid arguments to command 'default'" in captured.err


def test_craftctl_set(new_dir, partitions):
    parts_yaml = textwrap.dedent(
        """\
        parts:
          foo:
            plugin: nil
            override-pull: |
              craftctl set myvar=myvalue
        """
    )
    parts = yaml.safe_load(parts_yaml)

    lf = craft_parts.LifecycleManager(
        parts,
        application_name="test_set",
        cache_dir=new_dir,
        project_vars_part_name="foo",
        project_vars={"myvar": ""},
        partitions=partitions,
    )
    with lf.action_executor() as ctx:
        ctx.execute(Action("foo", Step.PULL))
    assert lf.project_info.get_project_var("myvar") == "myvalue"


def test_craftctl_set_nested(new_dir, partitions):
    parts_yaml = textwrap.dedent(
        """\
        parts:
          foo:
            plugin: nil
            override-pull: |
              craftctl set myvar.mysubvar=myvalue
        """
    )
    parts = yaml.safe_load(parts_yaml)

    lf = craft_parts.LifecycleManager(
        parts,
        application_name="test_set",
        cache_dir=new_dir,
        project_vars=ProjectVarInfo.unmarshal(
            {"myvar": {"mysubvar": ProjectVar(part_name="foo").marshal()}}
        ),
        partitions=partitions,
    )
    with lf.action_executor() as ctx:
        ctx.execute(Action("foo", Step.PULL))
    assert lf.project_info.get_project_var("myvar.mysubvar") == "myvalue"


def test_craftctl_set_multiple(new_dir, partitions, capfd):
    parts_yaml = textwrap.dedent(
        """\
        parts:
          foo:
            plugin: nil
            override-pull: |
              craftctl set myvar=myvalue myvar2=myvalue2
        """
    )
    parts = yaml.safe_load(parts_yaml)

    lf = craft_parts.LifecycleManager(
        parts,
        application_name="test_set",
        cache_dir=new_dir,
        project_vars_part_name="foo",
        project_vars={"myvar": "", "myvar2": ""},
        partitions=partitions,
    )

    expected = "override-pull' in part 'foo' failed with code 1"
    with pytest.raises(errors.ScriptletRunError, match=expected):
        with lf.action_executor() as ctx:
            ctx.execute(Action("foo", Step.PULL))

    captured = capfd.readouterr()
    assert "invalid arguments to command 'set'" in captured.err


def test_craftctl_set_bad_part_name(new_dir, partitions, capfd):
    parts_yaml = textwrap.dedent(
        """\
        parts:
          foo:
            plugin: nil
            override-pull: |
              craftctl set myvar=myvalue
        """
    )
    parts = yaml.safe_load(parts_yaml)

    lf = craft_parts.LifecycleManager(
        parts,
        application_name="test_set",
        cache_dir=new_dir,
        project_vars_part_name="bar",
        project_vars={"myvar": "x"},
        partitions=partitions,
    )

    expected = "override-pull' in part 'foo' failed with code 1"
    with pytest.raises(errors.ScriptletRunError, match=expected):
        with lf.action_executor() as ctx:
            ctx.execute(Action("foo", Step.PULL))

    captured = capfd.readouterr()
    assert "variable 'myvar' can only be set in part 'bar'" in captured.err


def test_craftctl_set_no_part_name(new_dir, partitions, capfd):
    parts_yaml = textwrap.dedent(
        """\
        parts:
          foo:
            plugin: nil
            override-pull: |
              craftctl set myvar=myvalue
        """
    )
    parts = yaml.safe_load(parts_yaml)

    lf = craft_parts.LifecycleManager(
        parts,
        application_name="test_set",
        cache_dir=new_dir,
        project_vars={"myvar": "x"},
        partitions=partitions,
    )

    expected = "override-pull' in part 'foo' failed with code 1"
    with pytest.raises(errors.ScriptletRunError, match=expected):
        with lf.action_executor() as ctx:
            ctx.execute(Action("foo", Step.PULL))

    captured = capfd.readouterr()
    assert (
        "variable 'myvar' can only be set in a part that adopts external metadata"
        in captured.err
    )


def test_craftctl_set_multiple_parts(new_dir, partitions, capfd):
    parts_yaml = textwrap.dedent(
        """\
        parts:
          foo:
            plugin: nil
            override-pull: |
              craftctl set myvar=myvalue
          bar:
            plugin: nil
            override-pull: |
              craftctl set myvar2=myvalue2
        """
    )
    parts = yaml.safe_load(parts_yaml)

    lf = craft_parts.LifecycleManager(
        parts,
        application_name="test_set",
        cache_dir=new_dir,
        project_vars_part_name="foo",
        project_vars={"myvar": "x", "myvar2": "y"},
        partitions=partitions,
    )
    with lf.action_executor() as ctx:
        ctx.execute(Action("foo", Step.PULL))
        expected = "override-pull' in part 'bar' failed with code 1"
        with pytest.raises(errors.ScriptletRunError, match=expected):
            ctx.execute(Action("bar", Step.PULL))

    assert lf.project_info.get_project_var("myvar") == "myvalue"
    assert lf.project_info.get_project_var("myvar2") == "y"

    captured = capfd.readouterr()
    assert "variable 'myvar2' can only be set in part 'foo'" in captured.err


def test_craftctl_set_error(new_dir, partitions, capfd, mocker):
    parts_yaml = textwrap.dedent(
        """\
        parts:
          foo:
            plugin: nil
            override-pull: |
              craftctl set myvar=myvalue
        """
    )
    parts = yaml.safe_load(parts_yaml)

    lf = craft_parts.LifecycleManager(
        parts,
        application_name="test_set",
        cache_dir=new_dir,
        project_vars_part_name="foo",
        partitions=partitions,
    )

    expected = "override-pull' in part 'foo' failed with code 1"
    with pytest.raises(errors.ScriptletRunError, match=expected):
        with lf.action_executor() as ctx:
            ctx.execute(Action("foo", Step.PULL))

    captured = capfd.readouterr()
    assert "'myvar' not in project variables" in captured.err


def test_craftctl_set_only_once(new_dir, partitions, capfd, mocker):  # see LP #1831135
    parts_yaml = textwrap.dedent(
        """\
        parts:
          part1:
            plugin: nil
            override-pull: |
              craftctl default
              craftctl set version=xx

          part2:
            plugin: nil
            after: [part1]
        """
    )
    parts = yaml.safe_load(parts_yaml)

    lf = craft_parts.LifecycleManager(
        parts,
        application_name="test_set",
        cache_dir=new_dir,
        project_vars_part_name="part1",
        project_vars={"version": ""},
        partitions=partitions,
    )

    assert lf.project_info.get_project_var("version", raw_read=True) == ""

    actions = lf.plan(Step.BUILD)
    with lf.action_executor() as ctx:
        ctx.execute(actions)

    assert lf.project_info.get_project_var("version") == "xx"

    # change something in part1 to make it dirty
    parts["parts"]["part1"]["override-pull"] += "\necho foo"

    # now build only part2 so that pull order will be reversed
    lf = craft_parts.LifecycleManager(
        parts,
        application_name="test_set",
        cache_dir=new_dir,
        project_vars_part_name="part1",
        project_vars={"version": ""},
        partitions=partitions,
    )

    assert lf.project_info.get_project_var("version", raw_read=True) == ""

    # execution of actions must succeed
    actions = lf.plan(Step.BUILD, part_names=["part2"])
    with lf.action_executor() as ctx:
        ctx.execute(actions)

    assert lf.project_info.get_project_var("version") == "xx"


def test_craftctl_update_project_vars(new_dir, partitions, capfd, mocker):
    parts_yaml = textwrap.dedent(
        """\
        parts:
          part1:
            plugin: nil
            override-pull: |
              craftctl default
              craftctl set version=xx

          part2:
            plugin: nil
            after: [part1]
        """
    )
    parts = yaml.safe_load(parts_yaml)

    lf = craft_parts.LifecycleManager(
        parts,
        application_name="test_set",
        cache_dir=new_dir,
        project_vars_part_name="part1",
        project_vars={"version": ""},
        partitions=partitions,
    )

    assert lf.project_info.get_project_var("version", raw_read=True) == ""

    actions = lf.plan(Step.BUILD)
    with lf.action_executor() as ctx:
        ctx.execute(actions)

    assert lf.project_info.get_project_var("version") == "xx"

    # re-execute the lifecycle with no changes
    lf = craft_parts.LifecycleManager(
        parts,
        application_name="test_set",
        cache_dir=new_dir,
        project_vars_part_name="part1",
        project_vars={"version": ""},
        partitions=partitions,
    )

    assert lf.project_info.get_project_var("version", raw_read=True) == ""

    actions = lf.plan(Step.BUILD)

    # all actions should be skipped
    for action in actions:
        assert action.action_type == ActionType.SKIP

    with lf.action_executor() as ctx:
        ctx.execute(actions)

    assert lf.project_info.get_project_var("version") == "xx"


def test_craftctl_get_error(new_dir, partitions, capfd, mocker):
    parts_yaml = textwrap.dedent(
        """\
        parts:
          foo:
            plugin: nil
            override-pull: |
              craftctl get myvar
        """
    )
    parts = yaml.safe_load(parts_yaml)

    lf = craft_parts.LifecycleManager(
        parts, application_name="test_set", cache_dir=new_dir, partitions=partitions
    )

    expected = "override-pull' in part 'foo' failed with code 1"
    with pytest.raises(errors.ScriptletRunError, match=expected):
        with lf.action_executor() as ctx:
            ctx.execute(Action("foo", Step.PULL))

    captured = capfd.readouterr()
    assert "'myvar' not in project variables" in captured.err


def test_craftctl_set_argument_error(new_dir, partitions, capfd, mocker):
    parts_yaml = textwrap.dedent(
        """\
        parts:
          foo:
            plugin: nil
            override-pull: |
              craftctl set myvar
        """
    )
    parts = yaml.safe_load(parts_yaml)

    lf = craft_parts.LifecycleManager(
        parts,
        application_name="test_set",
        cache_dir=new_dir,
        project_vars_part_name="foo",
        partitions=partitions,
    )

    expected = "override-pull' in part 'foo' failed with code 1"
    with pytest.raises(errors.ScriptletRunError, match=expected):
        with lf.action_executor() as ctx:
            ctx.execute(Action("foo", Step.PULL))

    captured = capfd.readouterr()
    assert "invalid arguments to command 'set' (want key=value)" in captured.err


def test_craftctl_set_consume(new_dir, partitions, capfd):
    parts_yaml = textwrap.dedent(
        """\
        parts:
          foo:
            plugin: nil
            override-pull: |
              craftctl set myvar=val1
            override-build: |
              craftctl get myvar
              craftctl set myvar=val2
        """
    )
    parts = yaml.safe_load(parts_yaml)

    lf = craft_parts.LifecycleManager(
        parts,
        application_name="test_set",
        cache_dir=new_dir,
        project_vars_part_name="foo",
        project_vars={"myvar": ""},
        partitions=partitions,
    )
    with lf.action_executor() as ctx:
        ctx.execute(Action("foo", Step.PULL))
        assert lf.project_info.get_project_var("myvar", raw_read=True) == "val1"

        expected = "override-build' in part 'foo' failed with code 1"
        with pytest.raises(errors.ScriptletRunError, match=expected):
            ctx.execute(Action("foo", Step.BUILD))

        captured = capfd.readouterr()
        assert captured.out == "val1\n"
        assert "variable 'myvar' can be set only once" in captured.err


def test_craftctl_project_vars_from_state(new_dir, partitions):
    parts_yaml = textwrap.dedent(
        """\
        parts:
          foo:
            plugin: nil
            override-pull: |
              craftctl set myvar=val1
        """
    )
    parts = yaml.safe_load(parts_yaml)

    # run the lifecycle and execute pull. The pull scriptlet sets
    # a project variable to "val1"

    lf = craft_parts.LifecycleManager(
        parts,
        application_name="test_set",
        cache_dir=new_dir,
        project_vars_part_name="foo",
        project_vars={"myvar": ""},
        partitions=partitions,
    )

    actions = lf.plan(Step.PULL)

    with lf.action_executor() as ctx:
        ctx.execute(actions)

    # run the lifecycle again and execute build. The pull step is
    # skipped because it already ran, but the variable value set
    # in the previous execution must be

    lf = craft_parts.LifecycleManager(
        parts,
        application_name="test_set",
        cache_dir=new_dir,
        project_vars_part_name="foo",
        project_vars={"myvar": ""},
        partitions=partitions,
    )

    actions = lf.plan(Step.BUILD)

    with lf.action_executor() as ctx:
        ctx.execute(actions)

    assert lf.project_info.get_project_var("myvar") == "val1"


def test_craftctl_project_vars_write_once_from_state(new_dir, partitions, capfd):
    parts_yaml = textwrap.dedent(
        """\
        parts:
          foo:
            plugin: nil
            override-pull: |
              craftctl set myvar=val1
            override-prime: |
              craftctl set myvar2=val2
              craftctl set myvar=val2
        """
    )
    parts = yaml.safe_load(parts_yaml)

    # run the lifecycle. The pull scriptlet sets a project variable
    # to "val1". Plan for more than one step to generate multiple skipped
    # steps in the second run.

    lf = craft_parts.LifecycleManager(
        parts,
        application_name="test_set",
        cache_dir=new_dir,
        project_vars_part_name="foo",
        project_vars={"myvar": "", "myvar2": ""},
        partitions=partitions,
    )

    actions = lf.plan(Step.STAGE)

    with lf.action_executor() as ctx:
        ctx.execute(actions)

    # run the lifecycle again and execute prime. Previous steps are
    # skipped because they already ran, and setting the variable again
    # in the prime step must fail.

    lf = craft_parts.LifecycleManager(
        parts,
        application_name="test_set",
        cache_dir=new_dir,
        project_vars_part_name="foo",
        project_vars={"myvar": "", "myvar2": ""},
        partitions=partitions,
    )

    actions = lf.plan(Step.PRIME)

    expected = "override-prime' in part 'foo' failed with code 1"
    with lf.action_executor() as ctx:
        with pytest.raises(errors.ScriptletRunError, match=expected):
            ctx.execute(actions)

    captured = capfd.readouterr()
    assert "variable 'myvar' can be set only once" in captured.err
    assert lf.project_info.get_project_var("myvar2") == "val2"


def test_craftctl_default_tracks_primed_files(new_dir, mocker):
    mocker.patch("craft_parts.lifecycle_manager._ensure_overlay_supported")
    mocker.patch("craft_parts.overlays.OverlayManager.refresh_packages_list")
    mocker.patch("craft_parts.utils.os_utils.get_system_info", return_value="Linux")

    parts_yaml = textwrap.dedent(
        """\
        parts:
          foo:
            plugin: nil
            override-build: |
              : > "$CRAFT_PART_INSTALL/file1.txt"
              : > "$CRAFT_PART_INSTALL/file2.txt"
              craftctl default
            override-stage: |
              craftctl default
            override-prime: |
              craftctl default
              /bin/rm "$CRAFT_PRIME/file2.txt"
        """
    )
    parts = yaml.safe_load(parts_yaml)

    lf = craft_parts.LifecycleManager(
        parts,
        application_name="test_ctl_track",
        cache_dir=new_dir,
        base_layer_dir=new_dir,
        base_layer_hash=b"hash",
    )

    actions = lf.plan(Step.PRIME)
    with lf.action_executor() as ctx:
        ctx.execute(actions)

    part = Part("foo", parts["parts"]["foo"])
    stage_state = states.load_step_state(part, Step.STAGE)
    assert stage_state is not None
    assert stage_state.files == {Path("file1.txt"), Path("file2.txt")}

    prime_state = states.load_step_state(part, Step.PRIME)
    assert prime_state is not None
    assert prime_state.files == {Path("file1.txt")}


def test_craftctl_default_aliased_partitions(
    new_dir, mocker, enable_partitions_feature
):
    mocker.patch("craft_parts.lifecycle_manager._ensure_overlay_supported")
    mocker.patch("craft_parts.overlays.OverlayManager.refresh_packages_list")
    mocker.patch("craft_parts.utils.os_utils.get_system_info", return_value="Linux")

    parts_yaml = textwrap.dedent(
        """\
        parts:
          foo:
            plugin: nil
            override-build: |
              : > "$CRAFT_PART_INSTALL/foo.txt"
              craftctl default
            override-stage: |
              craftctl default
            override-prime: |
              craftctl default
        """
    )
    parts = yaml.safe_load(parts_yaml)

    lf = craft_parts.LifecycleManager(
        parts,
        application_name="test_ctl_alias",
        cache_dir=new_dir,
        base_layer_dir=new_dir,
        base_layer_hash=b"hash",
        partitions=["alpha", "beta"],
    )

    actions = lf.plan(Step.PRIME)
    with lf.action_executor() as ctx:
        ctx.execute(actions)

    part = Part("foo", parts["parts"]["foo"], partitions=["alpha", "beta"])
    prime_state = states.load_step_state(part, Step.PRIME)
    assert prime_state is not None
    assert prime_state.partition == "alpha"
    assert prime_state.files == {Path("foo.txt")}


def test_craftctl_clean_removes_override_primed_files(new_dir, mocker):
    mocker.patch("craft_parts.lifecycle_manager._ensure_overlay_supported")
    mocker.patch("craft_parts.overlays.OverlayManager.refresh_packages_list")
    mocker.patch("craft_parts.utils.os_utils.get_system_info", return_value="Linux")

    parts_yaml = textwrap.dedent(
        """\
        parts:
          foo:
            plugin: nil
            override-build: |
              : > "$CRAFT_PART_INSTALL/foo.txt"
              craftctl default
            override-stage: |
              craftctl default
            override-prime: |
              craftctl default
        """
    )
    parts = yaml.safe_load(parts_yaml)

    lf = craft_parts.LifecycleManager(
        parts,
        application_name="test_clean_override",
        cache_dir=new_dir,
        base_layer_dir=new_dir,
        base_layer_hash=b"hash",
    )

    actions = lf.plan(Step.PRIME)
    with lf.action_executor() as ctx:
        ctx.execute(actions)

    assert Path("prime/foo.txt").exists()

    lf.clean(Step.PRIME, part_names=["foo"])

    assert not Path("prime/foo.txt").exists()


def test_craftctl_rebuild_leaves_no_stale_files(new_dir, mocker):
    mocker.patch("craft_parts.lifecycle_manager._ensure_overlay_supported")
    mocker.patch("craft_parts.overlays.OverlayManager.refresh_packages_list")
    mocker.patch("craft_parts.utils.os_utils.get_system_info", return_value="Linux")

    def make_parts(include_stale: bool) -> dict:
        build_script = ': > "$CRAFT_PART_INSTALL/keep.txt"\n'
        if include_stale:
            build_script += ': > "$CRAFT_PART_INSTALL/stale.txt"\n'
        build_script += "craftctl default\n"

        return yaml.safe_load(
            textwrap.dedent(
                f"""\
                parts:
                  foo:
                    plugin: nil
                    override-build: |
{textwrap.indent(build_script, "                      ")}
                    override-stage: |
                      craftctl default
                    override-prime: |
                      craftctl default
                """
            )
        )

    lf = craft_parts.LifecycleManager(
        make_parts(include_stale=True),
        application_name="test_rebuild",
        cache_dir=new_dir,
        base_layer_dir=new_dir,
        base_layer_hash=b"hash",
    )
    actions = lf.plan(Step.PRIME)
    with lf.action_executor() as ctx:
        ctx.execute(actions)

    assert Path("prime/keep.txt").exists()
    assert Path("prime/stale.txt").exists()

    lf = craft_parts.LifecycleManager(
        make_parts(include_stale=False),
        application_name="test_rebuild",
        cache_dir=new_dir,
        base_layer_dir=new_dir,
        base_layer_hash=b"hash",
    )
    lf.clean(Step.PULL, part_names=["foo"])
    actions = lf.plan(Step.PRIME)
    with lf.action_executor() as ctx:
        ctx.execute(actions)

    assert Path("prime/keep.txt").exists()
    assert not Path("prime/stale.txt").exists()


def test_craftctl_override_without_default_aliased_partitions(
    new_dir, mocker, enable_partitions_feature
):
    mocker.patch("craft_parts.lifecycle_manager._ensure_overlay_supported")
    mocker.patch("craft_parts.overlays.OverlayManager.refresh_packages_list")
    mocker.patch("craft_parts.utils.os_utils.get_system_info", return_value="Linux")

    parts_yaml = textwrap.dedent(
        """\
        parts:
          foo:
            plugin: nil
            override-stage: |
              echo "custom stage without default"
            override-prime: |
              echo "custom prime without default"
        """
    )
    parts = yaml.safe_load(parts_yaml)

    lf = craft_parts.LifecycleManager(
        parts,
        application_name="test_no_default_alias",
        cache_dir=new_dir,
        base_layer_dir=new_dir,
        base_layer_hash=b"hash",
        partitions=["alpha", "beta"],
    )

    actions = lf.plan(Step.PRIME)
    with lf.action_executor() as ctx:
        ctx.execute(actions)

    part = Part("foo", parts["parts"]["foo"], partitions=["alpha", "beta"])
    stage_state = states.load_step_state(part, Step.STAGE)
    assert stage_state is not None
    assert stage_state.partition == "alpha"
    assert stage_state.files == set()

    prime_state = states.load_step_state(part, Step.PRIME)
    assert prime_state is not None
    assert prime_state.partition == "alpha"
    assert prime_state.files == set()


def test_craftctl_default_called_multiple_times(new_dir, mocker):
    mocker.patch("craft_parts.lifecycle_manager._ensure_overlay_supported")
    mocker.patch("craft_parts.overlays.OverlayManager.refresh_packages_list")
    mocker.patch("craft_parts.utils.os_utils.get_system_info", return_value="Linux")

    parts_yaml = textwrap.dedent(
        """\
        parts:
          foo:
            plugin: nil
            override-build: |
              : > "$CRAFT_PART_INSTALL/first.txt"
              craftctl default
            override-stage: |
              craftctl default
              /bin/rm "$CRAFT_PART_INSTALL/first.txt"
              : > "$CRAFT_PART_INSTALL/second.txt"
              craftctl default
        """
    )
    parts = yaml.safe_load(parts_yaml)

    lf = craft_parts.LifecycleManager(
        parts,
        application_name="test_ctl_multiple",
        cache_dir=new_dir,
        base_layer_dir=new_dir,
        base_layer_hash=b"hash",
    )

    actions = lf.plan(Step.STAGE)
    with lf.action_executor() as ctx:
        ctx.execute(actions)

    # The second call only migrates second.txt (first.txt is gone from the
    # install dir), but the files from the first call are still staged.
    part = Part("foo", parts["parts"]["foo"])
    stage_state = states.load_step_state(part, Step.STAGE)
    assert stage_state is not None
    assert stage_state.files == {Path("first.txt"), Path("second.txt")}


def test_craftctl_default_stage_deleted_files(new_dir, mocker):
    mocker.patch("craft_parts.lifecycle_manager._ensure_overlay_supported")
    mocker.patch("craft_parts.overlays.OverlayManager.refresh_packages_list")
    mocker.patch("craft_parts.utils.os_utils.get_system_info", return_value="Linux")

    parts_yaml = textwrap.dedent(
        """\
        parts:
          foo:
            plugin: nil
            override-build: |
              : > "$CRAFT_PART_INSTALL/keep.txt"
              : > "$CRAFT_PART_INSTALL/gone.txt"
              mkdir "$CRAFT_PART_INSTALL/keep-dir" "$CRAFT_PART_INSTALL/gone-dir"
              : > "$CRAFT_PART_INSTALL/../export/keep.bs"
              : > "$CRAFT_PART_INSTALL/../export/gone.bs"
              craftctl default
            override-stage: |
              craftctl default
              /bin/rm "$CRAFT_STAGE/gone.txt"
              /bin/rmdir "$CRAFT_STAGE/gone-dir"
              /bin/rm "$CRAFT_STAGE/../backstage/gone.bs"
        """
    )
    parts = yaml.safe_load(parts_yaml)

    lf = craft_parts.LifecycleManager(
        parts,
        application_name="test_ctl_stage_deleted",
        cache_dir=new_dir,
        base_layer_dir=new_dir,
        base_layer_hash=b"hash",
    )

    actions = lf.plan(Step.STAGE)
    with lf.action_executor() as ctx:
        ctx.execute(actions)

    assert Path("stage/keep.txt").exists()
    assert not Path("stage/gone.txt").exists()
    assert Path("backstage/keep.bs").exists()
    assert not Path("backstage/gone.bs").exists()

    part = Part("foo", parts["parts"]["foo"])
    stage_state = states.load_step_state(part, Step.STAGE)
    assert isinstance(stage_state, states.StageState)
    assert stage_state.files == {Path("keep.txt")}
    assert stage_state.directories == {Path("keep-dir")}
    assert stage_state.backstage_files == {Path("keep.bs")}

    # Cleaning must not trip over the files deleted by the scriptlet.
    lf.clean(Step.STAGE, part_names=["foo"])
    assert not Path("stage/keep.txt").exists()
    assert not Path("backstage/keep.bs").exists()


def test_craftctl_default_non_default_partition(
    new_dir, mocker, enable_partitions_feature
):
    mocker.patch("craft_parts.lifecycle_manager._ensure_overlay_supported")
    mocker.patch("craft_parts.overlays.OverlayManager.refresh_packages_list")
    mocker.patch("craft_parts.utils.os_utils.get_system_info", return_value="Linux")

    parts_yaml = textwrap.dedent(
        """\
        parts:
          foo:
            plugin: nil
            override-build: |
              : > "$CRAFT_PART_INSTALL/alpha.txt"
              : > "$CRAFT_PART_INSTALL/beta1.txt"
              : > "$CRAFT_PART_INSTALL/beta2.txt"
              craftctl default
            organize:
              beta1.txt: (beta)/beta1.txt
              beta2.txt: (beta)/beta2.txt
            override-stage: |
              craftctl default
            override-prime: |
              craftctl default
              /bin/rm "$CRAFT_PRIME/../partitions/beta/prime/beta2.txt"
        """
    )
    parts = yaml.safe_load(parts_yaml)

    lf = craft_parts.LifecycleManager(
        parts,
        application_name="test_ctl_beta",
        cache_dir=new_dir,
        base_layer_dir=new_dir,
        base_layer_hash=b"hash",
        partitions=["default", "beta"],
    )

    actions = lf.plan(Step.PRIME)
    with lf.action_executor() as ctx:
        ctx.execute(actions)

    part = Part("foo", parts["parts"]["foo"], partitions=["default", "beta"])
    stage_state = states.load_step_state(part, Step.STAGE)
    assert stage_state is not None
    assert stage_state.files == {Path("alpha.txt")}
    assert stage_state.partitions_contents["beta"].files == {
        Path("beta1.txt"),
        Path("beta2.txt"),
    }

    prime_state = states.load_step_state(part, Step.PRIME)
    assert prime_state is not None
    assert prime_state.files == {Path("alpha.txt")}
    assert prime_state.partitions_contents["beta"].files == {Path("beta1.txt")}
