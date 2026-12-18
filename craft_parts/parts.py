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

"""Definitions and helpers to handle parts."""

import logging
import os
import re
import sys
import textwrap
import urllib.parse
import warnings
from collections.abc import Iterable, Mapping, Sequence
from pathlib import Path
from types import MappingProxyType
from typing import Any, TypeVar

import pydantic
from pydantic import (
    BaseModel,
    ConfigDict,
    Field,
    ValidationError,
    field_validator,
    model_validator,
)
from typing_extensions import Self

from craft_parts import errors, plugins
from craft_parts.constraints import ChiselSliceStr, RelativePathStr
from craft_parts.dirs import ProjectDirs
from craft_parts.features import Features
from craft_parts.packages import platform
from craft_parts.permissions import Permissions
from craft_parts.plugins.properties import PluginProperties
from craft_parts.steps import Step
from craft_parts.utils.deb_utils import has_debs, has_slices
from craft_parts.utils.partition_utils import (
    BUILD_PARTITION,
    DEFAULT_PARTITION,
    ORGANIZE_PSEUDO_PARTITIONS,
    OVERLAY_PARTITION,
    get_partition_dir_map,
    normalize_partition_names,
)
from craft_parts.utils.path_utils import (
    get_partition_and_path,
    get_user_partition_and_path,
    is_parenthesised_path,
)

logger = logging.getLogger(__name__)

_T_validate = TypeVar("_T_validate")


