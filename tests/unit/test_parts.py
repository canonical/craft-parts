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

import logging
import re
import sys
import warnings
from contextlib import nullcontext
from copy import deepcopy
from functools import partial
from pathlib import Path

import pydantic
import pytest
from craft_parts import errors, packages, parts
from craft_parts.dirs import ProjectDirs
from craft_parts.parts import Part, PartSpec
from craft_parts.steps import Step

# pylint: disable=too-many-public-methods


class TestPartSpecs:
    """Test part specification creation."""

    def test_marshal_unmarshal(self, partitions):
        data = {
            "plugin": "nil",
            "source": "http://example.com/hello-2.3.tar.gz",
            "source-checksum": "md5/d9210476aac5f367b14e513bdefdee08",
            "source-channel": None,
            "source-branch": "release",
            "source-commit": "2514f9533ec9b45d07883e10a561b248497a8e3c",
            "source-depth": 3,
            "source-subdir": "src",
            "source-submodules": ["submodule_1", "dir/submodule_2"],
            "source-tag": "v2.3",
            "source-type": "tar",
            "disable-parallel": True,
            "after": ["bar"],
            "stage-snaps": ["stage-snap1", "stage-snap2"],
            "stage-packages": ["stage-pkg1", "stage-pkg2"],
            "stage-slices": [],
            "build-snaps": ["build-snap1", "build-snap2"],
            "build-packages": ["build-pkg1", "build-pkg2"],
            "build-slices": [],
            "build-environment": [{"ENV1": "on"}, {"ENV2": "off"}],
            "build-attributes": ["attr1", "attr2"],
            "organize": {"src1": "dest1", "src2": "dest2"},
            "stage": ["-usr/docs"],
            "prime": ["*"],
            "override-pull": "override-pull",
            "override-build": "override-build",
            "override-stage": "override-stage",
            "override-prime": "override-prime",
            "permissions": [
                {"path": "etc/*", "owner": 1111, "group": 1111, "mode": "755"}
            ],
        }

        data_copy = deepcopy(data)

        # Overlay defaults
        data_copy["overlay"] = ["*"]
        data_copy["overlay-packages"] = []
        data_copy["overlay-recommended-packages"] = []
        data_copy["overlay-script"] = None
        data_copy["override-overlay"] = None
        spec = PartSpec.unmarshal(data)
        assert spec.marshal() == data_copy

    @pytest.mark.parametrize(
        ("stage_packages", "stage_packages_slice_support", "expectation"),
        [
            pytest.param(["pkg1"], True, nullcontext(), id="debs-only-supported"),
            pytest.param(["pkg1"], False, nullcontext(), id="debs-only-unsupported"),
            pytest.param(["pkg1_bin"], True, nullcontext(), id="slice-only-supported"),
            pytest.param(
                ["pkg1_bin"],
                False,
                pytest.raises(
                    pydantic.ValidationError,
                    match=re.escape(
                        "Chisel slices cannot be declared in 'stage-packages'. "
                        "Use the 'stage-slices' key instead."
                    ),
                ),
                id="slice-only-unsupported",
            ),
            pytest.param(
                ["pkg1", "pkg2_bin"],
                True,
                pytest.raises(
                    pydantic.ValidationError,
                    match="cannot mix packages and slices in 'stage-packages'",
                ),
                id="packages-and-slices-supported",
            ),
            pytest.param(
                ["pkg1", "pkg2_bin"],
                False,
                pytest.raises(
                    pydantic.ValidationError,
                    match="cannot mix packages and slices in 'stage-packages'",
                ),
                id="packages-and-slices-unsupported",
            ),
        ],
    )
    @pytest.mark.usefixtures("is_deb_based")
    def test_unmarshal_stage_packages(
        self, stage_packages, stage_packages_slice_support, expectation
    ):
        with expectation:
            spec = PartSpec.unmarshal(
                {"stage-packages": stage_packages},
                stage_packages_slice_support=stage_packages_slice_support,
            )
            assert spec.stage_packages == stage_packages

    def test_unmarshal_stage_packages_non_deb_system(self, mocker):
        """Non-deb systems shouldn't validate Chisel slice syntax."""
        mocker.patch.object(
            packages.platform, "is_deb_based", autospec=True, return_value=False
        )
        stage_packages = ["pkg1", "pkg2_bin"]

        spec = PartSpec.unmarshal(
            {"stage-packages": stage_packages}, stage_packages_slice_support=False
        )
        assert spec.stage_packages == stage_packages

    @pytest.mark.parametrize(
        ("stage_slices", "stage_packages_slice_support", "expectation"),
        [
            pytest.param(
                ["ca-certificates_data", "bash_bins"],
                True,
                nullcontext(),
                id="valid-slices",
            ),
            pytest.param(
                ["pkg1_bin"],
                False,
                nullcontext(),
                id="valid-slice-unaffected-by-stage-packages-slice-support",
            ),
            pytest.param(
                ["ca-certificates_data", "bash"],
                True,
                pytest.raises(
                    pydantic.ValidationError,
                    match="invalid Chisel slice",
                ),
                id="invalid-slice",
            ),
        ],
    )
    @pytest.mark.usefixtures("is_deb_based")
    def test_unmarshal_stage_slices(
        self, stage_slices, stage_packages_slice_support, expectation
    ):
        data = {"stage-slices": stage_slices}

        with expectation:
            spec = PartSpec.unmarshal(
                data, stage_packages_slice_support=stage_packages_slice_support
            )
            assert spec.stage_slices == stage_slices

    @pytest.mark.parametrize(
        ("stage_packages", "stage_slices", "expectation"),
        [
            pytest.param([], [], nullcontext(), id="neither"),
            pytest.param(["pkg1"], [], nullcontext(), id="only-stage-packages"),
            pytest.param([], ["pkg1_bin"], nullcontext(), id="only-stage-slices"),
            pytest.param(
                ["pkg1"],
                ["pkg1_bin"],
                pytest.raises(
                    pydantic.ValidationError,
                    match="'stage-packages' and 'stage-slices' cannot be used together",
                ),
                id="both",
            ),
        ],
    )
    @pytest.mark.usefixtures("is_deb_based")
    def test_unmarshal_stage_packages_stage_slices(
        self, stage_packages, stage_slices, expectation
    ):
        """stage-packages and stage-slices are mutually exclusive."""
        data = {"stage-packages": stage_packages, "stage-slices": stage_slices}

        with expectation:
            PartSpec.unmarshal(data)

    @pytest.mark.parametrize(
        ("key", "value"),
        [
            ("overlay-packages", ["overlay-pkg1", "overlay-pkg2"]),
            ("overlay", ["etc/issue"]),
            ("overlay-script", "overlay-script"),
        ],
    )
    def test_overlay_data_with_overlay_feature_disabled(self, key, value):
        data = {"plugin": "nil", key: value}
        error = r"overlays not supported"
        with pytest.raises(pydantic.ValidationError, match=error):
            PartSpec.unmarshal(data)

    @pytest.mark.usefixtures("enable_build_slices")
    def test_marshal_unmarshal_build_slices(self, partitions):
        data = {
            "plugin": "nil",
            "build-slices": ["pkg1_slice1", "pkg2_slices2"],
        }

        data_copy = deepcopy(data)

        spec = PartSpec.unmarshal(data)
        assert spec.marshal()["build-slices"] == data_copy["build-slices"]


