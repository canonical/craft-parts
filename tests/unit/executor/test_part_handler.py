# -*- Mode:Python; indent-tabs-mode:nil; tab-width:4 -*-
#
# Copyright 2021-2025 Canonical Ltd.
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

import logging
import textwrap
from collections.abc import Generator, Iterable
from pathlib import Path
from typing import Any, cast
from unittest.mock import call

import pytest
import pytest_check
from craft_parts import ProjectDirs, errors, packages
from craft_parts.actions import Action, ActionType
from craft_parts.executor import filesets, part_handler
from craft_parts.executor.part_handler import MigrationContents, PartHandler
from craft_parts.executor.step_handler import (
    StagePartitionContents,
    StepContents,
    StepPartitionContents,
)
from craft_parts.infos import PartInfo, ProjectInfo, StepInfo
from craft_parts.overlays import OverlayManager
from craft_parts.parts import Part
from craft_parts.state_manager import states
from craft_parts.state_manager.step_state import MigrationState
from craft_parts.steps import Step
from craft_parts.utils import os_utils
from pytest_mock import MockerFixture

# pylint: disable=too-many-lines


@pytest.mark.usefixtures("new_dir")
class TestPartHandling:
    """Verify the part handler step processing."""

    @pytest.fixture(autouse=True)
    def setup_method_fixture(self, mocker, new_dir, partitions):
        # pylint: disable=attribute-defined-outside-init
        self._part = Part(
            "foo",
            {
                "plugin": "nil",
                "source": ".",
                "stage-packages": ["pkg1"],
                "stage-snaps": ["snap1"],
                "build-packages": ["pkg3"],
            },
            partitions=partitions,
        )
        self._project_info = info = ProjectInfo(
            application_name="test", cache_dir=new_dir, partitions=partitions
        )
        ovmgr = OverlayManager(
            project_info=info,
            part_list=[self._part],
            base_layer_dir=None,
            cache_level=0,
        )
        self._part_info = PartInfo(info, self._part)
        self._handler = PartHandler(
            self._part,
            part_info=self._part_info,
            part_list=[self._part],
            overlay_manager=ovmgr,
        )
        self._mock_mount = mocker.patch("craft_parts.utils.os_utils.mount")
        self._mock_mount_overlayfs = mocker.patch(
            "craft_parts.utils.os_utils.mount_overlayfs"
        )
        self._mock_umount = mocker.patch("craft_parts.utils.os_utils.umount")
        # pylint: enable=attribute-defined-outside-init

    def test_run_pull(self, mocker):
        mocker.patch("craft_parts.executor.step_handler.StepHandler._builtin_pull")
        mocker.patch("craft_parts.packages.Repository.unpack_stage_packages")
        mocker.patch(
            "craft_parts.packages.Repository.fetch_stage_packages",
            return_value=["pkg1", "pkg2"],
        )
        mocker.patch(
            "craft_parts.packages.snaps.download_snaps",
            return_value=["snap1=42"],
        )
        mocker.patch("craft_parts.overlays.OverlayManager.download_packages")

        state = self._handler._run_pull(
            StepInfo(self._part_info, Step.PULL), stdout=None, stderr=None
        )
        assert state == states.PullState(
            part_properties=self._part.spec.marshal(),
            project_options=self._part_info.project_options,
            assets={
                "stage-packages": ["pkg1", "pkg2"],
                "stage-snaps": ["snap1=42"],
                "source-details": None,
            },
        )

    def test_run_pull_removes_stale_stage_snaps(self, mocker, new_dir):
        mocker.patch("craft_parts.executor.step_handler.StepHandler._builtin_pull")
        mocker.patch("craft_parts.packages.Repository.fetch_stage_packages")
        mocker.patch("craft_parts.packages.snaps.download_snaps", return_value=[])
        mocker.patch("craft_parts.overlays.OverlayManager.download_packages")

        snaps_dir = self._part.part_snaps_dir
        snaps_dir.mkdir(parents=True)
        stale = [snaps_dir / "snap1_1.snap", snaps_dir / "snap1_1.assert"]
        for path in stale:
            path.write_text("stale")

        self._handler._run_pull(
            StepInfo(self._part_info, Step.PULL), stdout=None, stderr=None
        )

        assert not any(path.exists() for path in stale)

    def test_run_build(self, mocker):
        mock_chroot = mocker.patch(
            "craft_parts.executor.part_handler.chroot_runner.chroot"
        )
        mocker.patch("craft_parts.executor.step_handler.StepHandler._builtin_build")
        mocker.patch(
            "craft_parts.packages.Repository.get_installed_packages",
            return_value=["hello=2.10"],
        )
        mocker.patch(
            "craft_parts.packages.snaps.get_installed_snaps",
            return_value=["snapcraft=6466"],
        )
        mocker.patch("subprocess.check_output", return_value=b"os-info")

        state = self._handler._run_build(
            StepInfo(self._part_info, Step.BUILD), stdout=None, stderr=None
        )
        assert state == states.BuildState(
            part_properties=self._part.spec.marshal(),
            project_options=self._part_info.project_options,
            assets={
                "build-packages": ["pkg3"],
                "build-slices": [],
                "build-snaps": [],
                "uname": "os-info",
                "installed-packages": ["hello=2.10"],
                "installed-snaps": ["snapcraft=6466"],
            },
            overlay_hash="6554e32fa718d54160d0511b36f81458e4cb2357",
        )

        assert self._mock_mount_overlayfs.mock_calls == []
        assert self._mock_umount.mock_calls == []
        mock_chroot.assert_not_called()

    @pytest.mark.usefixtures("enable_build_slices")
    def test_run_build_with_build_slices(self, mocker, new_dir, partitions):
        part = Part(
            "sliced",
            {"plugin": "nil", "build-slices": ["base-files_base"]},
            partitions=partitions,
        )
        part_info = PartInfo(self._project_info, part)
        overlay_manager = OverlayManager(
            project_info=self._project_info,
            part_list=[part],
            base_layer_dir=None,
            cache_level=0,
        )
        handler = PartHandler(
            part,
            part_info=part_info,
            part_list=[part],
            overlay_manager=overlay_manager,
        )
        events = []
        mock_run_step = mocker.patch.object(handler, "_run_step")
        mocker.patch(
            "craft_parts.executor.part_handler.shutil.copytree",
            side_effect=lambda *args, **kwargs: events.append("copy"),
        )
        mock_chroot = mocker.patch(
            "craft_parts.executor.part_handler.chroot_runner.chroot",
            side_effect=lambda *args, **kwargs: events.append("chroot"),
        )
        mocker.patch(
            "craft_parts.executor.part_handler.callbacks.run_step",
            side_effect=lambda *args, **kwargs: events.append("callback"),
        )
        mocker.patch(
            "craft_parts.executor.part_handler.organize_files",
            side_effect=lambda *args, **kwargs: events.append("organize"),
        )
        mocker.patch(
            "craft_parts.packages.Repository.get_installed_packages",
            return_value=[],
        )
        mocker.patch(
            "craft_parts.packages.snaps.get_installed_snaps",
            return_value=[],
        )
        mocker.patch("subprocess.check_output", return_value=b"os-info")

        step_info = StepInfo(part_info, Step.BUILD)
        state = cast(
            states.BuildState, handler._run_build(step_info, stdout=None, stderr=None)
        )

        assert state.assets["build-slices"] == ["base-files_base"]

        mock_chroot.assert_called_once_with(
            self._project_info.dirs.build_slices_dir,
            mock_run_step,
            step_info=step_info,
            scriptlet_name="override-build",
            work_dir=part.part_build_dir,
            stdout=None,
            stderr=None,
            bind_mounts=handler._get_build_slices_bind_mounts(),
        )
        mock_run_step.assert_not_called()
        assert events == ["copy", "chroot", "callback", "organize"]

    @pytest.mark.usefixtures("enable_build_slices")
    def test_build_state_tracks_shared_build_slices(self, mocker, partitions):
        sliced = Part(
            "sliced",
            {"plugin": "nil", "build-slices": ["base-files_base"]},
            partitions=partitions,
        )
        other = Part(
            "other",
            {"plugin": "nil", "build-slices": ["bash_bins"]},
            partitions=partitions,
        )
        part_info = PartInfo(self._project_info, sliced)
        overlay_manager = OverlayManager(
            project_info=self._project_info,
            part_list=[sliced, other],
            base_layer_dir=None,
            cache_level=0,
        )
        handler = PartHandler(
            sliced,
            part_info=part_info,
            part_list=[sliced, other],
            overlay_manager=overlay_manager,
        )
        mocker.patch.object(handler, "_run_step")
        mocker.patch("craft_parts.executor.part_handler.shutil.copytree")
        mocker.patch("craft_parts.executor.part_handler.callbacks.run_step")
        mocker.patch("craft_parts.executor.part_handler.organize_files")
        mocker.patch(
            "craft_parts.packages.Repository.get_installed_packages", return_value=[]
        )
        mocker.patch("craft_parts.packages.snaps.get_installed_snaps", return_value=[])
        mocker.patch("subprocess.check_output", return_value=b"os-info")
        mocker.patch("craft_parts.executor.part_handler.chroot_runner.chroot")

        state = handler._run_build(
            StepInfo(part_info, Step.BUILD), stdout=None, stderr=None
        )

        assert state.part_properties["build-slices"] == [
            "base-files_base",
            "bash_bins",
        ]

    def test_get_build_slices_bind_mounts(self, partitions):
        part_dir = self._part.parts_dir / self._part.name

        expected_mounts = [
            part_handler.chroot_runner.BindMount(
                source=part_dir,
                target=part_dir,
            )
        ]

        # Add dirs provided by partitions
        expected_mounts.extend(
            part_handler.chroot_runner.BindMount(
                source=install_dir,
                target=install_dir,
            )
            for install_dir in sorted(self._part.part_install_dirs.values())
            if not install_dir.is_relative_to(part_dir)
        )

        # Add the stage dirs, as read-only
        expected_mounts.extend(
            part_handler.chroot_runner.BindMount(
                source=stage_dir,
                target=stage_dir,
                read_only=True,
            )
            for stage_dir in sorted(set(self._part.stage_dirs.values()))
        )

        assert self._handler._get_build_slices_bind_mounts() == expected_mounts

        mounted_paths = {
            mount.source for mount in self._handler._get_build_slices_bind_mounts()
        }
        assert self._project_info.project_dir not in mounted_paths

    def test_run_build_passes_build_dir_to_organize(self, mocker):
        mocker.patch("craft_parts.executor.step_handler.StepHandler._builtin_build")
        mocker.patch(
            "craft_parts.packages.Repository.get_installed_packages",
            return_value=[],
        )
        mocker.patch(
            "craft_parts.packages.snaps.get_installed_snaps",
            return_value=[],
        )
        mocker.patch("subprocess.check_output", return_value=b"os-info")
        mock_organize = mocker.patch("craft_parts.executor.part_handler.organize_files")

        self._handler._run_build(
            StepInfo(self._part_info, Step.BUILD), stdout=None, stderr=None
        )

        organize_install_dirs = mock_organize.call_args.kwargs["install_dir_map"]
        assert organize_install_dirs["build"] == self._part.part_build_dir
        assert "build" not in self._part.part_install_dirs

    @pytest.mark.usefixtures("new_dir")
    @pytest.mark.parametrize("out_of_source", [True, False])
    def test_run_build_out_of_source_behavior(self, mocker, out_of_source):
        mocker.patch("craft_parts.executor.step_handler.StepHandler._builtin_build")
        mocker.patch(
            "craft_parts.packages.Repository.get_installed_packages",
            return_value=["hello=2.10"],
        )
        mocker.patch(
            "craft_parts.packages.snaps.get_installed_snaps",
            return_value=["snapcraft=6466"],
        )
        mocker.patch("subprocess.check_output", return_value=b"os-info")

        mocker.patch(
            "craft_parts.plugins.base.Plugin.get_out_of_source_build",
            return_value=out_of_source,
        )

        self._part_info.part_src_dir.mkdir(parents=True)
        source_file = self._part_info.part_src_dir / "source.c"
        source_file.write_text('printf("hello\n");', encoding="UTF-8")

        self._handler._run_build(
            StepInfo(self._part_info, Step.BUILD), stdout=None, stderr=None
        )

        # Check that 'source.c' exists in the source dir but not build dir.
        pytest_check.is_true((self._part_info.part_src_dir / "source.c").exists())
        pytest_check.is_not(
            (self._part_info.part_build_dir / "source.c").exists(), out_of_source
        )

    def test_run_build_without_overlay_visibility(self, mocker, new_dir, partitions):
        mocker.patch("craft_parts.executor.step_handler.StepHandler._builtin_build")

        p1 = Part("p1", {"plugin": "nil"}, partitions=partitions)
        ovmgr = OverlayManager(
            project_info=self._project_info,
            part_list=[p1],
            base_layer_dir=None,
            cache_level=0,
        )
        part_info = PartInfo(self._project_info, p1)
        handler = PartHandler(
            p1, part_info=part_info, part_list=[p1], overlay_manager=ovmgr
        )
        handler._run_build(StepInfo(part_info, Step.BUILD), stdout=None, stderr=None)

        assert self._mock_mount_overlayfs.mock_calls == []

    def test_run_stage(self, mocker, partitions):
        default_partition = partitions[0] if partitions is not None else "default"
        mock_step_contents = StepContents(stage=True, partitions=partitions)
        mock_step_contents.partitions_contents[default_partition] = (
            StagePartitionContents(
                files={Path("file")},
                dirs={Path("dir")},
                backstage_files={Path("back_file")},
                backstage_dirs={Path("back_dir")},
            )
        )
        partitions_migration_contents = {}
        if partitions is not None:
            for p in partitions[1:]:
                mock_step_contents.partitions_contents[p] = StagePartitionContents(
                    files=set(),
                    dirs=set(),
                )
                partitions_migration_contents[p] = MigrationContents(
                    files=set(),
                    directories=set(),
                )
        mocker.patch(
            "craft_parts.executor.step_handler.StepHandler._builtin_stage",
            return_value=mock_step_contents,
        )

        state = self._handler._run_stage(
            StepInfo(self._part_info, Step.STAGE), stdout=None, stderr=None
        )
        assert state == states.StageState(
            partition=default_partition,
            part_properties=self._part.spec.marshal(),
            project_options=self._part_info.project_options,
            files={Path("file")},
            directories={Path("dir")},
            partitions_contents=partitions_migration_contents,
            backstage_files={Path("back_file")},
            backstage_directories={Path("back_dir")},
            overlay_hash="6554e32fa718d54160d0511b36f81458e4cb2357",
        )

    def test_run_prime(self, new_dir, mocker, partitions):
        default_partition = partitions[0] if partitions is not None else "default"
        mock_step_contents = StepContents(partitions=partitions)
        mock_step_contents.partitions_contents[default_partition] = (
            StepPartitionContents(
                files={Path("file"), Path("pkg_file")},
                dirs={Path("dir")},
            )
        )
        partitions_migration_contents = {}
        if partitions is not None:
            for p in partitions[1:]:
                mock_step_contents.partitions_contents[p] = StepPartitionContents(
                    files=set(),
                    dirs=set(),
                )
                partitions_migration_contents[p] = MigrationContents(
                    files=set(),
                    directories=set(),
                )
        mocker.patch(
            "craft_parts.executor.step_handler.StepHandler._builtin_prime",
            return_value=mock_step_contents,
        )
        mocker.patch("os.getxattr", return_value=b"pkg")

        original_exists = Path.exists

        def stub_exists(self: Path):
            if self.name == "pkg_file":
                return True
            return original_exists(self)

        mocker.patch(
            "craft_parts.executor.part_handler.Path.exists",
            side_effect=stub_exists,
            autospec=True,
        )

        ovmgr = OverlayManager(
            project_info=self._project_info,
            part_list=[self._part],
            base_layer_dir=None,
            cache_level=0,
        )
        handler = PartHandler(
            self._part,
            track_stage_packages=True,
            part_info=self._part_info,
            part_list=[self._part],
            overlay_manager=ovmgr,
        )

        state = handler._run_prime(
            StepInfo(self._part_info, Step.PRIME), stdout=None, stderr=None
        )
        assert state == states.PrimeState(
            partition=default_partition,
            part_properties=self._part.spec.marshal(),
            project_options=self._part_info.project_options,
            files={Path("file"), Path("pkg_file")},
            directories={Path("dir")},
            partitions_contents=partitions_migration_contents,
            primed_stage_packages={"pkg"},
        )

    def test_run_prime_dont_track_packages(self, mocker, partitions):
        default_partition = partitions[0] if partitions is not None else "default"
        mock_step_contents = StepContents(partitions=partitions)
        mock_step_contents.partitions_contents[default_partition] = (
            StepPartitionContents(
                files={Path("file")},
                dirs={Path("dir")},
            )
        )
        partitions_migration_contents = {}
        if partitions is not None:
            for p in partitions[1:]:
                mock_step_contents.partitions_contents[p] = StagePartitionContents(
                    files=set(),
                    dirs=set(),
                )
                partitions_migration_contents[p] = MigrationContents(
                    files=set(),
                    directories=set(),
                )
        mocker.patch(
            "craft_parts.executor.step_handler.StepHandler._builtin_prime",
            return_value=mock_step_contents,
        )
        mocker.patch("os.getxattr", return_value=b"pkg")

        state = self._handler._run_prime(
            StepInfo(self._part_info, Step.PRIME), stdout=None, stderr=None
        )
        assert state == states.PrimeState(
            partition=default_partition,
            part_properties=self._part.spec.marshal(),
            project_options=self._part_info.project_options,
            files={Path("file")},
            directories={Path("dir")},
            partitions_contents=partitions_migration_contents,
            primed_stage_packages=set(),
        )

    # pylint: disable=too-many-arguments
    @pytest.mark.parametrize(
        ("step", "scriptlet"),
        [
            (Step.PULL, "override-pull"),
            (Step.BUILD, "override-build"),
            (Step.STAGE, "override-stage"),
            (Step.PRIME, "override-prime"),
        ],
    )
    def test_run_step_scriptlet(
        self, new_dir, partitions, mocker, capfd, step, scriptlet
    ):
        """If defined, scriptlets are executed instead of the built-in handler."""
        run_builtin_mock = mocker.patch(
            "craft_parts.executor.step_handler.StepHandler.run_builtin"
        )
        p1 = Part(
            "p1", {"plugin": "nil", scriptlet: "echo hello"}, partitions=partitions
        )
        part_info = PartInfo(self._project_info, p1)
        step_info = StepInfo(part_info, step=step)
        ovmgr = OverlayManager(
            project_info=self._project_info,
            part_list=[self._part],
            base_layer_dir=None,
            cache_level=0,
        )
        handler = PartHandler(
            p1, part_info=part_info, part_list=[p1], overlay_manager=ovmgr
        )

        handler._run_step(
            step_info=step_info,
            scriptlet_name=scriptlet,
            work_dir=Path(),
            stdout=None,
            stderr=None,
        )
        out, err = capfd.readouterr()
        assert out == "hello\n"
        assert err == "+ echo hello\n"
        assert run_builtin_mock.mock_calls == []

        if step in {Step.STAGE, Step.PRIME}:
            assert (
                list(
                    handler._run_step(
                        step_info=step_info,
                        scriptlet_name=scriptlet,
                        work_dir=Path(),
                        stdout=None,
                        stderr=None,
                    ).partitions_contents
                )
                == part_info.partitions
            )

    # pylint: enable=too-many-arguments

    @pytest.mark.parametrize(
        ("step", "scriptlet"),
        [
            (Step.PULL, "override-pull"),
            (Step.BUILD, "override-build"),
            (Step.STAGE, "override-stage"),
            (Step.PRIME, "override-prime"),
        ],
    )
    def test_run_step_empty_scriptlet(
        self, new_dir, partitions, mocker, step, scriptlet
    ):
        """Even empty scriptlets are executed instead of the built-in handler."""
        run_builtin_mock = mocker.patch(
            "craft_parts.executor.step_handler.StepHandler.run_builtin"
        )
        p1 = Part("p1", {"plugin": "nil", scriptlet: ""}, partitions=partitions)
        part_info = PartInfo(self._project_info, p1)
        step_info = StepInfo(part_info, step=step)
        ovmgr = OverlayManager(
            project_info=self._project_info,
            part_list=[self._part],
            base_layer_dir=None,
            cache_level=0,
        )
        handler = PartHandler(
            p1, part_info=part_info, part_list=[p1], overlay_manager=ovmgr
        )

        handler._run_step(
            step_info=step_info,
            scriptlet_name=scriptlet,
            work_dir=Path(),
            stdout=None,
            stderr=None,
        )
        assert run_builtin_mock.mock_calls == []

    @pytest.mark.parametrize(
        ("step", "scriptlet"),
        [
            (Step.PULL, "override-pull"),
            (Step.BUILD, "override-build"),
            (Step.STAGE, "override-stage"),
            (Step.PRIME, "override-prime"),
        ],
    )
    def test_run_step_undefined_scriptlet(
        self, new_dir, partitions, mocker, step, scriptlet
    ):
        """If scriptlets are not defined, execute the built-in handler."""
        run_builtin_mock = mocker.patch(
            "craft_parts.executor.step_handler.StepHandler.run_builtin"
        )
        p1 = Part("p1", {"plugin": "nil", scriptlet: None}, partitions=partitions)
        part_info = PartInfo(self._project_info, p1)
        step_info = StepInfo(part_info, step=step)
        ovmgr = OverlayManager(
            project_info=self._project_info,
            part_list=[self._part],
            base_layer_dir=None,
            cache_level=0,
        )
        handler = PartHandler(
            p1, part_info=part_info, part_list=[p1], overlay_manager=ovmgr
        )

        handler._run_step(
            step_info=step_info,
            scriptlet_name=scriptlet,
            work_dir=Path(),
            stdout=None,
            stderr=None,
        )
        assert run_builtin_mock.mock_calls == [call()]

    @pytest.mark.parametrize(
        ("step", "scriptlet"),
        [
            (Step.PULL, "override-pull"),
            (Step.BUILD, "override-build"),
            (Step.STAGE, "override-stage"),
            (Step.PRIME, "override-prime"),
        ],
    )
    def test_run_step_scriptlet_streams(
        self, new_dir, partitions, capfd, step, scriptlet
    ):
        p1 = Part(
            "p1",
            {"plugin": "nil", scriptlet: "echo hello; echo goodbye >&2"},
            partitions=partitions,
        )
        part_info = PartInfo(self._project_info, p1)
        step_info = StepInfo(part_info, step=step)
        ovmgr = OverlayManager(
            project_info=self._project_info,
            part_list=[self._part],
            base_layer_dir=None,
            cache_level=0,
        )
        handler = PartHandler(
            p1, part_info=part_info, part_list=[p1], overlay_manager=ovmgr
        )

        output_path = Path("output.txt")
        error_path = Path("error.txt")

        with output_path.open("w") as output, error_path.open("w") as error:
            handler._run_step(
                step_info=step_info,
                scriptlet_name=scriptlet,
                work_dir=Path(),
                stdout=output,
                stderr=error,
            )

        out, err = capfd.readouterr()
        assert out == ""
        assert err == ""
        assert output_path.read_text() == "hello\n"
        assert error_path.read_text() == "+ echo hello\n+ echo goodbye\ngoodbye\n"

    def test_run_stage_with_override_stage(self, new_dir, partitions, mocker):
        default_partition = partitions[0] if partitions is not None else "default"
        mock_step_contents = StepContents(stage=True, partitions=partitions)
        mock_step_contents.partitions_contents[default_partition] = (
            StagePartitionContents(
                files={Path("file")},
                dirs={Path("dir")},
                backstage_files={Path("back_file")},
                backstage_dirs={Path("back_dir")},
            )
        )
        partitions_migration_contents = {}
        if partitions is not None:
            for p in partitions[1:]:
                mock_step_contents.partitions_contents[p] = StagePartitionContents(
                    files=set(),
                    dirs=set(),
                )
                partitions_migration_contents[p] = MigrationContents(
                    files=set(),
                    directories=set(),
                )
        p1 = Part(
            "p1",
            {"plugin": "nil", "override-stage": "craftctl default"},
            partitions=partitions,
        )
        part_info = PartInfo(self._project_info, p1)
        step_info = StepInfo(part_info, step=Step.STAGE)
        ovmgr = OverlayManager(
            project_info=self._project_info,
            part_list=[self._part],
            base_layer_dir=None,
            cache_level=0,
        )
        handler = PartHandler(
            p1, part_info=part_info, part_list=[p1], overlay_manager=ovmgr
        )
        mocker.patch(
            "craft_parts.executor.step_handler.StepHandler.run_scriptlet",
            return_value=mock_step_contents,
        )

        state = handler._run_stage(step_info, stdout=None, stderr=None)
        assert state == states.StageState(
            partition=default_partition,
            part_properties=p1.spec.marshal(),
            project_options=part_info.project_options,
            files={Path("file")},
            directories={Path("dir")},
            partitions_contents=partitions_migration_contents,
            backstage_files={Path("back_file")},
            backstage_directories={Path("back_dir")},
            overlay_hash="6554e32fa718d54160d0511b36f81458e4cb2357",
        )

    def test_run_prime_with_override_prime(self, new_dir, partitions, mocker):
        default_partition = partitions[0] if partitions is not None else "default"
        mock_step_contents = StepContents(partitions=partitions)
        mock_step_contents.partitions_contents[default_partition] = (
            StepPartitionContents(
                files={Path("file")},
                dirs={Path("dir")},
            )
        )
        partitions_migration_contents = {}
        if partitions is not None:
            for p in partitions[1:]:
                mock_step_contents.partitions_contents[p] = StepPartitionContents(
                    files=set(),
                    dirs=set(),
                )
                partitions_migration_contents[p] = MigrationContents(
                    files=set(),
                    directories=set(),
                )
        p1 = Part(
            "p1",
            {"plugin": "nil", "override-prime": "craftctl default"},
            partitions=partitions,
        )
        part_info = PartInfo(self._project_info, p1)
        step_info = StepInfo(part_info, step=Step.PRIME)
        ovmgr = OverlayManager(
            project_info=self._project_info,
            part_list=[self._part],
            base_layer_dir=None,
            cache_level=0,
        )
        handler = PartHandler(
            p1, part_info=part_info, part_list=[p1], overlay_manager=ovmgr
        )
        mocker.patch(
            "craft_parts.executor.step_handler.StepHandler.run_scriptlet",
            return_value=mock_step_contents,
        )

        state = handler._run_prime(step_info, stdout=None, stderr=None)
        assert state.partition == default_partition
        assert state.files == {Path("file")}
        assert state.directories == {Path("dir")}
        assert state.partitions_contents == partitions_migration_contents