class PartSpec(BaseModel):
    """The part specification data."""

    plugin: str | None = Field(
        default=None,
        description="The plugin to build the part with.",
        examples=["python", "dump"],
    )
    """The plugin to build the part with.

    During the build step, the plugin prepares the part's files with the build system
    of its language or framework.
    """

    source: str | None = Field(
        default=None,
        description="The location of the source files for the part.",
        examples=[".", "https://github.com/canonical/dqlite"],
    )
    """The location of the source files for the part.

    During the pull step, these files are placed in the part's build environment.

    Enter either an HTTP/HTTPS URL or the path to the local project directory.
    """

    source_checksum: str = Field(
        default="",
        description="The checksum of the downloaded source, to ensure integrity.",
        examples=[
            "sha256/1451d01ee3a21100340aed867d0b799f46f0b1749680028d38c3f5d0128fb8a7"
        ],
    )
    """The checksum of the downloaded source, to ensure integrity.

    During the pull step, the part compares the checksum against that of the downloaded
    files.

    Checksums can be generated with any of the hashing algorithms supported by Python's
    `hashlib
    <https://docs.python.org/3/library/hashlib.html#hashlib.algorithms_available>`_.
    """

    source_channel: str | None = None

    source_branch: str = Field(
        default="",
        description="The target branch for Git sources.",
        examples=["main", "hotfix/2.10"],
    )
    """If the source is a Git repository, this key specifies the target branch.

    During the pull step, the part fetches the repository from the earliest
    available commit up to the tip of this branch.

    The commit history can be truncated by specifying a ``source-depth``.

    This key is mutually incompatible with ``source-commit`` and ``source-tag``.
    """

    source_commit: str = Field(
        default="",
        description="The target commit for Git sources.",
        examples=["36086af03fc4941a8ac219648ce77401743f3ae0"],
    )
    """If the source is a Git repository, this key specifies the target commit.
    Both short and long SHA hashes are supported.

    During the pull step, the part fetches the repository from the earliest available
    commit up to this commit.

    The commit history can be truncated by specifying a ``source-depth``.

    This key is mutually incompatible with ``source-branch`` and ``source-tag``.
    """

    source_depth: int = Field(
        default=0,
        description="The commit depth to fetch for Git sources.",
        examples=["1"],
    )
    """If the source is a Git repository, this key specifies how far back in the
    commit history to fetch.

    During the pull step, the part fetches the repository from the specified commit
    up to the target commit, the target tag, or the tip of the target branch.

    If this value is non-zero and ``source-commit`` is set to a full-length commit hash,
    a shallow clone is pulled.

    Equivalent to the
    :literalref:`--depth<https://git-scm.com/docs/git-pull#Documentation/git-pull.txt---depthdepth>`
    parameter of ``git fetch``.

    If unset, the part fetches the full repository history up to the target commit, the
    target tag, or the tip of the target branch.
    """

    source_subdir: str = Field(
        default="",
        description="The subdirectory of the unpacked source where the build will occur.",
        examples=["src", "demo_nodes_cpp"],
    )
    """The subdirectory of the unpacked source where the build will occur.

    During the build step, build commands are restricted to the specified path.

    If unset, the build can access the entire file tree of the source.

    This key does not affect commands specified with ``override-build``.
    """

    source_submodules: list[str] | None = Field(
        default=None,
        description="The registered submodules to fetch from Git sources.",
        examples=["[third_party/googletest, third_party/jsoncpp]", "[libbpf]"],
    )
    """If the source is a Git repository, this key specifies the registered Git
    submodules that the project also needs.

    During the pull step, the part fetches these submodules.

    Equivalent to the
    :literalref:`--recurse-submodules<https://git-scm.com/docs/git-clone#Documentation/git-clone.txt---recurse-submodulespathspec>`
    parameter of ``git clone``.

    If unset, the part will fetch all of the repository's submodules.
    """

    source_tag: str = Field(
        default="",
        description="The target tag for Git sources.",
        examples=["1.0.1"],
    )
    """If the source is a Git repository, this key specifies the target tag.

    During the pull step, the part fetches the repository from the earliest available
    commit up to the commit with this tag.

    The commit history can be truncated by specifying a ``source-depth``.

    This key is mutually incompatible with ``source-branch`` and ``source-commit``.
    """

    source_type: str = Field(
        default="",
        description="The format of the part's source.",
        examples=["git", "local"],
    )
    """The format of the part's source.

    During the pull step, the part expects the source to behave like the specified
    format.

    If unset, the part attempts to auto-detect the format.

    Supported formats include container types like ``.tar`` files and Debian packages,
    version-controlled directories like Git repositories, and local files.

    **Values**

    .. list-table::
        :header-rows: 1

        * - Value
          - Description
        * - ``7z``
          - 7zip file
        * - ``deb``
          - Debian package
        * - ``git``
          - Git repository
        * - ``rpm``
          - Red Hat package
        * - ``snap``
          - Snap container format
        * - ``tar``
          - Tarball archive
        * - ``zip``
          - ZIP file
        * - ``local``
          - Local directory or file in the project directory
        * - ``file``
          - A "plain" file retrieved from the internet

    """

    disable_parallel: bool = Field(
        default=False,
        description="Whether to disable CPU multithreading during the build step.",
        examples=["true"],
    )
    """Whether to disable CPU multithreading during the build step.

    If unset, the build defaults to multithreading.
    """

    after: list[str] = Field(
        default=[],
        description="The parts to process before starting this part's build.",
        examples=["[build-deps, daemon]"],
    )
    """The parts to process before starting this part's build.

    During the build step, this part waits for all of the listed parts to reach the
    stage step before it begins building.

    The purpose of this key is to stagger the part processing order so that
    interrelated parts can provide data to each other.

    When this key is set, the part queue follows modified rules during the lifecycle:

    * Parts are processed alphabetically by name.
    * When the build reaches a part that another depends on, the dependent part will
      only start its build and stage steps after the initial part finishes its stage
      step.
    * After the string of dependent parts completes their lifecycles, the queue
      continues to the next part in alphabetical order.

    """

    overlay_packages: list[str] = Field(
        default=[],
        description="The packages to install in the part's layer.",
        examples=["[ed]"],
    )
    """The packages to install in the part's layer.

    During the overlay step, these packages are installed into the part's layer
    using the base layer's package manager.
    """

    overlay_recommended_packages: list[str] = Field(
        default=[],
        description="The packages to install in the part's layer with recommended packages.",
        examples=["[ed]"],
    )
    """The packages to install in the part's layer, plus any `recommended packages
    <https://www.debian.org/doc/manuals/debian-faq/pkg-basics.en.html#depends>`__ they
    might have.

    During the overlay step, these packages and their recommended packages are
    installed into the part's layer using the base layer's package manager.
    """

    stage_snaps: list[str] = Field(
        default=[],
        description="The snaps to include in the stage environment.",
        examples=["[go@1.17/stable, chisel@latest/candidate, mir-kiosk-x11]"],
    )
    """During the stage step, these snaps are included in the stage environment.

    Entries can be in one of three formats:

    * ``<snap-name>``
    * ``<snap-name>@<track>/<risk>``
    * ``<snap-name>@<track>/<risk>/<branch>``

    If an entry specifies no track or risk, the channel is left unspecified
    and the snap's default channel is used.

    The ``/`` character may also be used to separate the snap name from the
    track, but this is deprecated in favor of the ``@`` character.
    """

    stage_packages: list[str] = Field(
        default=[],
        description="The packages or Chisel slices to include in the stage environment.",
        examples=["[curl, libxml2]"],
    )
    """During the stage step, these packages are included in the stage environment
    alongside the build artifacts.

    Chisel slices should be declared with the ``stage-slices`` key. Support for
    chisel slices in the ``stage-packages`` key is deprecated.

    This key is mutually incompatible with the ``stage-slices`` key.
    """

    stage_slices: list[ChiselSliceStr] = Field(
        default=[],
        description="The Chisel slices to include in the stage environment.",
        examples=["[ca-certificates_data, bash_bins]"],
    )
    """During the stage step, these Chisel slices are cut into the stage environment
    alongside the build artifacts.

    Each entry must be listed as ``<package-name>_<slice-name>``.

    This key is mutually incompatible with the ``stage-packages`` key.
    """

    build_snaps: list[str] = Field(
        default=[],
        description="The snaps to install in the build environment.",
        examples=["[go@latest/stable, node@stable]"],
    )
    """The snaps to install during the build step, before the build starts. The part
    makes them available in the build environment.

    Entries can be in one of three formats:

    * ``<snap-name>``
    * ``<snap-name>@<track>/<risk>``
    * ``<snap-name>@<track>/<risk>/<branch>``

    If an entry specifies no track or risk, the channel is left unspecified
    and the snap's default channel is used.

    The ``/`` character may also be used to separate the snap name from the
    track, but this is deprecated in favor of the ``@`` character.
    """

    build_packages: list[str] = Field(
        default=[],
        description="The packages to install in the build environment.",
        examples=["[git, libffi-dev, libssl-dev]"],
    )
    """The packages to install during the build step, before the build starts. The part
    installs them into the build environment using the host's native package manager.

    Build packages must be listed by their name on the host system.
    """

    build_slices: list[ChiselSliceStr] = Field(
        default=[],
        description="The Chisel slices to make available during the build.",
        examples=["[python3.12_standard, gcc-12_bins]"],
    )
    """The Chisel slices to make available during the build step.
    The slices from all parts are collected and cut into a single directory that
    becomes the system root of the build step. Since slices and Debian packages
    cannot be safely mixed in a single filesystem, ``build-slices`` is mutually
    exclusive with ``build-packages`` and ``build-snaps`` in the same part.
    """

    build_environment: list[dict[str, str]] = Field(
        default=[],
        description="The environment variables to define for the build step, as key-value pairs.",
        examples=['[{MESSAGE: "Hello world!"}, {NAME: "Craft Parts"}]'],
    )

    build_attributes: list[str] = Field(
        default=[],
        description="Identifiers that control specific behaviors during the build.",
        examples=["[enable-usrmerge]", "[disable-usrmerge]"],
    )
    """Special identifiers that change some features and behaviors during the build.

    **Values**

    .. list-table::
        :header-rows: 1

        * - Value
          - Description
        * - ``enable-usrmerge``
          - Fills the ``${CRAFT_PART_INSTALL}`` directory with a merged ``/usr``
            directory before running the part's build step.
        * - ``disable-usrmerge``
          - Prevents a merged ``/usr`` directory from being assembled for the build
            step. Available in lifecycles in which the directory would be merged by
            default.
    """

    organize_files: dict[str, str] = Field(
        default_factory=dict[str, str],
        alias="organize",
        description="A map of files from the part's install directory to their destinations in the stage directory.",
        examples=["{hello.py: bin/hello}"],
    )
    """A map of files from the part's install directory to their destinations in the
    stage directory.

    Each pair of source and destination paths is represented as a nested key of the form
    ``<source-path>: <destination-path>``.

    At the end of the build step, the files at the source paths are copied to
    their destination paths in the stage directory.

    A source directory can't be organized into a path inside itself, because
    the source directory is removed after it is copied, which would also remove
    the destination. To move the contents of a directory into a subdirectory of
    itself, use a wildcard in the source path so that each match is nested in
    the destination. For example, use ``app/*: app/app/`` instead of
    ``app: app/app/``. If ``app/app`` already exists, that glob behavior merges
    matching entries into ``app/app``. It does not nest them again.
    """

    overlay_files: list[str] = Field(
        default_factory=lambda: ["*"],
        alias="overlay",
        description="The files to copy from the part's layer to the stage directory.",
        examples=["[bin, usr/bin]", "[-etc/cloud/cloud.cfg.d/90_dpkg.cfg]"],
    )
    """The files to copy from the part's layer to the stage directory.

    During the overlay step, files listed under this key are kept in the
    part's layer unless prefixed with ``-``, which removes them. Any
    files left in the part's layer are copied to the stage directory during
    the stage step.

    This operation only applies to files that are present in the part's layer
    -- files in lower layers aren't affected. If a file is removed and a lower
    layer contains a file with the same path, the latter will be copied to
    the stage directory.

    Paths support wildcards (``*``) and must be relative to the working
    directory where they will be used.
    """

    stage_files: list[RelativePathStr] = Field(
        default_factory=lambda: ["*"],
        alias="stage",
        description="The files to copy from the build directory to the stage directory.",
        examples=["[usr/bin/*, usr/share]", "[-usr, zfsutils-linux]"],
    )
    """During the stage step, any specified files are copied from the build directory to
    the stage directory.

    Paths support wildcards (``*``) and must be relative to the working directory where
    they will be used.
    """

    prime_files: list[RelativePathStr] = Field(
        default_factory=lambda: ["*"],
        alias="prime",
        description="",
        examples=["[usr/lib/*/qt6/plugins/tls/*, -usr/share/thumbnailers]"],
    )
    """During the prime step, any specified files are copied from the stage directory
    to the final payload.

    Paths support wildcards (``*``) and must be relative to the working directory where
    they will be used.
    """

    override_pull: str | None = Field(
        default=None,
        description="The commands to run instead of the default behavior of the pull step.",
        examples=[
            textwrap.dedent(
                """\
                |
                  craftctl default
                  rm $CRAFT_PART_SRC/pyproject.toml"""
            )
        ],
    )
    """The commands to run instead of the default behavior of the pull step.

    The standard pull step actions can be performed by calling ``craftctl default``.
    """

    overlay_script: str | None = Field(
        default=None,
        description="The commands to run after the part's overlay packages are installed.",
        examples=[
            textwrap.dedent(
                """\
                |
                  rm -f ${CRAFT_OVERLAY}/usr/bin/vi ${CRAFT_OVERLAY}/usr/bin/vim*
                  rm -f ${CRAFT_OVERLAY}/usr/bin/emacs*
                  rm -f ${CRAFT_OVERLAY}/bin/nano"""
            )
        ],
    )
    """The commands to run after the part's overlay packages are installed.

    If unset, the part's layer will only contain the packages specified
    in ``overlay-packages``.

    This key is mutually incompatible with ``override-overlay``.
    """

    override_overlay: str | None = Field(
        default=None,
        description="Shell script to run inside the overlay chroot after mounting.",
        examples=["echo 'hello from chroot' > /root/test.txt"],
    )
    """A shell script that runs inside the part's overlay chroot.

    This is executed inside the overlay mount namespace using a chroot.

    This key is mutually incompatible with ``overlay-script``.
    """

    override_build: str | None = Field(
        default=None,
        description="The commands to run instead of the default behavior of the build step.",
        examples=[
            textwrap.dedent(
                """\
                |
                  cd cmd/webhook
                  mkdir $CRAFT_PART_INSTALL/ko-app
                  go build -o $CRAFT_PART_INSTALL/ko-app/webhook -a ."""
            ),
        ],
    )
    """The commands to run instead of the default behavior of the build step.

    The standard build step actions can be performed by calling ``craftctl default``.

    Excluding ``craftctl default``, these commands don't respect the ``source-subdir``
    value and are executed on the source's root directory.
    """

    override_stage: str | None = Field(
        default=None,
        description="The commands to run instead of the default behavior of the stage step.",
        examples=[
            textwrap.dedent(
                '''\
                |
                  craftctl default
                  chown -R 499 "${CRAFT_PART_INSTALL}/entrypoint.sh"'''
            )
        ],
    )
    """The commands to run instead of the default behavior of the stage step.

    The standard stage step actions can be performed by calling ``craftctl default``.
    """

    override_prime: str | None = Field(
        default=None,
        description="The commands to run instead of the default behavior of the prime step.",
        examples=[
            textwrap.dedent(
                """\
                |
                  craftctl default
                  mkdir -p $CRAFT_PRIME/var/lib/mysql
                  mkdir -p $CRAFT_PRIME/var/lib/mysqld"""
            )
        ],
    )
    """The commands to run instead of the default behavior of the prime step.

    The standard prime step actions can be performed by calling ``craftctl default``.
    """

    permissions: list[Permissions] = Field(
        default=[],
        description="The ownership and permission settings for a set of files in the part's prime directory.",
        examples=[
            '[{owner: 2000, group: 2000}, {path: srv/indico/start-indico.sh, mode: "544"}, {path: etc/, mode: "755"}]'
        ],
    )
    """The ownership and permission settings for a set of files in the part's prime
    directory.

    The files at ``path`` will be assigned an ``owner`` and a ``group``, with the read,
    write, and execute permissions of each being determined by the value of ``mode``.
    """

    model_config = ConfigDict(
        validate_assignment=True,
        extra="forbid",
        frozen=True,
        alias_generator=lambda s: s.replace("_", "-"),
        coerce_numbers_to_str=True,
    )

    @field_validator(
        "overlay_packages",
        "overlay_recommended_packages",
        "overlay_files",
        "overlay_script",
        "override_overlay",
    )
    @classmethod
    def validate_overlay_feature(cls, item: _T_validate) -> _T_validate:
        """Check if overlay attributes specified when feature is disabled."""
        if not Features().enable_overlay:
            raise ValueError("overlays not supported")
        return item

    @model_validator(mode="after")
    def validate_overlay_mutually_exclusive(self) -> Self:
        """Check that override-overlay and overlay-script are not both defined."""
        if self.override_overlay is not None and self.overlay_script is not None:
            raise ValueError(
                "override-overlay and overlay-script cannot both be defined"
            )
        return self

    @field_validator("build_slices")
    @classmethod
    def validate_build_slices_feature(cls, item: _T_validate) -> _T_validate:
        """Check if build-slices is specified when the feature is disabled."""
        if item and not Features().enable_build_slices:
            raise ValueError("The 'build-slices' key is not supported")
        return item

    @model_validator(mode="after")
    def validate_build_slices_mutually_exclusive(self) -> Self:
        """Check that build-slices is not mixed with build-packages/build-snaps."""
        if self.build_slices and (self.build_packages or self.build_snaps):
            raise ValueError(
                "'build-slices' cannot be used with 'build-packages' or 'build-snaps'"
            )
        return self

    @model_validator(mode="after")
    def validate_stage_packages_stage_slices_mutually_exclusive(self) -> Self:
        """Check that stage-packages and stage-slices are not both defined."""
        if self.stage_packages and self.stage_slices:
            raise ValueError(
                "'stage-packages' and 'stage-slices' cannot be used together"
            )
        return self

    @model_validator(mode="before")
    @classmethod
    def validate_root(
        cls, values: dict[str, Any], info: pydantic.ValidationInfo
    ) -> dict[str, Any]:
        """Check if the part spec has a valid configuration of packages and slices."""
        if not platform.is_deb_based():
            # This check is only relevant in deb systems.
            return values

        stage_packages = values.get("stage-packages", [])

        if has_slices(stage_packages):
            if has_debs(stage_packages):
                raise ValueError("cannot mix packages and slices in 'stage-packages'")

            context: dict[str, Any] = info.context or {}
            if not context.get("stage_packages_slice_support", True):
                raise ValueError(
                    "Chisel slices cannot be declared in 'stage-packages'. "
                    "Use the 'stage-slices' key instead."
                )

        return values

    # pylint: enable=no-self-argument

    @classmethod
    def unmarshal(
        cls,
        data: dict[str, Any],
        *,
        stage_packages_slice_support: bool = True,
    ) -> "PartSpec":
        """Create and populate a new ``PartSpec`` object from dictionary data.

        The unmarshal method validates entries in the input dictionary, populating
        the corresponding fields in the data object.

        :param data: The dictionary data to unmarshal.
        :param stage_packages_slice_support: Whether Chisel slices may be
            declared in the `stage-packages` key.

        :return: The newly created object.

        :raise TypeError: If data is not a dictionary.
        """
        if not isinstance(data, dict):
            raise TypeError("part data is not a dictionary")

        return PartSpec.model_validate(
            data,
            context={"stage_packages_slice_support": stage_packages_slice_support},
        )

    def marshal(self) -> dict[str, Any]:
        """Create a dictionary containing the part specification data.

        :return: The newly created dictionary.

        """
        return self.model_dump(by_alias=True)

    def get_scriptlet(self, step: Step) -> str | None:
        """Return the scriptlet contents, if any, for the given step.

        :param step: the step corresponding to the scriptlet to be retrieved.

        :return: The scriptlet for the given step, if any.
        """
        if step == Step.PULL:
            return self.override_pull
        if step == Step.OVERLAY:
            return self.overlay_script or self.override_overlay
        if step == Step.BUILD:
            return self.override_build
        if step == Step.STAGE:
            return self.override_stage
        if step == Step.PRIME:
            return self.override_prime

        raise RuntimeError(f"cannot get scriptlet for invalid step {step!r}")

    @property
    def has_overlay(self) -> bool:
        """Return whether this spec declares overlay content."""
        return bool(
            self.overlay_packages
            or self.overlay_recommended_packages
            or self.override_overlay is not None
            or self.overlay_script is not None
            or self.overlay_files != ["*"]
            # Don't include organize to overlay in this verification.
        )

    @property
    def organizes_to_overlay(self) -> bool:
        """Return whether the part organizes file to the overlay."""
        if not Features().enable_overlay:
            return False
        for dest in self.organize_files.values():
            partition, _ = get_partition_and_path(Path(dest), DEFAULT_PARTITION)
            if partition == OVERLAY_PARTITION:
                return True
        return False

    @property
    def has_slices(self) -> bool:
        """Return whether the part contains chisel slices."""
        if self.stage_slices:
            return True

        if not self.stage_packages:
            return False

        return has_slices(self.stage_packages)

    @property
    def has_chisel_as_build_snap(self) -> bool:
        """Return whether the part has chisel as build snap."""
        if not self.build_snaps:
            return False
        for build_snap in self.build_snaps:
            normalized_snap = build_snap.strip()
            if "@" in normalized_snap:
                snap_name = normalized_snap.split("@", 1)[0]
            else:
                snap_name = normalized_snap.split("/", maxsplit=1)[0]
            if snap_name == "chisel":
                return True
        return False

    @property
    def has_build_slices(self) -> bool:
        """Return whether the part has build slices."""
        return bool(self.build_slices)