class TestPartPartitionUsage:
    """Test usage of partitions in parts."""

    def test_part_parenthesised_paths_deprecated(self, partitions, caplog):
        """Parenthesised paths are regular paths, but are deprecated."""
        part_data = {
            "organize": {"(src)/foo": "(foo)", "(build)/bar": "(overlay)/bar"},
            "stage": ["(bar)/test", "-(default)/x"],
            "prime": ["(baz)"],
        }

        Part("a", part_data, partitions=partitions)

        assert caplog.messages == [
            (
                "Part 'a' uses paths starting with a directory name in parentheses. "
                "These paths are deprecated and won't be supported in a future "
                "version: organize: '(src)/foo', organize: '(foo)', "
                "stage: '(bar)/test', stage: '-(default)/x', prime: '(baz)'"
            )
        ]

    def test_part_no_parenthesised_paths_no_warning(self, partitions, caplog):
        """Don't warn about paths without parenthesised names."""
        part_data = {
            "organize": {"foo": "bar(baz)", "(build)/qux": "quux"},
            "stage": ["foo/(bar)"],
        }

        Part("a", part_data, partitions=partitions)

        assert caplog.messages == []

    def test_part_partition_misuse_no_warning(self, partitions):
        """Don't warn about partition misuse if partitions aren't enabled."""
        part_data = {
            "organize": {"test": "default/foo"},
            "stage": ["default/foo"],
            "prime": ["default/foo"],
        }

        with warnings.catch_warnings():
            warnings.simplefilter("error", errors.PartitionUsageWarning)
            Part("a", part_data, partitions=partitions)