@pytest.mark.usefixtures("new_dir")
class TestPartUpdateHandler:
    """Verify step update processing."""

    @pytest.fixture(autouse=True)
    def setup_method_fixture(self, mocker, new_dir, partitions):
        # pylint: disable=attribute-defined-outside-init
        self._part = Part(
            "foo",
            {
                "plugin": "dump",
                "source": "subdir",
            },
            partitions=partitions,
        )
        Path("subdir").mkdir()
        Path("subdir/foo.txt").write_text("content")

        self._dirs = ProjectDirs(partitions=partitions)

        self._project_info = ProjectInfo(
            application_name="test",
            cache_dir=new_dir,
            partitions=partitions,
            project_dirs=self._dirs,
        )
        ovmgr = OverlayManager(
            project_info=self._project_info,
            part_list=[self._part],
            base_layer_dir=None,
            cache_level=0,
        )
        self._part_info = PartInfo(self._project_info, self._part)
        self._handler = PartHandler(
            self._part,
            part_info=self._part_info,
            part_list=[self._part],
            overlay_manager=ovmgr,
        )
        # pylint: enable=attribute-defined-outside-init

    def test_update_pull(self):
        self._handler.run_action(Action("foo", Step.PULL))

        source_file = Path("subdir/foo.txt")
        os_utils.TimedWriter.write_text(source_file, "change")
        Path("parts/foo/src/bar.txt").touch()

        self._handler.run_action(Action("foo", Step.PULL, ActionType.UPDATE))

        assert Path("parts/foo/src/foo.txt").read_text() == "change"
        assert Path("parts/foo/src/bar.txt").exists()

    def test_update_pull_no_source(self, new_dir, partitions, caplog):
        caplog.set_level(logging.WARNING)
        p1 = Part("p1", {"plugin": "nil"}, partitions=partitions)
        part_info = PartInfo(self._project_info, part=p1)
        ovmgr = OverlayManager(
            project_info=self._project_info,
            part_list=[self._part],
            base_layer_dir=None,
            cache_level=0,
        )
        handler = PartHandler(
            p1, part_info=part_info, part_list=[p1], overlay_manager=ovmgr
        )

        assert handler._source_handler is None

        # this shouldn't fail
        handler.run_action(Action("p1", Step.PULL, ActionType.UPDATE))

        assert caplog.records[0].message == (
            "Update requested on part 'p1' without a source handler."
        )

    def test_update_pull_with_scriptlet(self, new_dir, partitions, capfd):
        p1 = Part(
            "p1",
            {"plugin": "nil", "override-pull": "echo hello"},
            partitions=partitions,
        )
        part_info = PartInfo(self._project_info, p1)
        ovmgr = OverlayManager(
            project_info=self._project_info,
            part_list=[self._part],
            base_layer_dir=None,
            cache_level=0,
        )
        handler = PartHandler(
            p1, part_info=part_info, part_list=[p1], overlay_manager=ovmgr
        )

        handler.run_action(Action("foo", Step.PULL, ActionType.UPDATE))

        out, err = capfd.readouterr()
        assert out == "hello\n"
        assert err == "+ echo hello\n"

    _update_build_path = Path("parts/foo/install/foo.txt")

    @pytest.mark.slow
    def test_update_build(self):
        self._handler._make_dirs()
        self._handler.run_action(Action("foo", Step.PULL))
        self._handler.run_action(Action("foo", Step.OVERLAY))
        self._handler.run_action(Action("foo", Step.BUILD))

        source_file = Path("subdir/foo.txt")
        os_utils.TimedWriter.write_text(source_file, "change")

        self._handler.run_action(Action("foo", Step.BUILD, ActionType.UPDATE))

        assert self._update_build_path.read_text() == "change"

    @pytest.mark.slow
    def test_update_build_stage_packages(self, new_dir, partitions, mocker):
        def fake_unpack(**_):
            Path("parts/foo/install/hello").touch()

        mocker.patch(
            "craft_parts.packages.Repository.unpack_stage_packages", new=fake_unpack
        )
        mocker.patch(
            "craft_parts.packages.Repository.fetch_stage_packages",
            return_value=["pkg1", "pkg2"],
        )

        part = Part(
            "foo",
            {"plugin": "dump", "source": "subdir", "stage-packages": ["pkg"]},
            partitions=partitions,
        )
        ovmgr = OverlayManager(
            project_info=self._project_info,
            part_list=[part],
            base_layer_dir=None,
            cache_level=0,
        )
        part_info = PartInfo(self._project_info, part)
        handler = PartHandler(
            part,
            part_info=part_info,
            part_list=[part],
            overlay_manager=ovmgr,
        )
        handler._make_dirs()
        handler.run_action(Action("foo", Step.PULL))
        handler.run_action(Action("foo", Step.OVERLAY))
        handler.run_action(Action("foo", Step.BUILD))

        assert Path("parts/foo/install/hello").exists()

        handler.run_action(Action("foo", Step.BUILD, ActionType.UPDATE))

        assert Path("parts/foo/install/hello").exists()

    @pytest.mark.parametrize("step", [Step.STAGE, Step.PRIME])
    def test_update_invalid(self, step):
        with pytest.raises(errors.InvalidAction):
            self._handler.run_action(Action("foo", step, ActionType.UPDATE))


