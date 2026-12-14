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

"""Python plugin, source, callback, and OS services for Rust execution."""

# ruff: noqa: D102

from __future__ import annotations

import itertools
import logging
import os
import shutil
from collections.abc import Callable, Iterable, Iterator
from dataclasses import dataclass
from pathlib import Path
from typing import TYPE_CHECKING, Any

from craft_parts import (
    callbacks,
    errors,
    overlays,
    packages,
    plugins,
    snapshot,
    sources,
)
from craft_parts.executor import part_handler
from craft_parts.executor.environment import generate_step_environment
from craft_parts.infos import (
    PartInfo,
    ProjectInfo,
    ProjectOptions,
    ProjectVarInfo,
    StepInfo,
)
from craft_parts.overlays import (
    ChrootMount,
    LayerHash,
    LayerMount,
    OverlayManager,
    PackageCacheMount,
)
from craft_parts.overlays import chroot as chroot_runner
from craft_parts.packages.base import read_origin_stage_package
from craft_parts.parts import Part, sort_parts
from craft_parts.state_manager import states
from craft_parts.state_manager.state_manager import get_part_properties
from craft_parts.steps import Step
from craft_parts.utils import file_utils, os_utils

if TYPE_CHECKING:
    from craft_parts.actions import ActionProperties
    from craft_parts.executor.step_handler import StepContents
    from craft_parts.permissions import Permissions

logger = logging.getLogger(__name__)


class ExecutionPartSnapshot:
    """Plain-data execution projection of one part."""

    def __init__(self, part: Part) -> None:
        self.name = part.name
        self.properties = {
            **part.spec.marshal(),
            **part.plugin_properties.marshal(),
        }
        self.stage_files = list(part.spec.stage_files)
        self.part_src_subdir = part.part_src_subdir
        self.part_build_subdir = part.part_build_subdir
        self.partitions = list(part._partitions)  # noqa: SLF001
        self.default_partition = part.default_partition
        self.organize_files = dict(part.spec.organize_files)
        self.permissions = list(part.spec.permissions)
        self.has_overlay = part.has_overlay
        self.organizes_to_overlay = part.organizes_to_overlay
        self.plugin_name = part.plugin_name
        self.out_of_source_build = plugins.get_plugin_class(
            part.plugin_name or part.name
        ).get_out_of_source_build()


@dataclass
class _PartRecord:
    part: Part
    part_info: PartInfo
    plugin: Any
    source_handler: Any
    build_packages: list[str]
    build_snaps: list[str]
    properties: dict[str, Any]
    build_environment: Any