@pytest.mark.usefixtures("new_dir")
class TestPartSourceLocation:
    """Warn about sources outside the project directory."""

    @pytest.mark.parametrize(
        "source",
        [
            "..",
            "../../../",
            "../src",
            "src/../../x",
            "/opt/src",
            "/opt/src.tar.gz",
        ],
    )
    def test_source_outside_project(self, source, partitions, caplog):
        caplog.set_level(logging.WARNING, logger="craft_parts")
        Part("foo", {"plugin": "nil", "source": source}, partitions=partitions)

        expected = (
            f"Source {source!r} for part 'foo' is outside the project directory "
            "and may not exist when building in a managed environment."
        )
        assert [r.getMessage() for r in caplog.records] == [expected]

    @pytest.mark.parametrize(
        "source",
        [
            None,
            ".",
            "./src",
            "src",
            "sub/../src",
            "src.tar.gz",
            "https://example.com/src.tar.gz",
            "git://example.com/src.git",
            "git@github.com:org/src.git",
            "lp:src",
        ],
    )
    def test_source_inside_project(self, source, partitions, caplog):
        caplog.set_level(logging.WARNING, logger="craft_parts")
        part_data = {"plugin": "nil"}
        if source:
            part_data["source"] = source

        Part("foo", part_data, partitions=partitions)

        assert caplog.records == []

    @pytest.mark.parametrize("subdir", ["", "src"])
    def test_absolute_source_inside_project(self, subdir, partitions, caplog):
        caplog.set_level(logging.WARNING, logger="craft_parts")
        source = str(Path().resolve() / subdir)

        Part("foo", {"plugin": "nil", "source": source}, partitions=partitions)

        assert caplog.records == []

    def test_source_in_application_install(self, partitions, caplog):
        """Files shipped with the application, like extension sources, are fine."""
        caplog.set_level(logging.WARNING, logger="craft_parts")
        source = str(Path(sys.prefix, "share", "app", "extensions", "chain"))

        Part("foo", {"plugin": "nil", "source": source}, partitions=partitions)

        assert caplog.records == []

    @pytest.mark.parametrize("git_entry", ["dir", "file"])
    @pytest.mark.parametrize("source", ["..", "../..", "../../libs/common"])
    def test_source_inside_git_repository(
        self, source, git_entry, partitions, caplog, monkeypatch, tmp_path
    ):
        """Sources elsewhere in the project's git repository, as in a monorepo."""
        project_dir = tmp_path / "repo" / "apps" / "foo"
        project_dir.mkdir(parents=True)
        git_path = tmp_path / "repo" / ".git"
        if git_entry == "dir":
            git_path.mkdir()
        else:
            # worktrees and submodules have a .git file
            git_path.write_text("gitdir: /elsewhere/.git/worktrees/repo\n")
        monkeypatch.chdir(project_dir)
        caplog.set_level(logging.WARNING, logger="craft_parts")

        Part("foo", {"plugin": "nil", "source": source}, partitions=partitions)

        assert caplog.records == []

    def test_source_outside_git_repository(
        self, partitions, caplog, monkeypatch, tmp_path
    ):
        """A source that leaves the project's git repository still warns."""
        project_dir = tmp_path / "repo" / "foo"
        project_dir.mkdir(parents=True)
        (tmp_path / "repo" / ".git").mkdir()
        monkeypatch.chdir(project_dir)
        caplog.set_level(logging.WARNING, logger="craft_parts")

        Part("foo", {"plugin": "nil", "source": "../../other"}, partitions=partitions)

        expected = (
            "Source '../../other' for part 'foo' is outside the project directory "
            "and may not exist when building in a managed environment."
        )
        assert [r.getMessage() for r in caplog.records] == [expected]

    @pytest.mark.parametrize(
        ("prefix", "source", "warns"),
        [
            ("/snap/snapcraft/current", "/snap/snapcraft/current/share/x", False),
            ("/snap/snapcraft/current", "/snap/snapcraft/current/lib/x", True),
            ("/snap/snapcraft/current", "/snap/snapcraft/current", True),
            ("/snap/snapcraft/current", "/snap/snapcraft/current/share/../../o", True),
            ("/snap/snapcraft/current", "/snap/snapcraft/currently/share/x", True),
            ("/snap/snapcraft/current", "/snap/other/current/share/x", True),
            ("/usr", "/usr/share/snapcraft/extensions/x", False),
            ("/usr", "/usr/src/linux", True),
            ("/usr", "/usr/local/src/x", True),
        ],
    )
    def test_source_application_prefix(
        self, prefix, source, warns, partitions, caplog, monkeypatch
    ):
        """Only the application's data directory is skipped, not its whole prefix."""
        monkeypatch.setattr(sys, "prefix", prefix)
        caplog.set_level(logging.WARNING, logger="craft_parts")

        Part("foo", {"plugin": "nil", "source": source}, partitions=partitions)

        assert bool(caplog.records) == warns