def _run_step_migration(handler: PartHandler, step: Step) -> None:
    if step > Step.STAGE:
        handler.run_action(Action("", Step.STAGE))
    handler.run_action(Action("", step))


@pytest.mark.usefixtures("new_dir")
class TestPartCleanHandler:
    """Verify step update processing."""

    @pytest.fixture(autouse=True)
    def setup_method_fixture(self, mocker, new_dir, partitions):
        # pylint: disable=attribute-defined-outside-init
        self._part = Part(
            "foo", {"plugin": "dump", "source": "subdir"}, partitions=partitions
        )
        Path("subdir/bar").mkdir(parents=True)
        Path("subdir/foo.txt").write_text("content")

        info = ProjectInfo(
            application_name="test", cache_dir=new_dir, partitions=partitions
        )
        ovmgr = OverlayManager(
            project_info=info,
            part_list=[self._part],
            base_layer_dir=None,
            cache_level=0,
        )
        self._part_info = PartInfo(info, self._part)
        self._handler = PartHandler(
            self._part,
            part_info=self._part_info,
            part_list=[self._part],
            overlay_manager=ovmgr,
        )
        # pylint: enable=attribute-defined-outside-init

    @pytest.mark.parametrize(
        ("step", "test_dir", "state_file"),
        [
            (Step.PULL, "parts/foo/src", "pull"),
            (Step.BUILD, "parts/foo/install", "build"),
            (Step.STAGE, "stage", "stage"),
            (Step.PRIME, "prime", "prime"),
        ],
    )
    def test_clean_step(self, mocker, step, test_dir, state_file):
        self._handler._make_dirs()
        for each_step in [*step.previous_steps(), step]:
            self._handler.run_action(Action("foo", each_step))

        assert Path(test_dir, "foo.txt").is_file()
        assert Path(test_dir, "bar").is_dir()
        assert Path(f"parts/foo/state/{state_file}").is_file()

        self._handler.clean_step(step)

        pytest_check.is_false(Path(test_dir, "foo.txt").is_file())
        pytest_check.is_false(Path(test_dir, "bar").is_dir())
        pytest_check.is_false(Path(f"parts/foo/state/{state_file}").is_file())

    def test_clean_step_removes_override_primed_files(self, new_dir, partitions):
        """Cleaning prime step removes files tracked by override-prime."""
        p1 = Part(
            "p1",
            {
                "plugin": "nil",
                "override-build": ': > "$CRAFT_PART_INSTALL/bar.txt"\ncraftctl default',
                "override-stage": "craftctl default",
                "override-prime": "craftctl default",
            },
            partitions=partitions,
        )
        info = ProjectInfo(
            application_name="test", cache_dir=new_dir, partitions=partitions
        )
        ovmgr = OverlayManager(
            project_info=info,
            part_list=[p1],
            base_layer_dir=None,
            cache_level=0,
        )
        part_info = PartInfo(info, p1)
        handler = PartHandler(
            p1,
            part_info=part_info,
            part_list=[p1],
            overlay_manager=ovmgr,
        )
        handler._make_dirs()
        for step in [Step.PULL, Step.BUILD, Step.STAGE, Step.PRIME]:
            handler.run_action(Action("p1", step))

        assert Path("prime/bar.txt").is_file()
        assert Path("parts/p1/state/prime").is_file()

        handler.clean_step(Step.PRIME)

        assert not Path("prime/bar.txt").exists()
        assert not Path("parts/p1/state/prime").exists()