def _is_organize_pseudo_partition(path: str) -> bool:
    """Check whether an organize path starts with (build) or (overlay)."""
    partition, _ = get_user_partition_and_path(
        path, DEFAULT_PARTITION, special_partitions=ORGANIZE_PSEUDO_PARTITIONS
    )
    return partition in ORGANIZE_PSEUDO_PARTITIONS


def _get_build_partition_usage_error(fileset_name: str, partition: str) -> str | None:
    """Return an error message if the build pseudo-partition is misused."""
    if partition != BUILD_PARTITION:
        return None

    if fileset_name == "organize":
        return "    cannot organize files into the build directory"

    return f"    ({partition}) cannot be used in {fileset_name!r}"


def _get_missing_partition_inner_path_error(
    filepath: str, default_partition: str, *, require_inner_path: bool
) -> str | None:
    """Return an error message if a partition filepath is missing its inner path."""
    if not require_inner_path:
        return None

    _, inner_path = get_partition_and_path(filepath, default_partition)
    if inner_path:
        return None

    return f"    no path specified after partition in {filepath!r}"


def _get_git_root(path: Path) -> Path | None:
    """Return the root of the git repository that contains ``path``, if any."""
    for directory in (path, *path.parents):
        # .git is a file in worktrees and submodules
        if (directory / ".git").exists():
            return directory
    return None