class TestPartData:
    """Test basic part creation and representation."""

    def test_part_dirs(self, new_dir, partitions):
        p = Part("foo", {"plugin": "nil"}, partitions=partitions)
        assert f"{p!r}" == "Part('foo')"
        assert p.name == "foo"
        assert p.parts_dir == new_dir / "parts"
        assert p.part_src_dir == new_dir / "parts/foo/src"
        assert p.part_src_subdir == new_dir / "parts/foo/src"
        assert p.part_build_dir == new_dir / "parts/foo/build"
        assert p.part_build_subdir == new_dir / "parts/foo/build"
        assert p.part_install_dir == new_dir / "parts/foo/install"
        assert p.part_state_dir == new_dir / "parts/foo/state"
        assert p.part_packages_dir == new_dir / "parts/foo/stage_packages"
        assert p.part_snaps_dir == new_dir / "parts/foo/stage_snaps"
        assert p.part_run_dir == new_dir / "parts/foo/run"
        assert p.part_layer_dir == new_dir / "parts/foo/layer"
        assert p.part_cache_dir == new_dir / "parts/foo/cache"
        assert p.backstage_dir == new_dir / "backstage"
        assert p.stage_dir == new_dir / "stage"
        assert p.prime_dir == new_dir / "prime"

    def test_part_work_dir(self, new_dir, partitions):
        p = Part(
            "foo",
            {},
            partitions=partitions,
            project_dirs=ProjectDirs(work_dir="foobar", partitions=partitions),
        )
        assert p.parts_dir == new_dir / "foobar/parts"
        assert p.part_src_dir == new_dir / "foobar/parts/foo/src"
        assert p.part_src_subdir == new_dir / "foobar/parts/foo/src"
        assert p.part_build_dir == new_dir / "foobar/parts/foo/build"
        assert p.part_build_subdir == new_dir / "foobar/parts/foo/build"
        assert p.part_install_dir == new_dir / "foobar/parts/foo/install"
        assert p.part_state_dir == new_dir / "foobar/parts/foo/state"
        assert p.part_packages_dir == new_dir / "foobar/parts/foo/stage_packages"
        assert p.part_snaps_dir == new_dir / "foobar/parts/foo/stage_snaps"
        assert p.part_run_dir == new_dir / "foobar/parts/foo/run"
        assert p.part_layer_dir == new_dir / "foobar/parts/foo/layer"
        assert p.backstage_dir == new_dir / "foobar/backstage"
        assert p.stage_dir == new_dir / "foobar/stage"
        assert p.prime_dir == new_dir / "foobar/prime"

    def test_part_subdirs_default(self, new_dir, partitions):
        """Verify subdirectories for a part with no plugin."""
        p = Part("foo", {"source-subdir": "foobar"}, partitions=partitions)
        assert p.part_src_dir == new_dir / "parts/foo/src"
        assert p.part_src_subdir == new_dir / "parts/foo/src/foobar"
        assert p.part_build_dir == new_dir / "parts/foo/build"
        assert p.part_build_subdir == new_dir / "parts/foo/build"

    def test_part_subdirs_out_of_source_and_source_subdir(self, new_dir, partitions):
        """
        Verify subdirectories for a plugin that supports out-of-source builds
        and has a source subdirectory defined.
        """
        p = Part(
            "foo", {"plugin": "cmake", "source-subdir": "foobar"}, partitions=partitions
        )
        assert p.part_src_dir == new_dir / "parts/foo/src"
        assert p.part_src_subdir == new_dir / "parts/foo/src/foobar"
        assert p.part_build_dir == new_dir / "parts/foo/build"
        assert p.part_build_subdir == new_dir / "parts/foo/build"

    def test_part_subdirs_out_of_source(self, new_dir, partitions):
        """
        Verify subdirectories for a plugin that supports out-of-source builds
        and no source subdirectory defined.
        """
        p = Part("foo", {"plugin": "cmake"}, partitions=partitions)
        assert p.part_src_dir == new_dir / "parts/foo/src"
        assert p.part_src_subdir == new_dir / "parts/foo/src"
        assert p.part_build_dir == new_dir / "parts/foo/build"
        assert p.part_build_subdir == new_dir / "parts/foo/build"

    def test_part_subdirs_source_subdir(self, new_dir, partitions):
        """
        Verify subdirectories for a plugin that does not support out-of-source builds
        and has a source subdirectory defined.
        """
        p = Part(
            "foo", {"plugin": "dump", "source-subdir": "foobar"}, partitions=partitions
        )
        assert p.part_src_dir == new_dir / "parts/foo/src"
        assert p.part_src_subdir == new_dir / "parts/foo/src/foobar"
        assert p.part_build_dir == new_dir / "parts/foo/build"
        assert p.part_build_subdir == new_dir / "parts/foo/build/foobar"

    def test_part_source(self, partitions):
        p = Part("foo", {}, partitions=partitions)
        assert p.spec.source is None

        p = Part("foo", {"source": "foobar"}, partitions=partitions)
        assert p.spec.source == "foobar"

    def test_part_stage_files(self, partitions):
        p = Part("foo", {"stage": ["a", "b", "c"]}, partitions=partitions)
        assert p.spec.stage_files == ["a", "b", "c"]

    def test_part_prime_files(self, partitions):
        p = Part("foo", {"prime": ["a", "b", "c"]}, partitions=partitions)
        assert p.spec.prime_files == ["a", "b", "c"]

    def test_part_organize_files(self, partitions):
        p = Part("foo", {"organize": {"a": "b", "c": "d"}}, partitions=partitions)
        assert p.spec.organize_files == {"a": "b", "c": "d"}

    def test_part_dependencies(self, partitions):
        p = Part("foo", {"after": ["bar"]}, partitions=partitions)
        assert p.dependencies == ["bar"]

    def test_part_plugin(self, partitions):
        p = Part("foo", {"plugin": "nil"}, partitions=partitions)
        assert p.spec.plugin == "nil"

    def test_part_plugin_missing(self, partitions):
        p = Part("foo", {}, partitions=partitions)
        assert p.spec.plugin is None

    def test_part_build_environment(self, partitions):
        p = Part("foo", {"build-environment": [{"BAR": "bar"}]}, partitions=partitions)
        assert p.spec.build_environment == [{"BAR": "bar"}]

    @pytest.mark.parametrize(
        ("tc_spec", "tc_result"),
        [
            ({}, []),
            ({"stage-packages": []}, []),
            ({"stage-packages": ["foo", "bar"]}, ["foo", "bar"]),
        ],
    )
    def test_part_stage_packages(self, partitions, tc_spec, tc_result):
        p = Part("foo", tc_spec, partitions=partitions)
        assert p.spec.stage_packages == tc_result

    @pytest.mark.parametrize(
        ("tc_spec", "tc_result"),
        [
            ({}, []),
            ({"stage-snaps": []}, []),
            ({"stage-snaps": ["foo", "bar"]}, ["foo", "bar"]),
        ],
    )
    def test_part_stage_snaps(self, partitions, tc_spec, tc_result):
        p = Part("foo", tc_spec, partitions=partitions)
        assert p.spec.stage_snaps == tc_result

    @pytest.mark.parametrize(
        ("tc_spec", "tc_result"),
        [
            ({}, []),
            ({"build-packages": []}, []),
            ({"build-packages": ["foo", "bar"]}, ["foo", "bar"]),
        ],
    )
    def test_part_build_packages(self, partitions, tc_spec, tc_result):
        p = Part("foo", tc_spec, partitions=partitions)
        assert p.spec.build_packages == tc_result

    @pytest.mark.parametrize(
        ("tc_spec", "tc_result"),
        [
            ({}, []),
            ({"build-snaps": []}, []),
            ({"build-snaps": ["foo", "bar"]}, ["foo", "bar"]),
        ],
    )
    def test_part_build_snaps(self, partitions, tc_spec, tc_result):
        p = Part("foo", tc_spec, partitions=partitions)
        assert p.spec.build_snaps == tc_result

    @pytest.mark.parametrize(
        ("tc_step", "tc_content"),
        [
            (Step.PULL, "pull"),
            (Step.BUILD, "build"),
            (Step.STAGE, "stage"),
            (Step.PRIME, "prime"),
        ],
    )
    def test_part_get_scriptlet(self, partitions, tc_step, tc_content):
        p = Part(
            "foo",
            {
                "override-pull": "pull",
                "override-build": "build",
                "override-stage": "stage",
                "override-prime": "prime",
            },
            partitions=partitions,
        )
        assert p.spec.get_scriptlet(tc_step) == tc_content

    @pytest.mark.parametrize("step", list(Step))
    def test_part_get_scriptlet_none(self, partitions, step):
        p = Part("foo", {}, partitions=partitions)
        assert p.spec.get_scriptlet(step) is None

    def test_part_has_overlay(self, partitions):
        p = Part("foo", {}, partitions=partitions)
        assert p.has_overlay is False

    @pytest.mark.parametrize(
        ("organize", "result"),
        [
            ({}, False),
            ({"this": "that"}, False),
        ],
    )
    def test_part_organizes_to_overlay(self, partitions, organize, result):
        p = Part("foo", {"organize": organize}, partitions=partitions)
        assert p.organizes_to_overlay == result

    def test_part_install_dirs(self, new_dir):
        p = Part("foo", {"organize": {"foo": "bar"}})
        assert p.part_install_dirs == {
            "default": Path(new_dir / "parts/foo/install"),
        }

    @pytest.mark.parametrize(
        ("tc_spec", "tc_result"),
        [
            ({}, False),
            ({"stage-packages": ["base-files_base", "hello_bins"]}, True),
            ({"stage-packages": ["bash", "python3"]}, False),
            ({"stage-slices": ["base-files_base", "hello_bins"]}, True),
        ],
    )
    def test_part_has_slices(self, partitions, tc_spec, tc_result):
        p = Part("foo", tc_spec, partitions=partitions)
        assert p.spec.has_slices == tc_result

    @pytest.mark.parametrize(
        ("tc_spec", "tc_result"),
        [
            ({}, False),
            ({"build-snaps": ["hello", "chisel/latest/candidate"]}, True),
            ({"build-snaps": ["chisel"]}, True),
            ({"build-snaps": ["chiselhelper"]}, False),
            ({"build-snaps": ["hello"]}, False),
        ],
    )
    def test_part_has_chisel_as_build_snap(self, partitions, tc_spec, tc_result):
        p = Part("foo", tc_spec, partitions=partitions)
        assert p.spec.has_chisel_as_build_snap == tc_result

    @pytest.mark.parametrize(
        ("tc_spec", "tc_result"),
        [
            ({"build-snaps": ["chisel@latest/candidate"]}, True),
            ({"build-snaps": ["chisel@stable"]}, True),
            ({"build-snaps": ["chiselhelper@stable"]}, False),
        ],
    )
    def test_part_has_chisel_as_build_snap_new_separator(
        self, partitions, tc_spec, tc_result
    ):
        p = Part("foo", tc_spec, partitions=partitions)
        assert p.spec.has_chisel_as_build_snap == tc_result

    @pytest.mark.usefixtures("enable_build_slices")
    @pytest.mark.parametrize(
        ("spec", "expected"),
        [
            ({}, False),
            ({"build-slices": []}, False),
            ({"build-slices": ["bash_bins"]}, True),
        ],
    )
    def test_part_has_build_slices(self, partitions, spec, expected):
        p = Part("foo", spec, partitions=partitions)
        assert p.spec.has_build_slices == expected