@pytest.mark.usefixtures("new_dir")
class TestRerunStep:
    """Verify rerun actions."""

    @pytest.mark.parametrize("step", list(Step))
    def test_rerun_action(self, mocker, new_dir, partitions, step):
        p1 = Part("p1", {"plugin": "nil"}, partitions=partitions)
        info = ProjectInfo(
            application_name="test", cache_dir=new_dir, partitions=partitions
        )
        part_info = PartInfo(info, p1)
        ovmgr = OverlayManager(
            project_info=info,
            part_list=[p1],
            base_layer_dir=None,
            cache_level=0,
        )
        handler = PartHandler(
            p1, part_info=part_info, part_list=[p1], overlay_manager=ovmgr
        )

        mock_clean = mocker.patch(
            "craft_parts.executor.part_handler.PartHandler.clean_step"
        )
        mock_callback = mocker.patch("craft_parts.callbacks.run_pre_step")
        mock = mocker.MagicMock()
        mock.attach_mock(mock_clean, "clean_step")
        mock.attach_mock(mock_callback, "run_pre_step")

        handler.run_action(Action("p1", step, ActionType.RERUN))
        calls = [mocker.call.clean_step(step=x) for x in [step, *step.next_steps()]]
        calls.append(mocker.call.run_pre_step(mocker.ANY))
        mock.assert_has_calls(calls)


