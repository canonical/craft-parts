# -*- Mode:Python; indent-tabs-mode:nil; tab-width:4 -*-
#
# Copyright 2015-2025 Canonical Ltd.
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
import itertools
from pathlib import Path
from textwrap import dedent

import pytest
from craft_parts import errors, plugins, sources
from craft_parts.dirs import ProjectDirs
from craft_parts.executor.environment import generate_step_environment
from craft_parts.executor.step_handler import (
    StagePartitionContents,
    StepContents,
    StepHandler,
    StepPartitionContents,
)
from craft_parts.infos import (
    _DEB_TO_TRIPLET,
    PartInfo,
    ProjectInfo,
    StepInfo,
    _get_host_architecture,
)
from craft_parts.parts import Part
from craft_parts.steps import Step
from craft_parts.utils.partition_utils import DEFAULT_PARTITION

from tests.unit.common_plugins import StrictTestPlugin


class FooPlugin(plugins.Plugin):
    """A test plugin."""

    properties_class = plugins.PluginProperties

    def get_build_snaps(self) -> set[str]:
        return set()

    def get_build_packages(self) -> set[str]:
        return set()

    def get_build_environment(self) -> dict[str, str]:
        return {}

    def get_build_commands(self) -> list[str]:
        return ["hello"]


class TestStepContents:
    """Verify StepContents functionality."""

    def test_update_step_partition_contents(self):
        c1 = StepContents()
        c1.partitions_contents[DEFAULT_PARTITION] = StepPartitionContents(
            files={Path("f1")}, dirs={Path("d1")}
        )
        c2 = StepContents()
        c2.partitions_contents[DEFAULT_PARTITION] = StepPartitionContents(
            files={Path("f2")}, dirs={Path("d2")}
        )
        c1.update(c2)
        assert c1.partitions_contents[DEFAULT_PARTITION].files == {
            Path("f1"),
            Path("f2"),
        }
        assert c1.partitions_contents[DEFAULT_PARTITION].dirs == {
            Path("d1"),
            Path("d2"),
        }

    def test_update_stage_partition_contents(self):
        c1 = StepContents(stage=True)
        c1.partitions_contents[DEFAULT_PARTITION] = StagePartitionContents(
            files={Path("f1")},
            dirs={Path("d1")},
            backstage_files={Path("bf1")},
            backstage_dirs={Path("bd1")},
        )
        c2 = StepContents(stage=True)
        c2.partitions_contents[DEFAULT_PARTITION] = StagePartitionContents(
            files={Path("f2")},
            dirs={Path("d2")},
            backstage_files={Path("bf2")},
            backstage_dirs={Path("bd2")},
        )
        c1.update(c2)
        pcontents = c1.partitions_contents[DEFAULT_PARTITION]
        assert isinstance(pcontents, StagePartitionContents)
        assert pcontents.files == {Path("f1"), Path("f2")}
        assert pcontents.dirs == {Path("d1"), Path("d2")}
        assert pcontents.backstage_files == {Path("bf1"), Path("bf2")}
        assert pcontents.backstage_dirs == {Path("bd1"), Path("bd2")}

    def test_update_adds_new_partitions(self):
        c1 = StepContents(partitions=["p1"])
        c1.partitions_contents["p1"] = StepPartitionContents(files={Path("f1")})
        c2 = StepContents(partitions=["p2"])
        c2.partitions_contents["p2"] = StepPartitionContents(files={Path("f2")})
        c1.update(c2)
        assert c1.partitions_contents["p1"].files == {Path("f1")}
        assert c1.partitions_contents["p2"].files == {Path("f2")}


def _step_handler_for_step(
    step: Step,
    cache_dir: Path,
    part_info: PartInfo,
    part: Part,
    dirs: ProjectDirs,
    plugin_class: type[plugins.Plugin] = FooPlugin,
    partitions: list[str] | None = None,
) -> StepHandler:
    step_info = StepInfo(part_info=part_info, step=step)
    props = plugins.PluginProperties()
    plugin = plugin_class(properties=props, part_info=part_info)
    source_handler = sources.get_source_handler(
        cache_dir=cache_dir,
        part=part,
        project_dirs=dirs,
    )
    step_env = generate_step_environment(part=part, plugin=plugin, step_info=step_info)

    return StepHandler(
        part=part,
        step_info=step_info,
        plugin=plugin,
        source_handler=source_handler,
        env=step_env,
        partitions=partitions,
    )