class TestPartOrdering:
    """Test part ordering.

    Parts should be ordered primarily by dependencies, and then by
    part name.
    """

    def test_sort_parts(self, partitions):
        p1 = Part("foo", {}, partitions=partitions)
        p2 = Part("bar", {"after": ["baz"]}, partitions=partitions)
        p3 = Part("baz", {"after": ["foo"]}, partitions=partitions)

        x = parts.sort_parts([p1, p2, p3])
        assert x == [p1, p3, p2]

    def test_sort_parts_multiple(self, partitions):
        p1 = Part("foo", {"after": ["bar", "baz"]}, partitions=partitions)
        p2 = Part("bar", {"after": ["baz"]}, partitions=partitions)
        p3 = Part("baz", {}, partitions=partitions)

        x = parts.sort_parts([p1, p2, p3])
        assert x == [p3, p2, p1]

    def test_sort_parts_name(self, partitions):
        p1 = Part("baz", {"after": ["foo"]}, partitions=partitions)
        p2 = Part("bar", {"after": ["foo"]}, partitions=partitions)
        p3 = Part("foo", {}, partitions=partitions)

        x = parts.sort_parts([p1, p2, p3])
        assert x == [p3, p2, p1]

    def test_sort_parts_cycle(self, partitions):
        p1 = Part("foo", {}, partitions=partitions)
        p2 = Part("bar", {"after": ["baz"]}, partitions=partitions)
        p3 = Part("baz", {"after": ["bar"]}, partitions=partitions)

        with pytest.raises(errors.PartDependencyCycle):
            parts.sort_parts([p1, p2, p3])

    @pytest.mark.parametrize(
        ("parts_data", "expected_cycle"),
        [
            pytest.param(
                [
                    ("part-one", {"after": ["part-two"]}),
                    ("part-two", {"after": ["part-one"]}),
                ],
                "part-one -> part-two -> part-one",
                id="two_parts",
            ),
            pytest.param(
                [
                    ("part-a", {"after": ["part-b"]}),
                    ("part-b", {"after": ["part-c"]}),
                    ("part-c", {"after": ["part-a"]}),
                ],
                "part-a -> part-b -> part-c -> part-a",
                id="three_parts",
            ),
            pytest.param(
                [
                    ("part-w", {"after": ["part-x"]}),
                    ("part-x", {"after": ["part-y"]}),
                    ("part-y", {"after": ["part-z"]}),
                    ("part-z", {"after": ["part-w"]}),
                ],
                "part-w -> part-x -> part-y -> part-z -> part-w",
                id="four_parts",
            ),
            pytest.param(
                [
                    ("part-a", {"after": ["part-c"]}),
                    ("part-b", {"after": ["part-a"]}),
                    ("part-c", {"after": ["part-b"]}),
                ],
                "part-a -> part-c -> part-b -> part-a",
                id="non_alphabetical_chain",
            ),
        ],
    )
    def test_sort_parts_cycle_detailed(self, partitions, parts_data, expected_cycle):
        """Test circular dependency detection with various cycle configurations."""
        part_list = [
            Part(name, spec, partitions=partitions) for name, spec in parts_data
        ]

        expected = f"Part processing order: {expected_cycle}"
        with pytest.raises(errors.PartDependencyCycle, match=re.escape(expected)):
            parts.sort_parts(part_list)

    def test_sort_parts_cycle_with_independent_part(self, partitions):
        """Test that error message only shows parts in the cycle, not independent parts."""
        # Create a cycle between part-a, part-b, and part-c
        p1 = Part("part-a", {"after": ["part-b"]}, partitions=partitions)
        p2 = Part("part-b", {"after": ["part-c"]}, partitions=partitions)
        p3 = Part("part-c", {"after": ["part-a"]}, partitions=partitions)
        # Add an independent part that should not appear in the error
        p4 = Part("independent-part", {}, partitions=partitions)

        # The actual dependency chain: part-a -> part-b -> part-c -> part-a (showing the cycle)
        expected = "Part processing order: part-a -> part-b -> part-c -> part-a"
        with pytest.raises(errors.PartDependencyCycle, match=re.escape(expected)):
            parts.sort_parts([p1, p2, p3, p4])

    def test_sort_parts_cycle_self_dependency(self, partitions):
        """Test circular dependency where a part depends on itself."""
        p1 = Part("self-dep", {"after": ["self-dep"]}, partitions=partitions)

        expected = "Part processing order: self-dep -> self-dep"
        with pytest.raises(errors.PartDependencyCycle, match=re.escape(expected)):
            parts.sort_parts([p1])

    def test_sort_parts_empty_list(self, partitions):
        """Test that sorting an empty list returns an empty list."""
        result = parts.sort_parts([])
        assert result == []