# pylint: disable=too-many-public-methods


class Part:
    """Each of the components used in the project specification.

    During the craft-parts lifecycle each part is processed through
    different steps in order to obtain its final artifacts. The Part
    class holds the part specification data and additional configuration
    information used during step processing.

    :param name: The part name.
    :param data: A dictionary containing the part properties.
    :param partitions: A Sequence of partition names if partitions are enabled, or None
    :param project_dirs: The project work directories.
    :param plugin_properties: An optional PluginProperties object for this plugin.
    :param stage_packages_slice_support: Whether Chisel slices may be
        declared in the `stage-packages` key.

    :raise PartSpecificationError: If part validation fails.
    """

    def __init__(
        self,
        name: str,
        data: dict[str, Any],
        *,
        project_dirs: ProjectDirs | None = None,
        plugin_properties: "PluginProperties | None" = None,
        partitions: Sequence[str] | None = None,
        stage_packages_slice_support: bool = True,
    ) -> None:
        self._partitions = normalize_partition_names(partitions)
        if not isinstance(data, dict):
            raise errors.PartSpecificationError(
                part_name=name, message="part data is not a dictionary"
            )

        if not project_dirs:
            project_dirs = ProjectDirs(partitions=partitions)

        if not plugin_properties:
            try:
                plugin_properties = PluginProperties.unmarshal(data)
            except ValidationError as err:
                raise errors.PartSpecificationError.from_validation_error(
                    part_name=name, error_list=err.errors()
                ) from err

        plugin_name: str = data.get("plugin", "")

        self.name = name
        self.plugin_name = plugin_name
        self.plugin_properties = plugin_properties
        self.dirs = project_dirs
        self._part_dir = project_dirs.parts_dir / name
        self._part_dir = project_dirs.parts_dir / name

        try:
            self.spec = PartSpec.unmarshal(
                data, stage_packages_slice_support=stage_packages_slice_support
            )
        except ValidationError as err:
            raise errors.PartSpecificationError.from_validation_error(
                part_name=name, error_list=err.errors()
            ) from err

        self._check_partition_usage()
        self._check_overlay_script_plugin_conflict()
        self._check_source_location()

    def _check_source_location(self) -> None:
        """Warn if the part's source is a path outside the project directory.

        Such paths often work in destructive mode but not in a managed build,
        where only the project directory is available.
        """
        source = self.spec.source
        if not source or urllib.parse.urlparse(source).scheme:
            return
        # scp-like git sources, such as git@github.com:org/repo.git
        if re.match(r"^[\w.-]+@[\w.-]+:", source):
            return

        # absolute paths inside the project are fine, such as a source using
        # $CRAFT_PROJECT_DIR, which is expanded before the part is created
        project_dir = self.dirs.project_dir
        normalized = Path(os.path.normpath(project_dir / source))
        if normalized.is_relative_to(project_dir):
            return
        # data files shipped with the application, such as snapcraft's extension
        # sources, are also available in a managed environment
        if normalized.is_relative_to(Path(sys.prefix, "share")):
            return
        # monorepos point at other directories of the project's git repository, such
        # as `source: ../..`, and the whole repository is used for managed builds
        repo_root = _get_git_root(project_dir)
        if repo_root and normalized.is_relative_to(repo_root):
            return

        logger.warning(
            "Source %r for part %r is outside the project directory and may not "
            "exist when building in a managed environment.",
            source,
            self.name,
        )

    def _check_overlay_script_plugin_conflict(self) -> None:
        """Check that overlay-script is not used with a plugin that uses overlay."""
        if not self.plugin_name or not self.spec.overlay_script:
            return
        plugin_class = plugins.get_plugin_class(self.plugin_name)
        if plugin_class.uses_overlay:
            raise errors.PartSpecificationError(
                part_name=self.name,
                message=(
                    f"overlay-script cannot be used with plugin "
                    f"{self.plugin_name!r} because it participates in the overlay step"
                ),
            )

    def __repr__(self) -> str:
        return f"Part({self.name!r})"

    @property
    def parts_dir(self) -> Path:
        """Return the directory containing work files for each part."""
        return self.dirs.parts_dir

    @property
    def part_src_dir(self) -> Path:
        """Return the subdirectory containing the part source code."""
        return self._part_dir / "src"

    @property
    def part_src_subdir(self) -> Path:
        """Return the subdirectory in source containing the source subtree (if any)."""
        if self.spec.source_subdir:
            return self.part_src_dir / self.spec.source_subdir
        return self.part_src_dir

    @property
    def part_build_dir(self) -> Path:
        """Return the subdirectory containing the part build tree."""
        return self._part_dir / "build"

    @property
    def part_build_subdir(self) -> Path:
        """Return the subdirectory in build containing the source subtree (if any).

        Parts that have a source subdirectory and do not support out-of-source builds
        will have a build subdirectory.
        """
        if (
            self.plugin_name != ""
            and self.spec.source_subdir
            and not plugins.get_plugin_class(self.plugin_name).get_out_of_source_build()
        ):
            return self.part_build_dir / self.spec.source_subdir
        return self.part_build_dir

    @property
    def part_install_dir(self) -> Path:
        """Return the subdirectory to install the part build artifacts."""
        return self._part_dir / "install"

    @property
    def part_export_dir(self) -> Path:
        """Return the subdirectory to install internal part build artifacts."""
        return self._part_dir / "export"

    @property
    def part_install_dirs(self) -> Mapping[str, Path]:
        """Return a mapping of partition names to install directories.

        The default partition maps to the top-level install directory.
        """
        dir_map = get_partition_dir_map(
            base_dir=self.dirs.work_dir,
            partitions=self._partitions,
            suffix=f"parts/{self.name}/install",
        )
        if self.organizes_to_overlay:
            dir_map[OVERLAY_PARTITION] = self.dirs.overlay_mount_dir
        return MappingProxyType(dir_map)

    @property
    def part_state_dir(self) -> Path:
        """Return the subdirectory containing the part lifecycle state."""
        return self._part_dir / "state"

    @property
    def part_cache_dir(self) -> Path:
        """Return the subdirectory containing the part cache directory."""
        return self._part_dir / "cache"

    @property
    def part_packages_dir(self) -> Path:
        """Return the subdirectory containing the part stage packages directory."""
        return self._part_dir / "stage_packages"

    @property
    def part_snaps_dir(self) -> Path:
        """Return the subdirectory containing the part snap packages directory."""
        return self._part_dir / "stage_snaps"

    @property
    def part_run_dir(self) -> Path:
        """Return the subdirectory containing the part plugin scripts."""
        return self._part_dir / "run"

    @property
    def part_layer_dir(self) -> Path:
        """Return the subdirectory containing the part overlay files."""
        return self._part_dir / "layer"

    @property
    def part_layer_dirs(self) -> Mapping[str, Path]:
        """Return a mapping of partition names to layer directories.

        The default partition maps to the top-level layer directory.
        """
        return MappingProxyType(
            get_partition_dir_map(
                base_dir=self.dirs.work_dir,
                partitions=self._partitions,
                suffix=f"parts/{self.name}/layer",
            )
        )

    @property
    def overlay_dir(self) -> Path:
        """Return the overlay directory."""
        return self.dirs.overlay_dir

    @property
    def overlay_dirs(self) -> Mapping[str, Path]:
        """A mapping of partition name to partition overlay directory.

        The default partition maps to the top-level overlay directory.
        """
        return self.dirs.overlay_dirs

    @property
    def backstage_dir(self) -> Path:
        """Return the backstage area containing internal artifacts from all parts."""
        return self.dirs.backstage_dir

    @property
    def stage_dir(self) -> Path:
        """Return the staging area containing the installed files from all parts.

        If partitions are enabled, this is the stage directory for the default partition
        """
        return self.dirs.stage_dir

    @property
    def stage_dirs(self) -> Mapping[str, Path]:
        """A mapping of partition name to partition staging directory.

        The default partition maps to the top-level stage directory.
        """
        return self.dirs.stage_dirs

    @property
    def prime_dir(self) -> Path:
        """Return the primed tree containing the artifacts to deploy.

        If partitions are enabled, this is the prime directory for the default partition
        """
        return self.dirs.prime_dir

    @property
    def prime_dirs(self) -> Mapping[str, Path]:
        """A mapping of partition name to partition prime directory.

        The default partition maps to the top-level prime directory.
        """
        return self.dirs.prime_dirs

    @property
    def dependencies(self) -> list[str]:
        """Return the list of parts this part depends on."""
        if not self.spec.after:
            return []
        return self.spec.after

    @property
    def has_overlay(self) -> bool:
        """Return whether this part declares overlay content."""
        if self.spec.has_overlay:
            return True
        if self.plugin_name:
            plugin_class = plugins.get_plugin_class(self.plugin_name)
            if plugin_class.uses_overlay:
                return True
        return False

    @property
    def organizes_to_overlay(self) -> bool:
        """Return whether this part organizes files to overlay."""
        return self.spec.organizes_to_overlay

    @property
    def has_slices(self) -> bool:
        """Return whether this part has slices in its stage-packages."""
        return self.spec.has_slices

    @property
    def has_chisel_as_build_snap(self) -> bool:
        """Return whether this part has chisel in its build-snaps."""
        return self.spec.has_chisel_as_build_snap

    @property
    def has_build_slices(self) -> bool:
        """Return whether this part has build-slices."""
        return self.spec.has_build_slices

    @property
    def default_partition(self) -> str:
        """Get the "default" partition from a partition list."""
        return self._partitions[0]

    def _check_partition_usage(self) -> None:
        """Check if partitions are properly used in a part.

        :raises PartitionError: If partitions are not used properly in a fileset.
        :raises PartitionWarning: If a fileset entry is misusing a partition.
        """
        if not Features().enable_partitions:
            self._warn_parenthesised_paths()
            return

        error_list: list[str] = []
        warning_list: list[str] = []

        for fileset_name, fileset, require_inner_path in [
            # organize source entries do not use partitions and
            # organize destination entries do not require an inner path
            ("organize", self.spec.organize_files.values(), False),
            ("stage", self.spec.stage_files, True),
            ("prime", self.spec.prime_files, True),
        ]:
            partition_warnings, partition_errors = self._check_partitions_in_filepaths(
                fileset_name, fileset, require_inner_path=require_inner_path
            )
            warning_list.extend(partition_warnings)
            error_list.extend(partition_errors)

        if warning_list:
            warnings.warn(
                errors.PartitionUsageWarning(warning_list=warning_list), stacklevel=1
            )

        if error_list:
            raise errors.PartitionUsageError(
                error_list=error_list,
                partitions=self._partitions,
            )

    def _warn_parenthesised_paths(self) -> None:
        """Warn about paths that start with a parenthesised directory name.

        If partitions are not enabled, these are regular paths. Warn that they
        are deprecated, because parenthesised names are reserved for partitions.
        The (build) and (overlay) pseudo-partitions in organize are not paths.
        """
        organize_files = self.spec.organize_files
        deprecated = [
            f"{name}: {path!r}"
            for name, paths, special in [
                ("organize", list(organize_files), True),
                ("organize", list(organize_files.values()), True),
                ("stage", self.spec.stage_files, False),
                ("prime", self.spec.prime_files, False),
                ("overlay", self.spec.overlay_files, False),
            ]
            for path in paths
            if is_parenthesised_path(path)
            and not (special and _is_organize_pseudo_partition(path))
        ]

        if deprecated:
            logger.warning(
                "Part %r uses paths starting with a directory name in parentheses. "
                "These paths are deprecated and won't be supported in a future "
                "version: %s",
                self.name,
                ", ".join(deprecated),
            )

    def _check_partitions_in_filepaths(
        self, fileset_name: str, fileset: Iterable[str], *, require_inner_path: bool
    ) -> tuple[list[str], list[str]]:
        """Check if partitions are properly used in a fileset.

        If a filepath begins with a parentheses, then the text inside the parentheses
        must be a valid partition. This is an error.

        Some filesets must specify a path to avoid ambiguity. For example, the
        following is not allowed:
            stage:
              - (default)
              - (default)/
        Whereas the organize destination does not require an inner path:
            organize:
              - foo: (mypart)

        If a path begins with a partition name but is not encapsulated in parentheses,
        a warning is generated. This will not warn for misuses of namespaced partitions.

        :param fileset_name: The name of the fileset being checked.
        :param fileset: The list of filepaths to check.
        :param require_inner_path: True if entries in the fileset need an inner path.

        :returns: A tuple containing two lists:
            - A list of warnings of possible misuses of partitions in the fileset
            - A list of invalid uses of partitions in the fileset
        """
        error_list: list[str] = []
        warning_list: list[str] = []

        partition_pattern = re.compile("^-?\\((?P<partition>.*?)\\)")
        possible_partition_pattern = re.compile("^-?(?P<possible_partition>[a-z]+)/?")

        for filepath in fileset:
            match = re.match(partition_pattern, filepath)
            if match:
                partition = match.group("partition")
                if build_error := _get_build_partition_usage_error(
                    fileset_name, str(partition)
                ):
                    error_list.append(build_error)
                elif str(partition) == OVERLAY_PARTITION and Features().enable_overlay:
                    # If overlays are enabled we can organize to (overlay)
                    pass
                elif str(partition) not in self._partitions:
                    error_list.append(
                        f"    unknown partition {partition!r} in {filepath!r}"
                    )
            else:
                match = re.match(possible_partition_pattern, filepath)
                if match:
                    partition = match.group("possible_partition")
                    if partition in self._partitions:
                        warning_list.append(
                            f"    misused partition {partition!r} in {filepath!r}"
                        )

            if path_error := _get_missing_partition_inner_path_error(
                filepath, self.default_partition, require_inner_path=require_inner_path
            ):
                error_list.append(path_error)

        if error_list:
            error_list.insert(0, f"  parts.{self.name}.{fileset_name}")
        if warning_list:
            warning_list.insert(0, f"  parts.{self.name}.{fileset_name}")

        return warning_list, error_list