def get_mode(path) -> int:
    """Shortcut the retrieve the read/write/execute mode for a given path."""
    return Path(path).stat().st_mode & 0o777


class TestStepHandlerBuiltins:
    """Verify the built-in handlers."""

    @pytest.fixture(autouse=True)
    def setup(self, new_dir, partitions):
        # pylint: disable=attribute-defined-outside-init
        self._partitions = partitions
        self._part = Part("p1", {"source": "."}, partitions=partitions)
        self._dirs = ProjectDirs(partitions=partitions)
        self._project_info = ProjectInfo(
            project_dirs=self._dirs,
            application_name="test",
            cache_dir=new_dir,
            strict_mode=False,
            partitions=self._partitions,
        )
        self._part_info = PartInfo(project_info=self._project_info, part=self._part)
        self._props = plugins.PluginProperties()
        # pylint: enable=attribute-defined-outside-init

    def test_run_builtin_pull(self, new_dir, mocker):
        mock_source_pull = mocker.patch(
            "craft_parts.sources.local_source.LocalSource.pull"
        )

        sh = _step_handler_for_step(
            Step.PULL,
            cache_dir=new_dir,
            part_info=self._part_info,
            part=self._part,
            dirs=self._dirs,
        )
        result = sh.run_builtin()

        mock_source_pull.assert_called_once_with()
        assert result == StepContents()

    def test_run_builtin_overlay(self, new_dir, mocker):
        sh = _step_handler_for_step(
            Step.OVERLAY,
            cache_dir=new_dir,
            part_info=self._part_info,
            part=self._part,
            dirs=self._dirs,
        )
        result = sh.run_builtin()
        assert result == StepContents()

    def test_run_builtin_build(self, new_dir, partitions, mocker):
        mock_run = mocker.patch("craft_parts.utils.process.run")

        Path("parts/p1/run").mkdir(parents=True)
        sh = _step_handler_for_step(
            Step.BUILD,
            cache_dir=new_dir,
            part_info=self._part_info,
            part=self._part,
            dirs=self._dirs,
        )
        result = sh.run_builtin()
        build_script_path = Path(new_dir / "parts/p1/run/build.sh")
        environment_script_path = Path(new_dir / "parts/p1/run/environment.sh")
        deb = _get_host_architecture()
        triplet = _DEB_TO_TRIPLET[deb]
        if partitions is not None:
            default_partition = partitions[0]
            partition_script_lines = []
            if default_partition != DEFAULT_PARTITION:
                partition_script_lines = [
                    f'export CRAFT_DEFAULT_STAGE="{new_dir}/stage"',
                    f'export CRAFT_DEFAULT_PRIME="{new_dir}/prime"',
                ]

            partition_script_lines += [
                f'export CRAFT_{default_partition.upper().translate({ord("-"): "_", ord("/"): "_"})}_STAGE="{new_dir}/stage"',
                f'export CRAFT_{default_partition.upper().translate({ord("-"): "_", ord("/"): "_"})}_PRIME="{new_dir}/prime"',
                *itertools.chain.from_iterable(
                    zip(
                        [
                            f'export CRAFT_{p.upper().translate({ord("-"): "_", ord("/"): "_"})}_STAGE="{new_dir}/partitions/{p}/stage"'
                            for p in partitions[1:]
                        ],
                        [
                            f'export CRAFT_{p.upper().translate({ord("-"): "_", ord("/"): "_"})}_PRIME="{new_dir}/partitions/{p}/prime"'
                            for p in partitions[1:]
                        ],
                    )
                ),
            ]
        else:
            partition_script_lines = []

        expected_script = "\n".join(
            (
                "# Environment",
                "## Application environment",
                "## Part environment",
                f'export CRAFT_ARCH_TRIPLET="{triplet}"',
                f'export CRAFT_TARGET_ARCH="{deb}"',
                f'export CRAFT_ARCH_BUILD_ON="{deb}"',
                f'export CRAFT_ARCH_BUILD_FOR="{deb}"',
                f'export CRAFT_ARCH_TRIPLET_BUILD_ON="{triplet}"',
                f'export CRAFT_ARCH_TRIPLET_BUILD_FOR="{triplet}"',
                'export CRAFT_PARALLEL_BUILD_COUNT="1"',
                f'export CRAFT_PROJECT_DIR="{new_dir}"',
                'export DEBIAN_FRONTEND="noninteractive"',
                *partition_script_lines,
                f'export CRAFT_STAGE="{new_dir}/stage"',
                f'export CRAFT_PRIME="{new_dir}/prime"',
                'export CRAFT_PART_NAME="p1"',
                'export CRAFT_STEP_NAME="BUILD"',
                f'export CRAFT_PART_SRC="{new_dir}/parts/p1/src"',
                f'export CRAFT_PART_SRC_WORK="{new_dir}/parts/p1/src"',
                f'export CRAFT_PART_BUILD="{new_dir}/parts/p1/build"',
                f'export CRAFT_PART_BUILD_WORK="{new_dir}/parts/p1/build"',
                f'export CRAFT_PART_INSTALL="{new_dir}/parts/p1/install"',
                "## Plugin environment",
                "## User environment",
                "",
            )
        )

        assert get_mode(environment_script_path) == 0o644
        with environment_script_path.open() as file:
            assert file.read() == expected_script

        assert get_mode(build_script_path) == 0o755
        with build_script_path.open() as file:
            assert file.read() == dedent(
                f"""\
                #!/bin/bash
                set -euo pipefail
                source {environment_script_path}
                set -x
                hello
                """
            )

        mock_run.assert_called_once_with(
            [build_script_path],
            cwd=Path(new_dir / "parts/p1/build"),
            check=True,
            stdout=None,
            stderr=None,
            selector=None,
        )
        assert result == StepContents()

    def test_run_builtin_stage(self, new_dir, partitions):
        Path("parts/p1/install").mkdir(parents=True)
        Path("parts/p1/install/subdir").mkdir(parents=True)
        Path("parts/p1/install/foo").write_text("content")
        Path("parts/p1/install/subdir/bar").write_text("content")
        Path("stage").mkdir()
        Path("parts/p1/export/subdir").mkdir(parents=True)
        Path("parts/p1/export/foo").write_text("content")
        Path("parts/p1/export/subdir/bar").write_text("content")
        Path("backstage").mkdir()
        sh = _step_handler_for_step(
            Step.STAGE,
            cache_dir=new_dir,
            part_info=self._part_info,
            part=self._part,
            dirs=self._dirs,
            partitions=partitions,
        )
        result = sh.run_builtin()

        step_contents = StepContents(partitions=partitions, stage=True)
        default_partition = partitions[0] if partitions else "default"
        step_contents.partitions_contents[default_partition] = StagePartitionContents(
            files={Path("subdir/bar"), Path("foo")},
            dirs={Path("subdir")},
            backstage_files={Path("foo"), Path("subdir/bar")},
            backstage_dirs={Path("subdir")},
        )
        if partitions:
            for partition in partitions[1:]:
                step_contents.partitions_contents[partition] = StagePartitionContents(
                    files=set(), dirs=set()
                )

        assert result == step_contents

    def test_run_builtin_prime(self, new_dir, partitions):
        Path("parts/p1/install").mkdir(parents=True)
        Path("parts/p1/install/subdir").mkdir(parents=True)
        Path("parts/p1/install/foo").write_text("content")
        Path("parts/p1/install/subdir/bar").write_text("content")
        Path("stage/subdir").mkdir(parents=True)
        Path("stage/foo").write_text("content")
        Path("stage/subdir/bar").write_text("content")
        sh = _step_handler_for_step(
            Step.PRIME,
            cache_dir=new_dir,
            part_info=self._part_info,
            part=self._part,
            dirs=self._dirs,
            partitions=partitions,
        )
        result = sh.run_builtin()
        step_contents = StepContents(partitions=partitions)
        default_partition = partitions[0] if partitions else "default"
        step_contents.partitions_contents[default_partition] = StepPartitionContents(
            files={Path("subdir/bar"), Path("foo")}, dirs={Path("subdir")}
        )
        if partitions:
            for partition in partitions[1:]:
                step_contents.partitions_contents[partition] = StepPartitionContents(
                    files=set(), dirs=set()
                )

        assert result == step_contents

    def test_run_builtin_invalid(self, new_dir):
        sh = _step_handler_for_step(
            999,  # ty: ignore[invalid-argument-type]
            cache_dir=new_dir,
            part_info=self._part_info,
            part=self._part,
            dirs=self._dirs,
        )
        with pytest.raises(RuntimeError) as raised:
            sh.run_builtin()
        assert str(raised.value) == (
            "Request to run the built-in handler for an invalid step."
        )

    def test_run_builtin_pull_strict(self, new_dir, mocker):
        """Test the Pull step in strict mode calls get_pull_commands()"""
        Path("parts/p1/run").mkdir(parents=True)
        mock_run = mocker.patch("craft_parts.utils.process.run")
        self._project_info._strict_mode = True
        sh = _step_handler_for_step(
            Step.PULL,
            cache_dir=new_dir,
            part_info=self._part_info,
            part=self._part,
            dirs=self._dirs,
            plugin_class=StrictTestPlugin,
        )

        sh.run_builtin()

        # Check that when StrictTestPlugin.get_pull_commands() is called
        # 'strict mode' is correctly enabled.
        assert mock_run.called
        run_args = mock_run.call_args[0][0]
        script_path = run_args[0]
        assert "strict mode: True" in script_path.read_text()