@pytest.mark.usefixtures("new_dir")
class TestPackages:
    """Verify package handling."""

    @pytest.mark.parametrize(
        ("part_key", "declared_names", "fetched_names"),
        [
            pytest.param(
                "stage-packages",
                ["pkg1"],
                ["pkg1", "pkg2"],
                id="stage-packages",
            ),
            pytest.param(
                "stage-slices",
                ["pkg1_bins"],
                ["pkg1_bins", "pkg2_bins"],
                id="stage-slices",
            ),
        ],
    )
    def test_fetch_stage_packages_or_slices(
        self, mocker, new_dir, partitions, part_key, declared_names, fetched_names
    ):
        """The part handler should handle stage-packages and stage-slices identically."""
        fetch_stage_packages = mocker.patch(
            "craft_parts.packages.Repository.fetch_stage_packages",
            return_value=fetched_names,
        )

        p1 = Part(
            "p1", {"plugin": "nil", part_key: declared_names}, partitions=partitions
        )
        info = ProjectInfo(application_name="test", cache_dir=new_dir)
        part_info = PartInfo(info, p1)
        step_info = StepInfo(part_info, step=Step.PULL)
        ovmgr = OverlayManager(
            project_info=info, part_list=[p1], base_layer_dir=None, cache_level=0
        )
        handler = PartHandler(
            p1, part_info=part_info, part_list=[p1], overlay_manager=ovmgr
        )

        result = handler._fetch_stage_packages(step_info=step_info)
        assert result == fetched_names
        fetch_stage_packages.assert_called_once_with(
            cache_dir=mocker.ANY,
            package_names=declared_names,
            arch=mocker.ANY,
            base=mocker.ANY,
            stage_packages_path=mocker.ANY,
        )

    def test_fetch_stage_packages_none(self, mocker, new_dir, partitions):
        p1 = Part("p1", {"plugin": "nil"}, partitions=partitions)
        info = ProjectInfo(application_name="test", cache_dir=new_dir)
        part_info = PartInfo(info, p1)
        step_info = StepInfo(part_info, step=Step.PULL)
        ovmgr = OverlayManager(
            project_info=info, part_list=[p1], base_layer_dir=None, cache_level=0
        )
        handler = PartHandler(
            p1, part_info=part_info, part_list=[p1], overlay_manager=ovmgr
        )

        result = handler._fetch_stage_packages(step_info=step_info)
        assert result is None

    def test_fetch_stage_packages_error(self, mocker, new_dir, partitions):
        mocker.patch(
            "craft_parts.packages.Repository.fetch_stage_packages",
            side_effect=packages.errors.PackageNotFound("pkg1"),
        )

        p1 = Part(
            "p1", {"plugin": "nil", "stage-packages": ["pkg1"]}, partitions=partitions
        )
        info = ProjectInfo(application_name="test", cache_dir=new_dir)
        part_info = PartInfo(info, p1)
        step_info = StepInfo(part_info, step=Step.PULL)
        ovmgr = OverlayManager(
            project_info=info, part_list=[p1], base_layer_dir=None, cache_level=0
        )
        handler = PartHandler(
            p1, part_info=part_info, part_list=[p1], overlay_manager=ovmgr
        )

        with pytest.raises(errors.StagePackageNotFound) as raised:
            handler._fetch_stage_packages(step_info=step_info)
        assert raised.value.part_name == "p1"
        assert raised.value.package_name == "pkg1"

    def test_pull_fetch_stage_packages_arch(self, mocker, new_dir, partitions):
        """Verify _run_pull fetches stage packages from the host architecture."""
        getpkg = mocker.patch(
            "craft_parts.packages.Repository.fetch_stage_packages",
            return_value=["pkg1"],
        )

        part = Part(
            "foo", {"plugin": "nil", "stage-packages": ["pkg1"]}, partitions=partitions
        )
        info = ProjectInfo(application_name="test", cache_dir=new_dir)
        part_info = PartInfo(info, part)
        ovmgr = OverlayManager(
            project_info=info, part_list=[part], base_layer_dir=None, cache_level=0
        )
        handler = PartHandler(
            part, part_info=part_info, part_list=[part], overlay_manager=ovmgr
        )

        handler._run_pull(StepInfo(part_info, Step.PULL), stdout=None, stderr=None)
        getpkg.assert_called_once_with(
            cache_dir=mocker.ANY,
            base=mocker.ANY,
            package_names=mocker.ANY,
            stage_packages_path=mocker.ANY,
            arch=part_info.host_arch,
        )

    def test_fetch_stage_snaps(self, mocker, new_dir, partitions):
        mock_download_snaps = mocker.patch(
            "craft_parts.packages.snaps.download_snaps",
            return_value=["word-salad=42"],
        )

        p1 = Part(
            "p1",
            {"plugin": "nil", "stage-snaps": ["word-salad"]},
            partitions=partitions,
        )
        info = ProjectInfo(application_name="test", cache_dir=new_dir)
        part_info = PartInfo(info, p1)
        ovmgr = OverlayManager(
            project_info=info, part_list=[p1], base_layer_dir=None, cache_level=0
        )
        handler = PartHandler(
            p1, part_info=part_info, part_list=[p1], overlay_manager=ovmgr
        )

        result = handler._fetch_stage_snaps()
        assert result == ["word-salad=42"]
        mock_download_snaps.assert_called_once_with(
            snaps_list=["word-salad"],
            directory=Path(new_dir, "parts/p1/stage_snaps"),
        )

    def test_fetch_stage_snaps_none(self, mocker, new_dir, partitions):
        p1 = Part("p1", {"plugin": "nil"}, partitions=partitions)
        info = ProjectInfo(application_name="test", cache_dir=new_dir)
        part_info = PartInfo(info, p1)
        ovmgr = OverlayManager(
            project_info=info, part_list=[p1], base_layer_dir=None, cache_level=0
        )
        handler = PartHandler(
            p1, part_info=part_info, part_list=[p1], overlay_manager=ovmgr
        )

        result = handler._fetch_stage_snaps()
        assert result is None

    def test_unpack_stage_packages(self, mocker, new_dir, partitions):
        getpkg = mocker.patch(
            "craft_parts.packages.Repository.fetch_stage_packages",
            return_value=["pkg1", "pkg2"],
        )
        unpack = mocker.patch("craft_parts.packages.Repository.unpack_stage_packages")
        mocker.patch("craft_parts.executor.part_handler.PartHandler._run_step")

        p1 = Part(
            "foo", {"plugin": "nil", "stage-packages": ["pkg1"]}, partitions=partitions
        )
        info = ProjectInfo(application_name="test", cache_dir=new_dir)
        part_info = PartInfo(info, p1)
        ovmgr = OverlayManager(
            project_info=info, part_list=[p1], base_layer_dir=None, cache_level=0
        )
        handler = PartHandler(
            p1, part_info=part_info, part_list=[p1], overlay_manager=ovmgr
        )

        state = handler._run_pull(
            StepInfo(part_info, Step.PULL), stdout=None, stderr=None
        )
        getpkg.assert_called_once_with(
            cache_dir=new_dir,
            base=mocker.ANY,
            package_names=["pkg1"],
            stage_packages_path=Path(new_dir / "parts/foo/stage_packages"),
            arch=mocker.ANY,
        )

        assert cast(states.PullState, state).assets["stage-packages"] == [
            "pkg1",
            "pkg2",
        ]

        handler._run_build(StepInfo(part_info, Step.BUILD), stdout=None, stderr=None)
        unpack.assert_called_once()

    def test_unpack_stage_snaps(self, mocker, new_dir, partitions):
        mock_snap_provision = mocker.patch(
            "craft_parts.sources.snap_source.SnapSource.provision",
        )

        p1 = Part(
            "p1", {"plugin": "nil", "stage-snaps": ["snap1"]}, partitions=partitions
        )
        info = ProjectInfo(application_name="test", cache_dir=new_dir)
        part_info = PartInfo(info, p1)
        ovmgr = OverlayManager(
            project_info=info, part_list=[p1], base_layer_dir=None, cache_level=0
        )
        handler = PartHandler(
            p1, part_info=part_info, part_list=[p1], overlay_manager=ovmgr
        )

        Path("parts/p1/stage_snaps").mkdir(parents=True)
        Path("parts/p1/install").mkdir(parents=True)
        Path("parts/p1/stage_snaps/snap1.snap").write_text("content")

        handler._unpack_stage_snaps()
        mock_snap_provision.assert_called_once_with(
            new_dir / "parts/p1/install",
            keep=True,
        )

    def test_get_build_packages(self, new_dir, partitions):
        p1 = Part(
            "p1",
            {"plugin": "make", "source": "a.tgz", "build-packages": ["pkg1"]},
            partitions=partitions,
        )
        info = ProjectInfo(application_name="test", cache_dir=new_dir)
        part_info = PartInfo(info, p1)
        ovmgr = OverlayManager(
            project_info=info, part_list=[p1], base_layer_dir=None, cache_level=0
        )
        handler = PartHandler(
            p1, part_info=part_info, part_list=[p1], overlay_manager=ovmgr
        )
        assert sorted(handler.build_packages) == ["gcc", "make", "pkg1", "tar"]

    def test_get_build_packages_with_source_type(self, new_dir, partitions):
        p1 = Part(
            "p1",
            {
                "plugin": "make",
                "source": "source",
                "source-type": "git",
                "build-packages": ["pkg1"],
            },
            partitions=partitions,
        )
        info = ProjectInfo(application_name="test", cache_dir=new_dir)
        part_info = PartInfo(info, p1)
        ovmgr = OverlayManager(
            project_info=info, part_list=[p1], base_layer_dir=None, cache_level=0
        )
        handler = PartHandler(
            p1, part_info=part_info, part_list=[p1], overlay_manager=ovmgr
        )
        assert sorted(handler.build_packages) == ["gcc", "git", "make", "pkg1"]

    def test_get_build_snaps(self, new_dir, partitions):
        p1 = Part(
            "p1",
            {"plugin": "nil", "build-snaps": ["word-salad"]},
            partitions=partitions,
        )
        info = ProjectInfo(application_name="test", cache_dir=new_dir)
        part_info = PartInfo(info, p1)
        ovmgr = OverlayManager(
            project_info=info, part_list=[p1], base_layer_dir=None, cache_level=0
        )
        handler = PartHandler(
            p1, part_info=part_info, part_list=[p1], overlay_manager=ovmgr
        )
        assert handler.build_snaps == ["word-salad"]

    def test_get_build_snaps_with_source_type(
        self, new_dir: Path, partitions: list[str] | None, mocker: MockerFixture
    ) -> None:
        p1 = Part(
            "p1",
            {
                "plugin": "make",
                "source": "source",
                "source-type": "git",
                "build-packages": ["pkg1"],
                "build-snaps": ["foo", "bar"],
            },
            partitions=partitions,
        )

        git_source_mock = mocker.patch(
            "craft_parts.sources.git_source.GitSource.get_pull_snaps"
        )
        git_source_mock.return_value = {"test-snap"}

        info = ProjectInfo(application_name="test", cache_dir=new_dir)
        part_info = PartInfo(info, p1)
        ovmgr = OverlayManager(
            project_info=info, part_list=[p1], base_layer_dir=None, cache_level=0
        )
        handler = PartHandler(
            p1, part_info=part_info, part_list=[p1], overlay_manager=ovmgr
        )

        assert sorted(handler.build_snaps) == sorted(["test-snap", "foo", "bar"])