# pylint: enable=too-many-public-methods


def part_by_name(name: str, part_list: list[Part]) -> Part:
    """Obtain the part with the given name from the part list.

    :param name: The name of the part to return.
    :param part_list: The list of all known parts.

    :returns: The part with the given name.
    """
    for part in part_list:
        if part.name == name:
            return part

    raise errors.InvalidPartName(name)


def part_list_by_name(names: Sequence[str] | None, part_list: list[Part]) -> list[Part]:
    """Return a list of parts from part_list that are named in names.

    :param names: The list of part names. If the list is empty or not
        defined, return all parts from part_list.
    :param part_list: The list of all known parts.

    :returns: The list of parts corresponding to the given names.

    :raises InvalidPartName: if a part name is not defined.
    """
    if names:
        # check if all part names are valid
        valid_names = {p.name for p in part_list}
        for name in names:
            if name not in valid_names:
                raise errors.InvalidPartName(name)

        selected_parts = [p for p in part_list if p.name in names]
    else:
        selected_parts = part_list

    return selected_parts


def _find_dependency_cycle(parts: list[Part]) -> list[str] | None:
    """Find a cycle in the dependency graph.

    :param parts: The list of parts with circular dependencies.

    :returns: A list of part names showing the actual dependency chain in the cycle,
             including the first part repeated at the end to show it's a cycle.
             The list starts with the alphabetically first part in the cycle for
             consistency across runs. Returns None if no cycle is found.
    """
    # Build a dependency map for the remaining parts
    part_names = {p.name for p in parts}
    dep_map = {
        p.name: [dep for dep in p.dependencies if dep in part_names] for p in parts
    }

    # Find a cycle using DFS
    def find_cycle_from(
        start: str, visited: set[str], path: list[str]
    ) -> list[str] | None:
        if start in path:
            # Found a cycle, return the cycle portion
            cycle_start = path.index(start)
            return path[cycle_start:]

        if start in visited:
            return None

        visited.add(start)
        path.append(start)

        for dep in dep_map.get(start, []):
            cycle = find_cycle_from(dep, visited, path)
            if cycle:
                return cycle

        path.pop()
        return None

    # Try to find a cycle starting from each part
    for part in parts:
        cycle = find_cycle_from(part.name, set(), [])
        if cycle:
            # Normalize the cycle to start from the alphabetically first part
            # This ensures consistent ordering across runs
            min_part = min(cycle)
            min_index = cycle.index(min_part)
            normalized = cycle[min_index:] + cycle[:min_index]
            # Append the first part at the end to show it's a cycle
            return [*normalized, normalized[0]]

    # If no cycle found (shouldn't happen), log debug message and return None
    logger.debug("Unable to determine which parts are involved in the cycle.")
    return None