class TestPartUnmarshal:
    """Verify data unmarshaling on part creation."""

    def test_part_valid_property(self, partitions):
        data = {"plugin": "nil"}
        Part("foo", data, partitions=partitions)
        assert data == {"plugin": "nil"}

    def test_part_unexpected_property(self, partitions):
        data = {"a": 2, "b": 3}
        with pytest.raises(errors.PartSpecificationError) as raised:
            Part("foo", data, partitions=partitions)
        assert raised.value.part_name == "foo"
        assert raised.value.message == (
            "- Extra inputs are not permitted in field 'a'\n"
            "- Extra inputs are not permitted in field 'b'"
        )

    def test_part_unmarshal_type_error(self, partitions):
        with pytest.raises(errors.PartSpecificationError) as raised:
            Part("foo", {"plugin": []}, partitions=partitions)
        assert raised.value.part_name == "foo"
        assert (
            raised.value.message == "- Input should be a valid string in field 'plugin'"
        )

    @pytest.mark.parametrize("fileset", ["stage", "prime"])
    def test_relative_path_validation(self, partitions, fileset):
        with pytest.raises(errors.PartSpecificationError) as raised:
            Part("foo", {fileset: ["bar", "/baz", ""]}, partitions=partitions)
        assert raised.value.part_name == "foo"
        assert raised.value.message == (
            "- Value error, '/baz' must be a relative path (cannot start with '/') "
            f"in field '{fileset}[1]'\n"
            f"- Value error, path cannot be empty in field '{fileset}[2]'"
        )