class TestStepHandlerRunScriptlet:
    """Verify the scriptlet runner."""

    @pytest.fixture(autouse=True)
    def setup(self, new_dir, partitions):
        # pylint: disable=attribute-defined-outside-init
        self._part = Part("p1", {"source": "."}, partitions=partitions)
        self._dirs = ProjectDirs(partitions=partitions)
        self._project_info = ProjectInfo(
            project_dirs=self._dirs,
            application_name="test",
            cache_dir=new_dir,
            strict_mode=False,
            partitions=partitions,
        )
        self._part_info = PartInfo(project_info=self._project_info, part=self._part)
        self._props = plugins.PluginProperties()
        # pylint: enable=attribute-defined-outside-init

    def test_run_scriptlet(self, new_dir, capfd):
        sh = _step_handler_for_step(
            Step.BUILD,
            cache_dir=new_dir,
            part_info=self._part_info,
            part=self._part,
            dirs=self._dirs,
        )
        sh.run_scriptlet(
            "echo hello world", scriptlet_name="name", step=Step.BUILD, work_dir=new_dir
        )
        captured = capfd.readouterr()
        assert captured.out == "hello world\n"

    def test_run_scriptlet_error(self, new_dir, capfd):
        sh = _step_handler_for_step(
            Step.BUILD,
            cache_dir=new_dir,
            part_info=self._part_info,
            part=self._part,
            dirs=self._dirs,
        )
        with pytest.raises(errors.ScriptletRunError) as raised:
            sh.run_scriptlet(
                "echo uh-oh>&2;false",
                scriptlet_name="name",
                step=Step.BUILD,
                work_dir=new_dir,
            )
        assert raised.value.stderr is not None
        assert raised.value.stderr.endswith(b"\nuh-oh\n+ false\n")

    def test_run_scriptlet_override_prime_craftctl_default(self, new_dir, mocker):
        sh = _step_handler_for_step(
            Step.PRIME,
            cache_dir=new_dir,
            part_info=self._part_info,
            part=self._part,
            dirs=self._dirs,
            partitions=self._dirs.partitions,
        )
        partition = self._part.default_partition
        prime_dir = self._dirs.get_prime_dir(partition)
        prime_dir.mkdir(parents=True, exist_ok=True)
        (prime_dir / "primed.txt").touch()

        mock_contents = StepContents(partitions=self._dirs.partitions)
        mock_contents.partitions_contents[partition] = StepPartitionContents(
            files={Path("primed.txt")}
        )
        mocker.patch.object(sh, "_builtin_prime", return_value=mock_contents)

        result = sh.run_scriptlet(
            "craftctl default",
            scriptlet_name="override-prime",
            step=Step.PRIME,
            work_dir=prime_dir,
        )
        assert result.partitions_contents[partition].files == {Path("primed.txt")}

    def test_run_scriptlet_override_prime_filters_deleted_files(self, new_dir, mocker):
        sh = _step_handler_for_step(
            Step.PRIME,
            cache_dir=new_dir,
            part_info=self._part_info,
            part=self._part,
            dirs=self._dirs,
            partitions=self._dirs.partitions,
        )
        partition = self._part.default_partition
        prime_dir = self._dirs.get_prime_dir(partition)
        prime_dir.mkdir(parents=True, exist_ok=True)
        (prime_dir / "keep.txt").touch()

        mock_contents = StepContents(partitions=self._dirs.partitions)
        mock_contents.partitions_contents[partition] = StepPartitionContents(
            files={Path("keep.txt"), Path("deleted.txt")},
            dirs={Path("keep_dir"), Path("deleted_dir")},
        )
        (prime_dir / "keep_dir").mkdir()
        mocker.patch.object(sh, "_builtin_prime", return_value=mock_contents)

        result = sh.run_scriptlet(
            "craftctl default",
            scriptlet_name="override-prime",
            step=Step.PRIME,
            work_dir=prime_dir,
        )
        assert result.partitions_contents[partition].files == {Path("keep.txt")}
        assert result.partitions_contents[partition].dirs == {Path("keep_dir")}

    def test_run_scriptlet_override_prime_preserves_symlinks(self, new_dir, mocker):
        sh = _step_handler_for_step(
            Step.PRIME,
            cache_dir=new_dir,
            part_info=self._part_info,
            part=self._part,
            dirs=self._dirs,
            partitions=self._dirs.partitions,
        )
        partition = self._part.default_partition
        prime_dir = self._dirs.get_prime_dir(partition)
        prime_dir.mkdir(parents=True, exist_ok=True)
        (prime_dir / "broken_file_link").symlink_to("nonexistent_file")
        (prime_dir / "broken_dir_link").symlink_to("nonexistent_dir")

        mock_contents = StepContents(partitions=self._dirs.partitions)
        mock_contents.partitions_contents[partition] = StepPartitionContents(
            files={Path("broken_file_link")},
            dirs={Path("broken_dir_link")},
        )
        mocker.patch.object(sh, "_builtin_prime", return_value=mock_contents)

        result = sh.run_scriptlet(
            "craftctl default",
            scriptlet_name="override-prime",
            step=Step.PRIME,
            work_dir=prime_dir,
        )
        pcontents = result.partitions_contents[partition]
        assert pcontents.files == {Path("broken_file_link")}
        assert pcontents.dirs == {Path("broken_dir_link")}

    def test_run_scriptlet_override_stage_craftctl_default(self, new_dir, mocker):
        sh = _step_handler_for_step(
            Step.STAGE,
            cache_dir=new_dir,
            part_info=self._part_info,
            part=self._part,
            dirs=self._dirs,
            partitions=self._dirs.partitions,
        )
        partition = self._part.default_partition
        stage_dir = self._dirs.get_stage_dir(partition)
        stage_dir.mkdir(parents=True, exist_ok=True)
        (stage_dir / "staged.txt").touch()

        backstage_dir = self._part.backstage_dir
        backstage_dir.mkdir(parents=True, exist_ok=True)
        (backstage_dir / "back.txt").touch()

        mock_contents = StepContents(partitions=self._dirs.partitions, stage=True)
        mock_contents.partitions_contents[partition] = StagePartitionContents(
            files={Path("staged.txt")},
            dirs=set(),
            backstage_files={Path("back.txt")},
            backstage_dirs=set(),
        )
        mocker.patch.object(sh, "_builtin_stage", return_value=mock_contents)

        result = sh.run_scriptlet(
            "craftctl default",
            scriptlet_name="override-stage",
            step=Step.STAGE,
            work_dir=stage_dir,
        )
        pcontents = result.partitions_contents[partition]
        assert isinstance(pcontents, StagePartitionContents)
        assert pcontents.files == {Path("staged.txt")}
        assert pcontents.backstage_files == {Path("back.txt")}

    def test_run_scriptlet_override_stage_ignores_directories(self, new_dir, mocker):
        """Tracked files that were replaced by directories are dropped."""
        sh = _step_handler_for_step(
            Step.STAGE,
            cache_dir=new_dir,
            part_info=self._part_info,
            part=self._part,
            dirs=self._dirs,
            partitions=self._dirs.partitions,
        )
        partition = self._part.default_partition
        stage_dir = self._dirs.get_stage_dir(partition)
        stage_dir.mkdir(parents=True, exist_ok=True)
        (stage_dir / "keep.txt").touch()
        (stage_dir / "now-a-dir").mkdir()

        backstage_dir = self._part.backstage_dir
        backstage_dir.mkdir(parents=True, exist_ok=True)
        (backstage_dir / "back.txt").touch()
        (backstage_dir / "back-now-a-dir").mkdir()

        mock_contents = StepContents(partitions=self._dirs.partitions, stage=True)
        mock_contents.partitions_contents[partition] = StagePartitionContents(
            files={Path("keep.txt"), Path("now-a-dir")},
            backstage_files={Path("back.txt"), Path("back-now-a-dir")},
        )
        mocker.patch.object(sh, "_builtin_stage", return_value=mock_contents)

        result = sh.run_scriptlet(
            "craftctl default",
            scriptlet_name="override-stage",
            step=Step.STAGE,
            work_dir=stage_dir,
        )
        pcontents = result.partitions_contents[partition]
        assert isinstance(pcontents, StagePartitionContents)
        assert pcontents.files == {Path("keep.txt")}
        assert pcontents.backstage_files == {Path("back.txt")}

    def test_run_scriptlet_does_not_keep_previous_contents(self, new_dir, mocker):
        """Contents from one run_scriptlet() call don't leak into the next."""
        sh = _step_handler_for_step(
            Step.PRIME,
            cache_dir=new_dir,
            part_info=self._part_info,
            part=self._part,
            dirs=self._dirs,
            partitions=self._dirs.partitions,
        )
        partition = self._part.default_partition
        prime_dir = self._dirs.get_prime_dir(partition)
        prime_dir.mkdir(parents=True, exist_ok=True)
        (prime_dir / "first.txt").touch()
        (prime_dir / "second.txt").touch()

        def contents_for(filename: str) -> StepContents:
            contents = StepContents(partitions=self._dirs.partitions)
            contents.partitions_contents[partition] = StepPartitionContents(
                files={Path(filename)}
            )
            return contents

        mocker.patch.object(
            sh,
            "_builtin_prime",
            side_effect=[contents_for("first.txt"), contents_for("second.txt")],
        )

        for expected in ("first.txt", "second.txt"):
            result = sh.run_scriptlet(
                "craftctl default",
                scriptlet_name="override-prime",
                step=Step.PRIME,
                work_dir=prime_dir,
            )
            assert result.partitions_contents[partition].files == {Path(expected)}