def sort_parts(part_list: list[Part]) -> list[Part]:
    """Perform an inefficient but easy to follow sorting of parts.

    :param part_list: The list of parts to sort.

    :returns: The sorted list of parts.

    :raises PartDependencyCycle: if there are circular dependencies.
    """
    sorted_parts: list[Part] = []

    # We want to process parts in a consistent order between runs. The
    # simplest way to do this is to sort them by name.
    all_parts = sorted(part_list, key=lambda part: part.name, reverse=True)

    # Change the implicit order so that parts that organize to them
    # are at the end of the list (because the order is reversed).
    organize_to_overlay_parts: list[Part] = []
    other_parts: list[Part] = []
    for part in all_parts:
        if part.organizes_to_overlay:
            organize_to_overlay_parts.append(part)
        else:
            other_parts.append(part)

    all_parts = [*other_parts, *organize_to_overlay_parts]

    # Process explicit ordering set using the "after" key.
    while all_parts:
        top_part = None

        for part in all_parts:
            mentioned = False
            for other in all_parts:
                if part.name in other.dependencies:
                    mentioned = True
                    break
            if not mentioned:
                top_part = part
                break
        if not top_part:
            # Found a circular dependency - identify the parts involved
            cycle = _find_dependency_cycle(all_parts)
            raise errors.PartDependencyCycle(part_names=cycle)

        sorted_parts = [top_part, *sorted_parts]
        all_parts.remove(top_part)

    return sorted_parts