class TestPartHelpers:
    """Test part-related helper functions."""

    def test_part_by_name(self, partitions):
        p1 = Part("foo", {}, partitions=partitions)
        p2 = Part("bar", {}, partitions=partitions)
        p3 = Part("baz", {}, partitions=partitions)

        x = parts.part_by_name("bar", [p1, p2, p3])
        assert x == p2

        with pytest.raises(errors.InvalidPartName) as raised:
            parts.part_by_name("invalid", [p1, p2, p3])
        assert raised.value.part_name == "invalid"

    def test_part_list_by_name(self, partitions):
        p1 = Part("foo", {}, partitions=partitions)
        p2 = Part("bar", {}, partitions=partitions)
        p3 = Part("baz", {}, partitions=partitions)

        x = parts.part_list_by_name(["bar", "baz"], [p1, p2, p3])
        assert x == [p2, p3]

        x = parts.part_list_by_name(("bar", "baz"), [p1, p2, p3])
        assert x == [p2, p3]

        # If the list is empty or not defined, return all parts
        x = parts.part_list_by_name([], [p1, p2, p3])
        assert x == [p1, p2, p3]

        x = parts.part_list_by_name(None, [p1, p2, p3])
        assert x == [p1, p2, p3]

        with pytest.raises(errors.InvalidPartName) as raised:
            parts.part_list_by_name(["bar", "invalid"], [p1, p2, p3])
        assert raised.value.part_name == "invalid"

    def test_part_dependencies(self, partitions):
        p1 = Part("foo", {"after": ["bar", "baz"]}, partitions=partitions)
        p2 = Part("bar", {"after": ["qux"]}, partitions=partitions)
        p3 = Part("baz", {}, partitions=partitions)
        p4 = Part("qux", {}, partitions=partitions)

        x = parts.part_dependencies(p1, part_list=[p1, p2, p3, p4])
        assert x == {p2, p3}

        x = parts.part_dependencies(p1, part_list=[p1, p2, p3, p4], recursive=True)
        assert x == {p2, p3, p4}

    def test_has_overlay_visibility(self, partitions):
        p1 = Part("foo", {"after": ["bar", "baz"]}, partitions=partitions)
        p2 = Part("bar", {"after": ["qux"]}, partitions=partitions)
        p3 = Part("baz", {}, partitions=partitions)
        p4 = Part("qux", {}, partitions=partitions)
        p5 = Part("foobar", {"after": ["baz"]}, partitions=partitions)

        part_list = [p1, p2, p3, p4, p5]

        has_overlay_visibility = partial(
            parts.has_overlay_visibility, viewers=set(), part_list=part_list
        )

        assert has_overlay_visibility(p1) is False
        assert has_overlay_visibility(p2) is False
        assert has_overlay_visibility(p3) is False
        assert has_overlay_visibility(p4) is False
        assert has_overlay_visibility(p5) is False

    def test_get_parts_with_overlay(self, partitions):
        p1 = Part("foo", {}, partitions=partitions)
        p2 = Part("bar", {}, partitions=partitions)
        p3 = Part("baz", {}, partitions=partitions)
        p4 = Part("qux", {}, partitions=partitions)
        p5 = Part("quux", {}, partitions=partitions)

        p = parts.get_parts_with_overlay(part_list=[p1, p2, p3, p4, p5])
        assert p == []

    @pytest.mark.usefixtures("enable_build_slices")
    def test_get_build_slices(self, partitions):
        p1 = Part(
            "foo",
            {"plugin": "nil", "build-slices": ["base-files_base", "bash_bins"]},
            partitions=partitions,
        )
        p2 = Part(
            "bar",
            {"plugin": "nil", "build-slices": ["bash_bins", "hello_bins"]},
            partitions=partitions,
        )
        p3 = Part("baz", {"plugin": "nil"}, partitions=partitions)

        assert parts.get_build_slices(part_list=[p1, p2, p3]) == [
            "base-files_base",
            "bash_bins",
            "hello_bins",
        ]