class OverlayChrootPlugin(plugins.Plugin):
    """A test plugin with overlay chroot commands."""

    properties_class = plugins.PluginProperties
    uses_overlay = True

    def get_overlay_chroot_commands(self):
        return ["echo chroot-ran > /tmp/chroot-proof.txt"]

    def get_build_snaps(self) -> set[str]:
        return set()

    def get_build_packages(self) -> set[str]:
        return set()

    def get_build_environment(self) -> dict[str, str]:
        return {}

    def get_build_commands(self) -> list[str]:
        return []


class TestOverlayScriptlet:
    """Test the overlay scriptlet injection for override-overlay."""

    @pytest.fixture(autouse=True)
    def setup(self, new_dir):
        p_info = ProjectInfo(
            project_dirs=ProjectDirs(work_dir=new_dir),
            application_name="test",
            cache_dir=new_dir,
        )
        self._dirs = p_info.dirs
        self._part = Part(
            "mypart", {"plugin": "nil", "source": "."}, project_dirs=self._dirs
        )
        self._part_info = PartInfo(project_info=p_info, part=self._part)
        self._part.part_run_dir.mkdir(parents=True, exist_ok=True)

    def test_run_overlay_scriptlet_craftctl_default(self, new_dir):
        """craftctl default runs plugin chroot commands."""
        sh = _step_handler_for_step(
            Step.OVERLAY,
            cache_dir=new_dir,
            part_info=self._part_info,
            part=self._part,
            dirs=self._dirs,
            plugin_class=OverlayChrootPlugin,
        )
        sh._run_overlay_scriptlet(
            "craftctl default",
            work_dir=new_dir,
        )
        assert (Path("/tmp/chroot-proof.txt")).exists()
        Path("/tmp/chroot-proof.txt").unlink()

    def test_run_overlay_scriptlet_craftctl_invalid(self, new_dir):
        """craftctl with non-default command fails."""
        sh = _step_handler_for_step(
            Step.OVERLAY,
            cache_dir=new_dir,
            part_info=self._part_info,
            part=self._part,
            dirs=self._dirs,
            plugin_class=OverlayChrootPlugin,
        )
        with pytest.raises(errors.ScriptletRunError):
            sh._run_overlay_scriptlet(
                "craftctl set version=1.0",
                work_dir=new_dir,
            )

    def test_run_overlay_scriptlet_default_stops_on_first_failure(self, new_dir):
        """craftctl default preserves fail-fast semantics for chroot commands."""

        class FailingOverlayPlugin(OverlayChrootPlugin):
            def get_overlay_chroot_commands(self):
                return ["false", "touch /tmp/chroot-should-not-run.txt"]

        sh = _step_handler_for_step(
            Step.OVERLAY,
            cache_dir=new_dir,
            part_info=self._part_info,
            part=self._part,
            dirs=self._dirs,
            plugin_class=FailingOverlayPlugin,
        )
        with pytest.raises(errors.ScriptletRunError):
            sh._run_overlay_scriptlet(
                "craftctl default",
                work_dir=new_dir,
            )
        assert not Path("/tmp/chroot-should-not-run.txt").exists()

    def test_run_overlay_scriptlet_with_user_commands(self, new_dir):
        """User commands in override-overlay run alongside craftctl default."""
        sh = _step_handler_for_step(
            Step.OVERLAY,
            cache_dir=new_dir,
            part_info=self._part_info,
            part=self._part,
            dirs=self._dirs,
            plugin_class=OverlayChrootPlugin,
        )
        sh._run_overlay_scriptlet(
            "craftctl default\ntouch /tmp/user-proof.txt",
            work_dir=new_dir,
        )
        assert Path("/tmp/chroot-proof.txt").exists()
        assert Path("/tmp/user-proof.txt").exists()
        Path("/tmp/chroot-proof.txt").unlink()
        Path("/tmp/user-proof.txt").unlink()

    def test_run_overlay_scriptlet_no_plugin_overlay(self, new_dir):
        """override-overlay without overlay plugin: craftctl default is no-op."""
        sh = _step_handler_for_step(
            Step.OVERLAY,
            cache_dir=new_dir,
            part_info=self._part_info,
            part=self._part,
            dirs=self._dirs,
            plugin_class=FooPlugin,
        )
        # Should succeed — craftctl default does nothing (`:` no-op)
        sh._run_overlay_scriptlet(
            "craftctl default\ntouch /tmp/no-plugin-proof.txt",
            work_dir=new_dir,
        )
        assert Path("/tmp/no-plugin-proof.txt").exists()
        Path("/tmp/no-plugin-proof.txt").unlink()

    def test_builtin_overlay_empty_commands(self, new_dir):
        """Plugin with uses_overlay=True but empty chroot commands: no-op."""

        class EmptyOverlayPlugin(plugins.Plugin):
            properties_class = plugins.PluginProperties
            uses_overlay = True

            def get_overlay_chroot_commands(self):
                return []

            def get_build_snaps(self):
                return set()

            def get_build_packages(self):
                return set()

            def get_build_environment(self):
                return {}

            def get_build_commands(self):
                return []

        sh = _step_handler_for_step(
            Step.OVERLAY,
            cache_dir=new_dir,
            part_info=self._part_info,
            part=self._part,
            dirs=self._dirs,
            plugin_class=EmptyOverlayPlugin,
        )
        # Should succeed without error (no-op function body runs `:`)
        sh.run_builtin()