def part_dependencies(
    part: Part, *, part_list: list[Part], recursive: bool = False
) -> set[Part]:
    """Return a set of all the parts upon which the named part depends.

    :param part: The dependent part.

    :returns: The set of parts the given part depends on.
    """
    dependency_names = set(part.dependencies)
    dependencies = {p for p in part_list if p.name in dependency_names}

    if recursive:
        # No need to worry about infinite recursion due to circular
        # dependencies since the YAML validation won't allow it.
        for dependency_name in dependency_names:
            dep = part_by_name(dependency_name, part_list=part_list)
            dependencies |= part_dependencies(
                dep, part_list=part_list, recursive=recursive
            )

    return dependencies


def has_overlay_visibility(
    part: Part, *, part_list: list[Part], viewers: set[Part] | None = None
) -> bool:
    """Check if a part can see the overlay filesystem.

    A part that declares overlay parameters and all parts depending on it
    are granted permission to see overlay filesystem.

    :param part: The part whose overlay visibility will be checked.
    :param viewers: Parts that are known to have overlay visibility.
    :param part_list: A list of all parts in the project.

    :return: Whether the part has overlay visibility.
    """
    if (viewers and part in viewers) or part.has_overlay:
        return True

    if not part.spec.after:
        return False

    deps = part_dependencies(part, part_list=part_list)
    for dep in deps:
        if has_overlay_visibility(dep, viewers=viewers, part_list=part_list):
            return True

    return False