class TestFileFilter:
    """File filter test cases."""

    _destdir = Path("destdir")

    @staticmethod
    def _partition() -> str:
        return "default"

    @pytest.fixture(autouse=True)
    def setup_method_fixture(self, new_dir, partitions):
        (self._destdir / "dir1").mkdir(parents=True)
        (self._destdir / "dir1/dir2").mkdir(parents=True)
        (self._destdir / "file1").touch()
        (self._destdir / "file2").touch()
        (self._destdir / "dir1/file3").touch()
        (self._destdir / "file4").symlink_to("file2")
        (self._destdir / "dir3").symlink_to("dir1")

    def test_apply_file_filter_empty(self, new_dir, partitions):
        fileset = filesets.Fileset([])
        files, dirs = filesets.migratable_filesets(
            fileset, self._destdir, "default", self._partition()
        )
        part_handler._apply_file_filter(
            filter_files=files, filter_dirs=dirs, destdir=self._destdir
        )

        pytest_check.is_true((self._destdir / "file1").is_file())
        pytest_check.is_true((self._destdir / "file2").is_file())
        pytest_check.is_true((self._destdir / "dir1/dir2").is_dir())
        pytest_check.is_true((self._destdir / "dir1/file3").is_file())
        pytest_check.is_true((self._destdir / "file4").is_symlink())
        pytest_check.is_true((self._destdir / "dir3").is_symlink())

    def test_apply_file_filter_remove_file(self, new_dir, partitions):
        fileset = filesets.Fileset(["-file1", "-dir1/file3"])
        files, dirs = filesets.migratable_filesets(
            fileset, self._destdir, "default", self._partition()
        )
        part_handler._apply_file_filter(
            filter_files=files, filter_dirs=dirs, destdir=self._destdir
        )

        pytest_check.is_false((self._destdir / "file1").exists())
        pytest_check.is_true((self._destdir / "file2").is_file())
        pytest_check.is_true((self._destdir / "dir1/dir2").is_dir())
        pytest_check.is_false((self._destdir / "dir1/file3").exists())
        pytest_check.is_true((self._destdir / "file4").is_symlink())
        pytest_check.is_true((self._destdir / "dir3").is_symlink())

    def test_apply_file_filter_remove_dir(self, new_dir, partitions):
        fileset = filesets.Fileset(["-dir1", "-dir1/dir2"])
        files, dirs = filesets.migratable_filesets(
            fileset, self._destdir, "default", self._partition()
        )
        part_handler._apply_file_filter(
            filter_files=files, filter_dirs=dirs, destdir=self._destdir
        )

        pytest_check.is_true((self._destdir / "file1").is_file())
        pytest_check.is_true((self._destdir / "file2").is_file())
        pytest_check.is_false((self._destdir / "dir1").exists())
        pytest_check.is_true((self._destdir / "file4").is_symlink())
        pytest_check.is_true((self._destdir / "dir3").is_symlink())

    def test_apply_file_filter_remove_symlink(self, new_dir, partitions):
        fileset = filesets.Fileset(["-file4", "-dir3"])
        files, dirs = filesets.migratable_filesets(
            fileset, self._destdir, "default", self._partition()
        )
        part_handler._apply_file_filter(
            filter_files=files, filter_dirs=dirs, destdir=self._destdir
        )

        pytest_check.is_true((self._destdir / "file1").is_file())
        pytest_check.is_true((self._destdir / "file2").is_file())
        pytest_check.is_true((self._destdir / "dir1/dir2").is_dir())
        pytest_check.is_true((self._destdir / "dir1/file3").is_file())
        pytest_check.is_false((self._destdir / "file4").exists())
        pytest_check.is_false((self._destdir / "dir3").exists())

    def test_apply_file_filter_keep_file(self, new_dir, partitions):
        fileset = filesets.Fileset(["dir1/file3"])
        files, dirs = filesets.migratable_filesets(
            fileset, self._destdir, "default", self._partition()
        )
        part_handler._apply_file_filter(
            filter_files=files, filter_dirs=dirs, destdir=self._destdir
        )

        pytest_check.is_false((self._destdir / "file1").exists())
        pytest_check.is_false((self._destdir / "file2").exists())
        pytest_check.is_false((self._destdir / "dir1/dir2").exists())
        pytest_check.is_true((self._destdir / "dir1/file3").is_file())
        pytest_check.is_false((self._destdir / "file4").exists())
        pytest_check.is_false((self._destdir / "dir3").exists())