class BuildSlicesPlugin(plugins.Plugin):
    """A test plugin whose build commands change shell state."""

    properties_class = plugins.PluginProperties

    def get_build_snaps(self) -> set[str]:
        return set()

    def get_build_packages(self) -> set[str]:
        return set()

    def get_build_environment(self) -> dict[str, str]:
        return {"PLUGIN_VAR": "plugin-value"}

    def get_build_commands(self) -> list[str]:
        return [
            'echo "$PLUGIN_VAR" > plugin-proof.txt',
            "pwd > plugin-cwd.txt",
            "export LEAKED=yes",
            "cd /",
        ]


class TestBuildSlicesScriptlet:
    """Test the craftctl shim injection for override-build with build-slices."""

    @pytest.fixture(autouse=True)
    def setup(self, new_dir, enable_build_slices):
        p_info = ProjectInfo(
            project_dirs=ProjectDirs(work_dir=new_dir),
            application_name="test",
            cache_dir=new_dir,
        )
        self._dirs = p_info.dirs
        self._part = Part(
            "mypart",
            {
                "plugin": "nil",
                "source": ".",
                "source-subdir": "sub",
                "build-slices": ["base-files_base"],
            },
            project_dirs=self._dirs,
        )
        self._part_info = PartInfo(project_info=p_info, part=self._part)
        self._part.part_run_dir.mkdir(parents=True, exist_ok=True)
        self._part.part_build_subdir.mkdir(parents=True, exist_ok=True)

    def _handler(self, new_dir, plugin_class=BuildSlicesPlugin) -> StepHandler:
        return _step_handler_for_step(
            Step.BUILD,
            cache_dir=new_dir,
            part_info=self._part_info,
            part=self._part,
            dirs=self._dirs,
            plugin_class=plugin_class,
        )

    def test_craftctl_default_runs_build_commands(self, new_dir, mocker):
        spy = mocker.spy(StepHandler, "_ctl_server_selector")
        sh = self._handler(new_dir)
        build_dir = self._part.part_build_dir

        sh.run_scriptlet(
            "craftctl default\n"
            'echo "${LEAKED:-no}" > after-leak.txt\n'
            "pwd > after-cwd.txt\n"
            'echo "$CRAFT_PART_NAME" > after-env.txt',
            scriptlet_name="override-build",
            step=Step.BUILD,
            work_dir=build_dir,
        )

        subdir = self._part.part_build_subdir
        assert (subdir / "plugin-proof.txt").read_text() == "plugin-value\n"
        assert (subdir / "plugin-cwd.txt").read_text() == f"{subdir}\n"
        # plugin shell state does not leak into the scriptlet
        assert (build_dir / "after-leak.txt").read_text() == "no\n"
        assert (build_dir / "after-cwd.txt").read_text() == f"{build_dir}\n"
        assert (build_dir / "after-env.txt").read_text() == "mypart\n"
        spy.assert_not_called()

    @pytest.mark.parametrize(
        "cmd", ["craftctl set version=1.0", "craftctl get version"]
    )
    def test_craftctl_unsupported_command(self, new_dir, cmd):
        sh = self._handler(new_dir)
        with pytest.raises(errors.ScriptletRunError) as raised:
            sh.run_scriptlet(
                cmd,
                scriptlet_name="override-build",
                step=Step.BUILD,
                work_dir=self._part.part_build_dir,
            )
        assert raised.value.stderr is not None
        assert b"cannot be used in override-build" in raised.value.stderr

    def test_craftctl_default_failure(self, new_dir):
        class FailingPlugin(BuildSlicesPlugin):
            def get_build_commands(self) -> list[str]:
                return ["false", "touch should-not-run.txt"]

        sh = self._handler(new_dir, plugin_class=FailingPlugin)
        with pytest.raises(errors.PluginBuildError) as raised:
            sh.run_scriptlet(
                "craftctl default",
                scriptlet_name="override-build",
                step=Step.BUILD,
                work_dir=self._part.part_build_dir,
            )
        assert raised.value.stderr is not None
        assert b"__CRAFTCTL_DEFAULT_FAILED__" not in raised.value.stderr
        assert b"+ echo " not in raised.value.stderr
        assert not (self._part.part_build_subdir / "should-not-run.txt").exists()

    def test_craftctl_default_no_build_commands(self, new_dir):
        class EmptyPlugin(BuildSlicesPlugin):
            def get_build_commands(self) -> list[str]:
                return []

        sh = self._handler(new_dir, plugin_class=EmptyPlugin)
        sh.run_scriptlet(
            "craftctl default\ntouch done.txt",
            scriptlet_name="override-build",
            step=Step.BUILD,
            work_dir=self._part.part_build_dir,
        )
        assert (self._part.part_build_dir / "done.txt").exists()

    def test_non_build_step_uses_ctl_socket(self, new_dir, mocker):
        spy = mocker.spy(StepHandler, "_ctl_server_selector")
        sh = self._handler(new_dir)
        sh.run_scriptlet(
            "true",
            scriptlet_name="override-stage",
            step=Step.STAGE,
            work_dir=new_dir,
        )
        spy.assert_called_once()