def get_parts_with_overlay(*, part_list: list[Part]) -> list[Part]:
    """Obtain a list of parts that declare overlay parameters.

    :param part_list: A list of all parts in the project.

    :return: A list of parts with overlay parameters.
    """
    return [p for p in part_list if p.has_overlay or p.organizes_to_overlay]


def get_build_slices(*, part_list: list[Part]) -> list[str]:
    """Obtain the consolidated list of required build slices.

    Build slices are used in a shared root environment, so consolidate
    slices from all parts.

    :param part_list: A list of all parts in the project.

    :return: The sorted list of build slices required by the project.
    """
    return sorted(
        {build_slice for part in part_list for build_slice in part.spec.build_slices}
    )


def validate_part(data: dict[str, Any]) -> None:
    """Validate the given part data against common and plugin models.

    :param data: The part data to validate.
    """
    _get_part_spec(data)


def part_has_overlay(data: dict[str, Any]) -> bool:
    """Whether the part described by ``data`` employs the Overlay step.

    :param data: The part data to query for overlay use.
    """
    spec = _get_part_spec(data)

    return spec.has_overlay


def part_has_slices(data: dict[str, Any]) -> bool:
    """Whether the part described by ``data`` contains slices.

    :param data: The part data to query.
    """
    spec = _get_part_spec(data)

    return spec.has_slices


def part_has_chisel_as_build_snap(data: dict[str, Any]) -> bool:
    """Whether the part described by ``data`` has chisel in build-snaps.

    :param data: The part data to query.
    """
    spec = _get_part_spec(data)

    return spec.has_chisel_as_build_snap


def _get_part_spec(data: dict[str, Any]) -> PartSpec:
    if not isinstance(data, dict):
        raise TypeError("value must be a dictionary")

    # copy the original data, we'll modify it
    spec = data.copy()

    plugin_name = spec.get("plugin")
    if not plugin_name:
        raise ValueError("'plugin' not defined")

    plugin_class = plugins.get_plugin_class(plugin_name)

    # validate plugin properties
    plugin_class.properties_class.unmarshal(spec)

    # validate common part properties
    part_spec = plugins.validate_and_extract(spec, plugin_name=plugin_name)

    return PartSpec(**part_spec)