@pytest.mark.usefixtures("new_dir")
class TestHelpers:
    """Verify helper functions."""

    def test_remove_file(self):
        test_file = Path("foo.txt")
        test_file.write_text("content")
        assert test_file.exists()

        part_handler._remove(test_file)
        assert test_file.is_file() is False

    def test_remove_symlink(self):
        test_link = Path("foo")
        test_link.symlink_to("target")
        assert test_link.is_symlink()

        part_handler._remove(test_link)
        assert test_link.exists() is False

    def test_remove_dir(self):
        test_dir = Path("bar")
        test_dir.mkdir()
        assert test_dir.is_dir()

        part_handler._remove(test_dir)
        assert test_dir.exists() is False

    def test_remove_non_existent(self):
        # this should not raise and exception
        part_handler._remove(Path("not_here"))

    @pytest.mark.parametrize(
        ("consolidated_states", "migrated_files", "migrated_directories", "result"),
        [
            (
                {},
                {"default": {"a": Path("a")}},
                {"default": {"b": Path("b")}},
                {
                    "default": MigrationState(
                        partition="default",
                        files={Path("a")},
                        directories={Path("b")},
                    )
                },
            ),
            (
                {
                    "default": MigrationState(
                        partition="default",
                        files={Path("foo")},
                        directories={Path("bar")},
                    )
                },
                {"default": {"a-key": Path("a-value"), "c-key": Path("c-value")}},
                {"default": {"b-key": Path("b-value")}},
                {
                    "default": MigrationState(
                        partition="default",
                        files={Path("foo"), Path("a-value"), Path("c-value")},
                        directories={Path("bar"), Path("b-value")},
                    )
                },
            ),
            (
                {
                    "partition-a": MigrationState(
                        partition="partition-a",
                        files={Path("foo")},
                        directories={Path("bar")},
                    )
                },
                {"default": {"a": Path("a")}},
                {"default": {"b": Path("b")}},
                {
                    "default": MigrationState(
                        partition="default",
                        files={Path("a")},
                        directories={Path("b")},
                    ),
                    "partition-a": MigrationState(
                        partition="partition-a",
                        files={Path("foo")},
                        directories={Path("bar")},
                    ),
                },
            ),
            (
                {
                    "partition-a": MigrationState(
                        partition="partition-a",
                        files={Path("foo")},
                        directories={Path("bar")},
                    )
                },
                {"partition-b": {"a": Path("a")}},
                {"partition-c": {"b": Path("b")}},
                {
                    "partition-c": MigrationState(
                        partition="partition-c",
                        directories={Path("b")},
                    ),
                    "partition-a": MigrationState(
                        partition="partition-a",
                        files={Path("foo")},
                        directories={Path("bar")},
                    ),
                    "partition-b": MigrationState(
                        partition="partition-b",
                        files={Path("a")},
                    ),
                },
            ),
        ],
    )
    def test_consolidated_states(
        self, consolidated_states, migrated_files, migrated_directories, result
    ):
        part_handler._consolidate_states(
            consolidated_states=consolidated_states,
            migrated_files=migrated_files,
            migrated_directories=migrated_directories,
        )

        assert consolidated_states == result