class LifecycleBackend:
    """Own live execution objects and service calls for one Rust session."""

    def __init__(  # noqa: PLR0913
        self,
        *,
        part_list: list[Part],
        project_info: ProjectInfo,
        extra_build_packages: list[str] | None = None,
        extra_build_snaps: list[str] | None = None,
        track_stage_packages: bool = False,
        ignore_patterns: list[str] | None = None,
        base_layer_dir: Path | None = None,
        base_layer_hash: LayerHash | None = None,
        use_host_sources: bool = False,
        build_environment: Iterable[str] | None = None,
    ) -> None:
        self._part_list = sort_parts(part_list)
        self._parts = {part.name: part for part in self._part_list}
        self._project_info = project_info
        self._extra_build_packages = extra_build_packages
        self._extra_build_snaps = extra_build_snaps
        self._track_stage_packages = track_stage_packages
        self._ignore_patterns = ignore_patterns
        self._base_layer_dir = base_layer_dir
        self._base_layer_hash = base_layer_hash
        self._use_host_sources = use_host_sources
        self._build_environment = build_environment
        self._records: dict[str, _PartRecord] = {}
        cache_level = 0
        organized = False
        for level, part in enumerate(self._part_list):
            if part.organizes_to_overlay:
                organized = True
            elif organized:
                cache_level = level
                break
        self._overlay_manager = OverlayManager(
            project_info=project_info,
            part_list=self._part_list,
            base_layer_dir=base_layer_dir,
            cache_level=cache_level,
            use_host_sources=use_host_sources,
        )

    @property
    def part_list(self) -> list[Part]:
        return self._part_list

    @property
    def project_info(self) -> ProjectInfo:
        return self._project_info

    def execution_parts(self) -> list[ExecutionPartSnapshot]:
        return [ExecutionPartSnapshot(part) for part in self._part_list]

    def part(self, part_name: str) -> Part:
        return self._parts[part_name]

    def ensure_part(self, part_name: str) -> None:
        if part_name in self._records:
            return
        part = self.part(part_name)
        part_info = PartInfo(self._project_info, part)
        plugin = plugins.get_plugin(
            part=part, properties=part.plugin_properties, part_info=part_info
        )
        source_handler = snapshot.get_source_handler(
            cache_dir=part_info.cache_dir,
            part=part,
            project_dirs=part_info.dirs,
            ignore_patterns=self._ignore_patterns,
        )
        build_packages = part_handler._get_build_packages(  # noqa: SLF001
            part=part, plugin=plugin
        )
        build_snaps = part_handler._get_build_snaps(part=part, plugin=plugin)  # noqa: SLF001
        build_environment = self._build_environment
        if isinstance(build_environment, Iterator):
            build_environment, self._build_environment = itertools.tee(
                self._build_environment, 2
            )
        self._records[part_name] = _PartRecord(
            part=part,
            part_info=part_info,
            plugin=plugin,
            source_handler=source_handler,
            build_packages=build_packages,
            build_snaps=build_snaps,
            properties={
                **part.spec.marshal(),
                **part.plugin_properties.marshal(),
            },
            build_environment=build_environment,
        )

    def ensure_all_parts(self) -> None:
        for part in self._part_list:
            self.ensure_part(part.name)

    def make_dirs(self, part_name: str) -> None:
        record = self.record(part_name)
        part = record.part
        dirs = [
            part.part_src_dir,
            part.part_build_dir,
            part.part_export_dir,
            *part.part_install_dirs.values(),
            part.part_layer_dir,
            *part.part_layer_dirs.values(),
            part.part_state_dir,
            part.part_run_dir,
            *part.stage_dirs.values(),
            *part.prime_dirs.values(),
            *part.overlay_dirs.values(),
        ]
        for directory in dirs:
            directory.mkdir(parents=True, exist_ok=True)

        alias_dir = record.part_info.alias_partition_dir
        if alias_dir is not None:
            alias_dir.mkdir(parents=True, exist_ok=True)
            for source, destination in (
                (record.part_info.dirs.parts_dir, record.part_info.parts_alias_symlink),
                (record.part_info.dirs.stage_dir, record.part_info.stage_alias_symlink),
                (record.part_info.dirs.prime_dir, record.part_info.prime_alias_symlink),
                (
                    record.part_info.dirs.overlay_dir,
                    record.part_info.overlay_alias_symlink,
                ),
            ):
                if destination.exists():
                    if not destination.is_symlink():
                        raise errors.EnvironmentChangedError(
                            f"cannot create symlinks {destination}, a concrete directory already exists."
                        )
                    continue
                destination.symlink_to(source, target_is_directory=True)

        build_attributes = record.part_info.build_attributes
        if "disable-usrmerge" in build_attributes:
            return
        usrmerged = record.part_info.usrmerged_by_default and part.plugin_name not in (
            "dump",
            "nil",
        )
        if not usrmerged and "enable-usrmerge" not in build_attributes:
            return
        root_dir = part.part_install_dir
        for name in ("bin", "lib", "lib64", "sbin"):
            usr_dir = Path("usr") / name
            (root_dir / usr_dir).mkdir(parents=True, exist_ok=True)
            symlink = root_dir / name
            if symlink.is_symlink() and symlink.readlink() == usr_dir:
                continue
            symlink.symlink_to(usr_dir, target_is_directory=True)

    def record(self, part_name: str) -> _PartRecord:
        self.ensure_part(part_name)
        return self._records[part_name]

    def new_step_info(self, part_name: str, step: Step) -> StepInfo:
        return StepInfo(self.record(part_name).part_info, step)

    def attach_step_state(
        self, step_info: StepInfo, part_name: str, step: Step
    ) -> None:
        step_info.state = states.load_step_state(self.record(part_name).part, step)

    def get_project_options(self) -> ProjectOptions:
        return ProjectOptions.from_project_info(self._project_info)

    def get_part_properties(self, part_name: str) -> dict[str, Any]:
        return self.record(part_name).properties

    def get_build_part_properties(self, part_name: str) -> dict[str, Any]:
        return get_part_properties(self.part(part_name), part_list=self._part_list)

    def get_pull_commands(self, part_name: str) -> list[str]:
        return self.record(part_name).plugin.get_pull_commands()

    def get_build_commands(self, part_name: str) -> list[str]:
        return self.record(part_name).plugin.get_build_commands()

    def get_build_environment(self, part_name: str) -> dict[str, str]:
        return self.record(part_name).plugin.get_build_environment()

    def get_build_packages(self, part_name: str) -> list[str]:
        return self.record(part_name).build_packages

    def get_build_snaps(self, part_name: str) -> list[str]:
        return self.record(part_name).build_snaps

    def get_extra_build_packages(self) -> list[str]:
        return list(self._extra_build_packages or [])

    def get_extra_build_snaps(self) -> list[str]:
        return list(self._extra_build_snaps or [])

    def plugin_get_build_properties(self, part_name: str) -> list[str]:
        return self.record(part_name).part.plugin_properties.get_build_properties()

    def plugin_get_pull_properties(self, part_name: str) -> list[str]:
        return self.record(part_name).part.plugin_properties.get_pull_properties()

    def plugin_name(self, part_name: str) -> str:
        return self.record(part_name).part.plugin_name

    def plugin_uses_overlay(self, part_name: str) -> bool:
        return self.record(part_name).plugin.uses_overlay

    def get_overlay_chroot_commands(self, part_name: str) -> list[str]:
        return self.record(part_name).plugin.get_overlay_chroot_commands()

    def get_out_of_source_build(self, part_name: str) -> bool:
        return self.record(part_name).plugin.get_out_of_source_build()

    def part_src_subdir(self, part_name: str) -> Path:
        return self.record(part_name).part.part_src_subdir

    def part_build_subdir(self, part_name: str) -> Path:
        return self.record(part_name).part.part_build_subdir

    def part_run_dir(self, part_name: str) -> Path:
        return self.record(part_name).part.part_run_dir

    def set_action_properties(
        self, part_name: str, properties: ActionProperties
    ) -> None:
        self.record(part_name).plugin.set_action_properties(properties)

    def source_pull(self, part_name: str) -> None:
        handler = self.record(part_name).source_handler
        if handler is not None:
            handler.pull()

    def source_update(self, part_name: str, state_file: Path) -> None:
        handler = self.record(part_name).source_handler
        if handler is None:
            logger.warning(
                "Update requested on part %r without a source handler.", part_name
            )
            return
        handler.check_if_outdated(str(state_file))
        handler.update()

    def source_details(self, part_name: str) -> dict[str, str | None] | None:
        handler = self.record(part_name).source_handler
        return getattr(handler, "source_details", None)

    def source_check_if_outdated(
        self, part_name: str, state_file: Path, ignore_files: list[str] | None = None
    ) -> bool:
        handler = self.record(part_name).source_handler
        if handler is None:
            return False
        return handler.check_if_outdated(str(state_file), ignore_files=ignore_files)

    def source_get_outdated_files(self, part_name: str) -> tuple[list[str], list[str]]:
        handler = self.record(part_name).source_handler
        if handler is None:
            return ([], [])
        return handler.get_outdated_files()

    def update_build_source(self, part_name: str, state_file: Path) -> None:
        record = self.record(part_name)
        if record.plugin.get_out_of_source_build():
            return
        source = sources.LocalSource(
            record.part.part_src_dir,
            record.part.part_build_dir,
            copy_function=file_utils.copy,
            cache_dir=record.part_info.cache_dir,
            project_dirs=record.part.dirs,
        )
        source.check_if_outdated(str(state_file))
        source.update()

    def run_prologue(self) -> None:
        callbacks.run_prologue(self._project_info)

    def run_epilogue(self) -> None:
        self._project_info.execution_finished = True
        callbacks.run_epilogue(self._project_info)

    def run_pre_step(self, step_info: StepInfo) -> None:
        callbacks.run_pre_step(step_info)

    def run_post_step(self, step_info: StepInfo) -> None:
        callbacks.run_post_step(step_info)

    def run_step_callback(self, step_info: StepInfo) -> None:
        callbacks.run_step(step_info, callbacks.HookPoint.PRE_ORGANIZE)

    def generate_step_environment(self, step_info: StepInfo) -> str:
        record = self.record(step_info.part_name)
        content = generate_step_environment(
            part=record.part, plugin=record.plugin, step_info=step_info
        )
        if step_info.step == Step.BUILD:
            content = self.prepend_build_environment(record, content)
        return content

    def prepend_build_environment(self, record: _PartRecord, content: str) -> str:
        if not record.build_environment:
            return content
        lines = ["# Build environment from application"]
        previous = Path.cwd()
        try:
            os.chdir(record.part.part_build_dir)
            lines.extend(f"export {entry}" for entry in record.build_environment)
            lines.append("")
            lines.append(content)
            return "\n".join(lines)
        finally:
            os.chdir(previous)

    def validate_build_environment(self, step_info: StepInfo, env: str) -> None:
        record = self.record(step_info.part_name)
        validator = record.plugin.validator_class(
            part_name=record.part.name,
            env=env,
            properties=record.part.plugin_properties,
        )
        validator.validate_environment()

    def verify_plugin_environment(self, part_name: str) -> None:
        record = self.record(part_name)
        plugin_class = plugins.get_plugin_class(record.part.plugin_name)
        plugin = plugin_class(
            properties=record.part.plugin_properties, part_info=record.part_info
        )
        step_info = StepInfo(record.part_info, Step.BUILD)
        env = generate_step_environment(
            part=record.part, plugin=plugin, step_info=step_info
        )
        validator = plugin_class.validator_class(
            part_name=record.part.name,
            env=env,
            properties=record.part.plugin_properties,
        )
        validator.validate_environment(part_dependencies=record.part.dependencies)

    def install_packages(self, package_names: list[str]) -> None:
        packages.Repository.install_packages(package_names)

    def install_build_snaps(self, snaps: set[str], *, refresh: bool = False) -> None:
        if refresh:
            packages.snaps.install_snaps(snaps, refresh=True)
        else:
            packages.snaps.install_snaps(snaps)

    def is_inside_container(self) -> bool:
        return os_utils.is_inside_container()

    def remove_alias_symlinks(self, initial_step: Step) -> None:
        info = self._project_info
        if info.prime_alias_symlink:
            info.prime_alias_symlink.unlink(missing_ok=True)
        if initial_step <= Step.STAGE and info.stage_alias_symlink:
            info.stage_alias_symlink.unlink(missing_ok=True)
        if initial_step <= Step.PULL and info.parts_alias_symlink:
            info.parts_alias_symlink.unlink(missing_ok=True)
        if initial_step <= Step.OVERLAY and info.overlay_alias_symlink:
            info.overlay_alias_symlink.unlink(missing_ok=True)

    def fetch_stage_packages(self, part_name: str) -> list[str] | None:
        record = self.record(part_name)
        stage_packages = (
            record.part.spec.stage_packages or record.part.spec.stage_slices
        )
        if not stage_packages:
            return None
        try:
            return packages.Repository.fetch_stage_packages(
                cache_dir=record.part_info.cache_dir,
                package_names=stage_packages,
                arch=record.part_info.host_arch,
                base=record.part_info.base,
                stage_packages_path=record.part.part_packages_dir,
            )
        except packages.errors.PackageNotFound as err:
            raise errors.StagePackageNotFound(
                part_name=part_name, package_name=err.package_name
            ) from err

    def unpack_stage_packages(self, part_name: str) -> None:
        record = self.record(part_name)
        pull_state = states.load_step_state(record.part, Step.PULL)
        pulled = pull_state.assets.get("stage-packages") if pull_state else None
        packages.Repository.unpack_stage_packages(
            stage_packages_path=record.part.part_packages_dir,
            install_path=record.part.part_install_dir,
            stage_packages=pulled,
            track_stage_packages=self._track_stage_packages,
        )

    def fetch_stage_snaps(self, part_name: str) -> list[str] | None:
        record = self.record(part_name)
        stage_snaps = record.part.spec.stage_snaps
        if not stage_snaps:
            return None
        packages.snaps.download_snaps(
            snaps_list=stage_snaps, directory=record.part.part_snaps_dir
        )
        return list(stage_snaps)

    def unpack_stage_snaps(self, part_name: str) -> None:
        record = self.record(part_name)
        for snap in record.part.part_snaps_dir.glob("*.snap"):
            source = sources.SnapSource(
                str(snap),
                record.part.part_snaps_dir,
                cache_dir=record.part_info.cache_dir,
                project_dirs=record.part.dirs,
            )
            source.provision(record.part.part_install_dir, keep=True)

    def fetch_overlay_packages(self, part_name: str) -> None:
        record = self.record(part_name)
        packages_to_fetch = self._merged_overlay_packages(record)
        recommended = self._merged_overlay_recommended_packages(record)
        if not packages_to_fetch and not recommended:
            return
        try:
            with overlays.PackageCacheMount(self._overlay_manager) as context:
                context.refresh_packages_list()
                if recommended:
                    context.download_packages(recommended, include_recommends=True)
                if packages_to_fetch:
                    context.download_packages(packages_to_fetch)
        except packages.errors.PackageNotFound as err:
            raise errors.OverlayPackageNotFound(
                part_name=part_name, package_name=err.package_name
            ) from err

    def install_overlay_packages(self, part_name: str) -> None:
        record = self.record(part_name)
        packages_to_install = self._merged_overlay_packages(record)
        recommended = self._merged_overlay_recommended_packages(record)
        if not packages_to_install and not recommended:
            return
        with overlays.LayerMount(
            self._overlay_manager, top_part=record.part
        ) as context:
            if recommended:
                context.install_packages(recommended, include_recommends=True)
            if packages_to_install:
                context.install_packages(packages_to_install)

    def _merged_overlay_packages(self, record: _PartRecord) -> list[str]:
        spec_packages = list(record.part.spec.overlay_packages)
        plugin_packages = sorted(record.plugin.get_overlay_packages())
        return spec_packages + [p for p in plugin_packages if p not in spec_packages]

    def _merged_overlay_recommended_packages(self, record: _PartRecord) -> list[str]:
        spec_packages = list(record.part.spec.overlay_recommended_packages)
        plugin_packages = sorted(record.plugin.get_overlay_recommended_packages())
        return spec_packages + [p for p in plugin_packages if p not in spec_packages]

    def clean_overlay_package_cache(self, part_name: str) -> None:
        part_level = self._part_list.index(self.part(part_name))
        if part_level < self._overlay_manager.cache_level:
            shutil.rmtree(
                self._project_info.dirs.overlay_packages_dir, ignore_errors=True
            )

    def get_installed_packages(self) -> list[str]:
        return packages.Repository.get_installed_packages()

    def get_installed_snaps(self) -> list[str]:
        return packages.snaps.get_installed_snaps()

    def get_system_info(self) -> str:
        return os_utils.get_system_info()

    def is_deb_based(self) -> bool:
        return packages.platform.is_deb_based()

    def read_origin_stage_package(self, path: Path) -> str | None:
        return read_origin_stage_package(path)

    def cut_build_slices(self, slices: list[str], target_dir: Path) -> None:
        packages.chisel.cut_slices(slices=slices, target_dir=target_dir)

    def build_slices_match(self, slices: list[str]) -> bool:
        state_file = self._project_info.dirs.work_dir / "build_slices_state.yaml"
        if not state_file.is_file():
            return False
        return packages.chisel.SlicesState.read(state_file).slices == set(slices)

    def set_stage_packages_filters(self) -> None:
        packages.Repository.stage_packages_filters = (
            callbacks.get_stage_packages_filters(self._project_info)
        )

    def update_project_vars(self, project_vars: ProjectVarInfo, part_name: str) -> None:
        self._project_info.project_vars.update_from(project_vars, part_name)

    def enter_layer_mount(self, part_name: str) -> LayerMount:
        mount = overlays.LayerMount(
            self._overlay_manager, top_part=self.part(part_name)
        )
        mount.__enter__()
        return mount

    def enter_chroot_mount(self, part_name: str) -> ChrootMount:
        mount = overlays.ChrootMount(
            self._overlay_manager, top_part=self.part(part_name)
        )
        mount.__enter__()
        return mount

    def run_chroot_step(
        self, context: ChrootMount, operation: Callable[..., StepContents]
    ) -> StepContents:
        return context(operation)

    def run_build_slices_step(
        self, part_name: str, operation: Callable[..., StepContents]
    ) -> StepContents:
        part = self.record(part_name).part
        part_dir = part.parts_dir / part.name
        bind_mounts = [chroot_runner.BindMount(source=part_dir, target=part_dir)]
        writable_dirs = sorted(
            {
                install_dir
                for install_dir in part.part_install_dirs.values()
                if not install_dir.is_relative_to(part_dir)
            }
        )
        bind_mounts.extend(
            chroot_runner.BindMount(source=path, target=path) for path in writable_dirs
        )
        bind_mounts.extend(
            chroot_runner.BindMount(source=stage_dir, target=stage_dir, read_only=True)
            for stage_dir in sorted(set(part.stage_dirs.values()))
        )
        return chroot_runner.chroot(
            self._project_info.dirs.build_slices_dir,
            operation,
            use_host_sources=self._use_host_sources,
            bind_mounts=bind_mounts,
        )

    def exit_mount(self, context: LayerMount | ChrootMount | PackageCacheMount) -> None:
        context.__exit__(None, None, None)

    def overlay_cache_level(self) -> int:
        return self._overlay_manager.cache_level

    def overlay_mount_dir(self) -> Path:
        return self._project_info.overlay_mount_dir

    def base_layer_dir(self) -> Path | None:
        return self._base_layer_dir

    def default_filesystem_mount(self) -> list[Any]:
        return self._project_info.default_filesystem_mount.root

    def enter_package_cache_mount(self) -> PackageCacheMount:
        mount = overlays.PackageCacheMount(self._overlay_manager)
        mount.__enter__()
        return mount

    def run_configure_overlay(self) -> None:
        callbacks.run_configure_overlay(
            self._project_info.overlay_mount_dir, self._project_info
        )

    def refresh_overlay_packages(self, context: PackageCacheMount) -> None:
        context.refresh_packages_list()

    def get_project_var(self, step_info: StepInfo, name: str) -> str:
        return step_info.get_project_var(name, raw_read=True)

    def set_project_var(self, step_info: StepInfo, name: str, value: str) -> None:
        step_info.set_project_var(name, value)

    def fix_pkg_config(self, part_name: str, path: Path) -> None:
        if path.is_symlink() or path.suffix != ".pc":
            return
        record = self.record(part_name)
        packages.fix_pkg_config(
            prefix_prepend=record.part.stage_dir,
            pkg_config_file=path,
            prefix_trim=record.part.part_install_dir,
        )

    def apply_permissions(
        self, target: Path, relative_path: Path, permissions: list[Permissions]
    ) -> None:
        for permission in permissions:
            if permission.applies_to(relative_path):
                permission.apply_permissions(target)

    def remove_dir_all(self, path: Path) -> None:
        if path.exists():
            shutil.rmtree(path)