class TestPartValidation:
    """Part validation considering plugin-specific attributes."""

    def test_part_validation_data_type(self, partitions):
        with pytest.raises(TypeError) as raised:
            parts.validate_part("invalid data")  # ty: ignore[invalid-argument-type]

        assert str(raised.value) == "value must be a dictionary"

    def test_part_validation_immutable(self, partitions):
        data = {
            "plugin": "make",
            "source": "foo",
            "make-parameters": ["-C bar"],
        }
        data_copy = deepcopy(data)

        parts.validate_part(data)

        assert data == data_copy

    def test_part_validation_extra(self, partitions):
        data = {
            "plugin": "make",
            "source": "foo",
            "make-parameters": ["-C bar"],
            "unexpected-extra": True,
        }

        error = r"unexpected-extra\s+Extra inputs are not permitted"
        with pytest.raises(pydantic.ValidationError, match=error):
            parts.validate_part(data)

    def test_part_validation_missing(self, partitions):
        data = {
            "plugin": "make",
            "make-parameters": ["-C bar"],
        }

        error = r"source\s+Field required"
        with pytest.raises(pydantic.ValidationError, match=error):
            parts.validate_part(data)

    def test_part_coerces_numbers(self, partitions):
        data = {"plugin": "nil", "build-environment": [{"CGO_ENABLED": 0}]}
        parts.validate_part(data)

    def test_part_validate_build_attributes(self, partitions):
        data = {"plugin": "nil", "build-attributes": ["self-contained"]}

        with pytest.raises(errors.UnsupportedBuildAttributesError):
            parts.validate_part(data)

    def test_part_validate_build_slices_feature(self, partitions):
        data = {"plugin": "nil", "build-slices": ["python3.12_standard"]}

        with pytest.raises(
            pydantic.ValidationError, match="The 'build-slices' key is not supported"
        ):
            parts.validate_part(data)

    @pytest.mark.usefixtures("enable_build_slices")
    def test_part_validate_build_slices_feature_enabled(self, partitions):
        data = {"plugin": "nil", "build-slices": ["python3.12_standard"]}

        # Should not raise an error when the feature is enabled
        parts.validate_part(data)

    @pytest.mark.usefixtures("enable_build_slices")
    @pytest.mark.parametrize("build_param", ["build-packages", "build-snaps"])
    def test_part_validate_build_slices_other_types(self, partitions, build_param):
        data = {
            "plugin": "nil",
            "build-slices": ["python3.12_standard"],
            build_param: ["package1"],
        }

        # Should raise an error from conflicting package types
        msg = "'build-slices' cannot be used with 'build-packages' or 'build-snaps'"
        with pytest.raises(pydantic.ValidationError, match=re.escape(msg)):
            parts.validate_part(data)