@pytest.mark.usefixtures("new_dir")
class TestDirs:
    """Test project dirs handling."""

    def test_makedirs(self, new_dir, partitions):
        part = Part(
            "foo",
            {
                "plugin": "nil",
                "source": ".",
            },
            partitions=partitions,
        )
        info = ProjectInfo(
            application_name="test", cache_dir=new_dir, partitions=partitions
        )
        part_info = PartInfo(info, part)
        ovmgr = OverlayManager(
            project_info=info, part_list=[part], base_layer_dir=None, cache_level=0
        )
        handler = PartHandler(
            part,
            part_info=part_info,
            part_list=[part],
            overlay_manager=ovmgr,
        )

        handler._make_dirs()

        for i, p in enumerate(partitions or (None,)):
            partition_dir = Path()
            if p is not None and p != "default":
                partition_dir = Path("partitions", p)

            for d in ["parts", "overlay", "prime", "stage"]:
                sub_dir = partition_dir / d

                assert sub_dir.exists()
                # Test directories for the first entry, aliasing the default partition,
                # are symlinks targeting the default directories.
                if i == 0 and p is not None and p != "default":
                    assert sub_dir.is_symlink()
                    assert sub_dir.readlink() == Path(d).resolve()

    @staticmethod
    def _part_and_handler(
        *,
        usrmerged_by_default,
        partitions,
        new_dir,
        plugin: str = "make",
        part_spec: dict[str, Any] | None = None,
        build_environment: Iterable[str] | None = None,
    ) -> tuple[Part, PartHandler]:
        spec = part_spec or {}
        part = Part(
            "foo",
            {"plugin": plugin, "source": ".", **spec},
            partitions=partitions,
        )
        info = ProjectInfo(
            application_name="test",
            cache_dir=new_dir,
            partitions=partitions,
            usrmerged_by_default=usrmerged_by_default,
        )
        part_info = PartInfo(info, part)
        ovmgr = OverlayManager(
            project_info=info, part_list=[part], base_layer_dir=None, cache_level=0
        )
        handler = PartHandler(
            part,
            part_info=part_info,
            part_list=[part],
            overlay_manager=ovmgr,
            build_environment=build_environment,
        )

        return part, handler

    @staticmethod
    def _assert_usrmerged(path: Path) -> None:
        for name in ("bin", "lib", "lib64", "sbin"):
            actual = path / f"usr/{name}"
            assert actual.is_dir()

            symlink = path / name
            assert symlink.is_symlink()
            assert symlink.readlink() == Path(f"usr/{name}")

    def test_makedirs_usrmerged_default(self, new_dir, partitions):
        """Test the behavior when 'usrmerged_by_default' is True."""
        part, handler = self._part_and_handler(
            usrmerged_by_default=True,
            new_dir=new_dir,
            partitions=partitions,
        )

        handler._make_dirs()

        # Check usrmerged structure in the install dir
        self._assert_usrmerged(part.part_install_dir)

    @pytest.mark.parametrize("plugin", ["nil", "dump"])
    def test_makedirs_usrmerged_dump_nil(self, new_dir, partitions, plugin):
        """Test the behavior when 'usrmerged_by_default' is True but the plugin is 'nil' or 'dump."""
        part, handler = self._part_and_handler(
            usrmerged_by_default=True,
            new_dir=new_dir,
            partitions=partitions,
            plugin=plugin,
        )

        handler._make_dirs()

        assert list(part.part_install_dir.iterdir()) == []

    @pytest.mark.parametrize("plugin", ["nil", "dump", "make"])
    def test_makedirs_enable_usrmerge(self, new_dir, partitions, plugin):
        """Test the behavior when 'usrmerged_by_default' is False but a part opts-in."""
        part, handler = self._part_and_handler(
            usrmerged_by_default=False,
            new_dir=new_dir,
            partitions=partitions,
            plugin=plugin,
            part_spec={"build-attributes": ["enable-usrmerge"]},
        )

        handler._make_dirs()

        # Check usrmerged structure in the install dir
        self._assert_usrmerged(part.part_install_dir)

    @pytest.mark.parametrize("plugin", ["nil", "dump", "make"])
    def test_makedirs_disable_usrmerge(self, new_dir, partitions, plugin):
        """Test the behavior when 'usrmerged_by_default' is True but a part opts-out."""
        part, handler = self._part_and_handler(
            usrmerged_by_default=True,
            new_dir=new_dir,
            partitions=partitions,
            plugin=plugin,
            part_spec={"build-attributes": ["disable-usrmerge"]},
        )

        handler._make_dirs()

        assert list(part.part_install_dir.iterdir()) == []

    def test_build_environment(self, new_dir, partitions):
        """Test application-specified build environment variables."""
        part, handler = self._part_and_handler(
            usrmerged_by_default=True,
            new_dir=new_dir,
            partitions=partitions,
            plugin="nil",
            build_environment=['FOO="foo value"', 'BAR="bar value"'],
        )

        handler._make_dirs()
        step_env = handler._prepend_build_environment("content")

        assert step_env == textwrap.dedent("""\
            # Build environment from application
            export FOO="foo value"
            export BAR="bar value"

            content""")

    def test_build_environment_from_generator(self, new_dir, partitions):
        """Test application-specified build environment variables."""

        def envgen() -> Generator[str]:
            yield from ['FOO="foo value"', 'BAR="bar value"']

        part, handler = self._part_and_handler(
            usrmerged_by_default=True,
            new_dir=new_dir,
            partitions=partitions,
            plugin="nil",
            build_environment=envgen(),
        )

        handler._make_dirs()
        step_env = handler._prepend_build_environment("content")

        assert step_env == textwrap.dedent("""\
            # Build environment from application
            export FOO="foo value"
            export BAR="bar value"

            content""")


class TestOverrideAliasedPartitions:
    """Override scriptlets with an aliased default partition.

    Kept out of TestPartHandling so the feature test suites that inherit it
    do not run these with their own features already enabled.
    """

    def test_run_prime_override_aliased_partitions(
        self, new_dir, mocker, enable_partitions_feature
    ):
        aliased_partitions = ["alpha", "beta"]
        mock_step_contents = StepContents(partitions=aliased_partitions)
        mock_step_contents.partitions_contents["alpha"] = StepPartitionContents(
            files={Path("file_a")},
            dirs={Path("dir_a")},
        )
        mock_step_contents.partitions_contents["beta"] = StepPartitionContents(
            files={Path("file_b")},
            dirs={Path("dir_b")},
        )
        dirs = ProjectDirs(partitions=aliased_partitions)
        project_info = ProjectInfo(
            project_dirs=dirs,
            application_name="test",
            cache_dir=new_dir,
            strict_mode=False,
            partitions=aliased_partitions,
        )
        p1 = Part(
            "p1",
            {"plugin": "nil", "override-prime": "craftctl default"},
            partitions=aliased_partitions,
        )
        part_info = PartInfo(project_info, p1)
        step_info = StepInfo(part_info, step=Step.PRIME)
        ovmgr = OverlayManager(
            project_info=project_info,
            part_list=[p1],
            base_layer_dir=None,
            cache_level=0,
        )
        handler = PartHandler(
            p1, part_info=part_info, part_list=[p1], overlay_manager=ovmgr
        )
        mocker.patch(
            "craft_parts.executor.step_handler.StepHandler.run_scriptlet",
            return_value=mock_step_contents,
        )

        state = handler._run_prime(step_info, stdout=None, stderr=None)
        assert state.partition == "alpha"
        assert state.files == {Path("file_a")}
        assert state.directories == {Path("dir_a")}
        assert state.partitions_contents["beta"] == MigrationContents(
            files={Path("file_b")},
            directories={Path("dir_b")},
        )

    def test_override_without_craftctl_default_aliased_partitions(
        self, new_dir, enable_partitions_feature
    ):
        """Override scriptlet that never calls craftctl default gives empty state and no crash with aliased partitions."""
        aliased_partitions = ["alpha", "beta"]
        dirs = ProjectDirs(partitions=aliased_partitions)
        project_info = ProjectInfo(
            project_dirs=dirs,
            application_name="test",
            cache_dir=new_dir,
            strict_mode=False,
            partitions=aliased_partitions,
        )
        p1 = Part(
            "p1",
            {
                "plugin": "nil",
                "override-stage": "echo 'custom stage'",
                "override-prime": "echo 'custom prime'",
            },
            partitions=aliased_partitions,
        )
        part_info = PartInfo(project_info, p1)
        ovmgr = OverlayManager(
            project_info=project_info,
            part_list=[p1],
            base_layer_dir=None,
            cache_level=0,
        )
        handler = PartHandler(
            p1, part_info=part_info, part_list=[p1], overlay_manager=ovmgr
        )

        stage_step_info = StepInfo(part_info, step=Step.STAGE)
        stage_state = handler._run_stage(stage_step_info, stdout=None, stderr=None)
        assert isinstance(stage_state, states.StageState)
        assert stage_state.partition == "alpha"
        assert stage_state.files == set()
        assert stage_state.directories == set()
        assert stage_state.backstage_files == set()
        assert stage_state.backstage_directories == set()
        assert stage_state.partitions_contents["beta"].files == set()

        prime_step_info = StepInfo(part_info, step=Step.PRIME)
        prime_state = handler._run_prime(prime_step_info, stdout=None, stderr=None)
        assert isinstance(prime_state, states.PrimeState)
        assert prime_state.partition == "alpha"
        assert prime_state.files == set()
        assert prime_state.directories == set()
        assert prime_state.partitions_contents["beta"].files == set()
