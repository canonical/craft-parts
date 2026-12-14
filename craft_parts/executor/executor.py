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

"""Definitions and helpers for the action executor."""

import itertools
import logging
import shutil
from collections.abc import Iterable, Iterator
from pathlib import Path

from typing_extensions import Self

from craft_parts import callbacks, errors, overlays, packages, parts, plugins
from craft_parts.actions import Action, ActionType
from craft_parts.features import Features
from craft_parts.infos import PartInfo, ProjectInfo, StepInfo
from craft_parts.overlays import LayerHash, OverlayManager
from craft_parts.packages import chisel
from craft_parts.parts import Part, sort_parts
from craft_parts.steps import Step
from craft_parts.utils import os_utils

from .collisions import check_for_stage_collisions
from .environment import generate_step_environment
from .part_handler import PartHandler
from .step_handler import Stream

logger = logging.getLogger(__name__)


class Executor:
    """Execute lifecycle actions.

    The executor takes the part definition and a list of actions to run for
    a part and step. Action execution is stateless: no information is kept from
    the execution of previous parts. On-disk state information written after
    running each action is read by the sequencer before planning a new set of
    actions.

    :param part_list: The list of parts to process.
    :param project_info: Information about this project.
    :param track_stage_packages: Add primed stage packages to the prime state.
    :param extra_build_packages: Additional packages to install on the host system.
    :param extra_build_snaps: Additional snaps to install on the host system.
    :param ignore_patterns: File patterns to ignore when pulling local sources.
    :param use_host_sources: Whether overlay steps should also include the repository
      sources defined on the host.
    :param build_environment: The environment variables to be set during build.
    """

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
        self._project_info = project_info
        self._extra_build_packages = extra_build_packages
        self._extra_build_snaps = extra_build_snaps
        self._track_stage_packages = track_stage_packages
        self._base_layer_hash = base_layer_hash
        self._handler: dict[str, PartHandler] = {}
        self._ignore_patterns = ignore_patterns
        self._use_host_sources = use_host_sources
        self._build_environment = build_environment
        self._on_state_change = None
        self._rust_session = None
        self._backend = None
        try:
            from craft_parts._rs.execution import RustExecutionSession  # noqa: PLC0415
        except ImportError:
            pass
        else:
            from .backend import LifecycleBackend  # noqa: PLC0415

            self._backend = LifecycleBackend(
                part_list=self._part_list,
                project_info=project_info,
                extra_build_packages=extra_build_packages,
                extra_build_snaps=extra_build_snaps,
                track_stage_packages=track_stage_packages,
                ignore_patterns=ignore_patterns,
                base_layer_dir=base_layer_dir,
                base_layer_hash=base_layer_hash,
                use_host_sources=use_host_sources,
                build_environment=build_environment,
            )
            self._rust_session = RustExecutionSession(
                self._backend,
                self._backend.execution_parts(),
                str(project_info.dirs.work_dir),
                list(base_layer_hash.digest) if base_layer_hash else None,
                track_stage_packages,
                Features().enable_overlay,
                Features().enable_partitions,
                list(project_info.partitions),
            )

        # The cache layer level is set to the first part that doesn't organize
        # to the overlay coming after a part that organizes to the overlay.
        cache_level = 0
        organized_to_overlay = False

        for level, part in enumerate(self._part_list):
            if part.organizes_to_overlay:
                organized_to_overlay = True
            elif organized_to_overlay:
                cache_level = level
                break

        self._overlay_manager = OverlayManager(
            project_info=self._project_info,
            part_list=self._part_list,
            base_layer_dir=base_layer_dir,
            cache_level=cache_level,
            use_host_sources=use_host_sources,
        )

    def prologue(self) -> None:
        """Prepare the execution environment.

        This method is called before executing lifecycle actions.
        """
        if self._rust_session is not None:
            self._rust_session.prologue()
            return
        self._install_build_packages()
        self._install_build_snaps()
        self._cut_build_slices()

        self._verify_plugin_environment()

        # Update the overlay environment package list to allow installation of
        # overlay packages if the cache level is the first layer after the base,
        # to keep compatibility with existing behavior.
        if (
            any(
                p.spec.overlay_packages or p.spec.overlay_recommended_packages
                for p in self._part_list
            )
            and self._overlay_manager.cache_level == 0
        ):
            logger.info("Updating base overlay system")
            with overlays.PackageCacheMount(self._overlay_manager) as ctx:
                callbacks.run_configure_overlay(
                    self._project_info.overlay_mount_dir, self._project_info
                )
                ctx.refresh_packages_list()

        callbacks.run_prologue(self._project_info)

        # obtain the stage package exclusion set.
        packages.Repository.stage_packages_filters = (
            callbacks.get_stage_packages_filters(self._project_info)
        )

    def epilogue(self) -> None:
        """Finish and clean the execution environment.

        This method is called after executing lifecycle actions.
        """
        if self._rust_session is not None:
            self._rust_session.epilogue()
            return
        self._project_info.execution_finished = True
        callbacks.run_epilogue(self._project_info)

    def execute(
        self,
        actions: Action | list[Action],
        *,
        stdout: Stream = None,
        stderr: Stream = None,
    ) -> None:
        """Execute the specified action or list of actions.

        :param actions: An :class:`Action` object or list of :class:`Action`
           objects specifying steps to execute.

        :raises InvalidActionException: If the action parameters are invalid.
        """
        if self._rust_session is not None:
            self._rust_session.execute(actions, stdout, stderr)
            return
        if isinstance(actions, Action):
            actions = [actions]

        for act in actions:
            self._run_action(act, stdout=stdout, stderr=stderr)

    def clean(self, initial_step: Step, *, part_names: list[str] | None = None) -> None:  # noqa: PLR0912
        """Clean the given parts, or all parts if none is specified.

        :param initial_step: The step to clean. More steps may be cleaned
            as a consequence of cleaning the initial step.
        :param part_names: A list with names of the parts to clean. If not
            specified, all parts will be cleaned and work directories
            will be removed.
        """
        if self._rust_session is not None:
            self._rust_session.clean(initial_step.name, part_names)
            return
        selected_parts = parts.part_list_by_name(part_names, self._part_list)

        selected_steps = [initial_step, *initial_step.next_steps()]
        selected_steps.reverse()

        for part in selected_parts:
            handler = self._create_part_handler(part)

            for step in selected_steps:
                handler.clean_step(step=step)

        if not part_names:
            # also remove toplevel directories if part names are not specified
            for prime_dir in self._project_info.prime_dirs.values():
                if prime_dir.exists():
                    shutil.rmtree(prime_dir)
            # remove default partition alias symlink
            prime_alias_symlink = self._project_info.prime_alias_symlink
            if prime_alias_symlink:
                prime_alias_symlink.unlink(missing_ok=True)

            if initial_step <= Step.STAGE:
                for stage_dir in self._project_info.stage_dirs.values():
                    if stage_dir.exists():
                        shutil.rmtree(stage_dir)
                if self._project_info.backstage_dir.exists():
                    shutil.rmtree(self._project_info.backstage_dir)
                # remove default partition alias symlink
                stage_alias_symlink = self._project_info.stage_alias_symlink
                if stage_alias_symlink:
                    stage_alias_symlink.unlink(missing_ok=True)

            if initial_step <= Step.PULL:
                if self._project_info.parts_dir.exists():
                    shutil.rmtree(self._project_info.parts_dir)
                # remove default partition alias symlink
                parts_alias_symlink = self._project_info.parts_alias_symlink
                if parts_alias_symlink:
                    parts_alias_symlink.unlink(missing_ok=True)

            if (
                initial_step <= Step.BUILD
                and self._project_info.partition_dir
                and self._project_info.partition_dir.exists()
            ):
                shutil.rmtree(self._project_info.partition_dir)

            if initial_step <= Step.OVERLAY:
                for overlay in self._project_info.dirs.overlay_dirs.values():
                    if overlay.exists():
                        shutil.rmtree(overlay)

    def _run_action(
        self,
        action: Action,
        *,
        stdout: Stream,
        stderr: Stream,
    ) -> None:
        """Execute the given action for a part using the provided step information.

        :param action: The lifecycle action to run.
        """
        part = parts.part_by_name(action.part_name, self._part_list)

        logger.debug("execute action %s:%s", part.name, action)

        if action.action_type == ActionType.SKIP:
            logger.debug("Skip execution of %s (because %s)", action, action.reason)
            # update project variables if action is skipped
            if action.project_vars:
                self._project_info.project_vars.update_from(
                    action.project_vars, action.part_name
                )
            return

        if action.step == Step.STAGE:
            check_for_stage_collisions(
                part_list=self._part_list, partitions=self._project_info.partitions
            )

        handler = self._create_part_handler(part)
        handler.run_action(action, stdout=stdout, stderr=stderr)

    def _create_part_handler(
        self,
        part: Part,
    ) -> PartHandler:
        """Instantiate a part handler for a new part."""
        if part.name in self._handler:
            return self._handler[part.name]

        build_environment = self._build_environment
        if isinstance(self._build_environment, Iterator):
            # Give a new generator instance to each part
            build_environment, next_gen = itertools.tee(self._build_environment, 2)
            self._build_environment = next_gen

        handler = PartHandler(
            part,
            part_info=PartInfo(self._project_info, part),
            part_list=self._part_list,
            track_stage_packages=self._track_stage_packages,
            overlay_manager=self._overlay_manager,
            ignore_patterns=self._ignore_patterns,
            base_layer_hash=self._base_layer_hash,
            build_environment=build_environment,
        )
        self._handler[part.name] = handler

        return handler

    def _install_build_packages(self) -> None:
        for part in self._part_list:
            self._create_part_handler(part)

        build_packages: set[str] = set(self._extra_build_packages or ())
        for handler in self._handler.values():
            build_packages.update(handler.build_packages)

        logger.info("Installing build-packages")
        packages.Repository.install_packages(sorted(build_packages))

    def _install_build_snaps(self) -> None:
        # Snaps required by a part, including plugin and source-provided snaps,
        # are refreshed on channel changes. Application extras only need to
        # be present, so an existing install is left untouched.
        required_build_snaps: set[str] = set()
        for handler in self._handler.values():
            required_build_snaps.update(handler.build_snaps)
        extra_build_snaps = set(self._extra_build_snaps or ()) - required_build_snaps
        build_snaps = required_build_snaps | extra_build_snaps

        if not build_snaps:
            return

        if os_utils.is_inside_container():
            logger.warning(
                "The following snaps are required but not installed as the "
                "application is running inside docker or podman container: %s.\n"
                "Please ensure the environment is properly setup before "
                "continuing.\nIgnore this message if the appropriate measures "
                "have already been taken.",
                ", ".join(build_snaps),
            )
        else:
            logger.info("Installing build-snaps")
            if extra_build_snaps:
                packages.snaps.install_snaps(extra_build_snaps)
            if required_build_snaps:
                packages.snaps.install_snaps(required_build_snaps, refresh=True)

    def _cut_build_slices(self) -> None:
        build_slices = parts.get_build_slices(part_list=self._part_list)

        state_file = self._build_slices_state_file()
        slices_dir = self._project_info.dirs.build_slices_dir

        if not build_slices:
            # No build slices requested: delete previous state and slices.
            state_file.unlink(missing_ok=True)
            if slices_dir.exists():
                shutil.rmtree(slices_dir)
            return

        state = self._load_build_slices_state(state_file)
        if state and state.slices == set(build_slices):
            # Nothing to do: slices already cut
            self._prepare_build_slices_root(slices_dir)
            self._validate_build_slices_root(slices_dir)
            return

        logger.info("Cutting build-slices")

        if slices_dir.exists():
            # Need to cut new slices: remove the old ones.
            shutil.rmtree(slices_dir)

        slices_dir.mkdir(parents=True, exist_ok=False)
        chisel.cut_slices(slices=sorted(build_slices), target_dir=slices_dir)
        self._prepare_build_slices_root(slices_dir)
        self._validate_build_slices_root(slices_dir)

        # Write the information of which slices we cut, for future runs.
        new_state = chisel.SlicesState(slices=build_slices)
        new_state.write(state_file)

    def _prepare_build_slices_root(self, slices_dir: Path) -> None:
        """Create mount points for virtual filesystems used during builds."""
        for mountpoint in ("dev", "proc", "sys"):
            (slices_dir / mountpoint).mkdir(parents=True, exist_ok=True)

    def _validate_build_slices_root(self, slices_dir: Path) -> None:
        """Validate that the build-slices filesystem contains essential tools.

        '/bin/bash' must be available for craft-parts to run 'build.sh'. This means
        bash_bins and base-files_bin must be included, directly or indirectly.

        bash_bins provides '/usr/bin/bash' and base-files_bin symlinks '/bin' to '/usr/bin'.
        """
        if not (slices_dir / "bin" / "bash").is_file():
            raise errors.BuildSlicesEnvironmentError

    def _build_slices_state_file(self) -> Path:
        return self._project_info.dirs.work_dir / "build_slices_state.yaml"

    def _load_build_slices_state(
        self, slices_state_file: Path
    ) -> chisel.SlicesState | None:
        if not slices_state_file.exists():
            return None

        return chisel.SlicesState.read(slices_state_file)

    def _verify_plugin_environment(self) -> None:
        for part in self._part_list:
            if part.spec.build_slices:
                # Slice-provided tools are only visible when validation runs
                # inside the Build step's chroot.
                continue

            logger.debug("verify plugin environment for part %r", part.name)

            part_info = PartInfo(self._project_info, part)
            plugin_class = plugins.get_plugin_class(part.plugin_name)
            plugin = plugin_class(
                properties=part.plugin_properties,
                part_info=part_info,
            )
            env = generate_step_environment(
                part=part,
                plugin=plugin,
                step_info=StepInfo(part_info, Step.BUILD),
            )
            validator = plugin_class.validator_class(
                part_name=part.name, env=env, properties=part.plugin_properties
            )
            validator.validate_environment(part_dependencies=part.dependencies)


class ExecutionContext:
    """A context manager to handle lifecycle action executions."""

    def __init__(
        self,
        *,
        executor: Executor,
    ) -> None:
        self._executor = executor

    def __enter__(self) -> Self:
        self._executor.prologue()
        return self

    def __exit__(self, *exc: object) -> None:
        self._executor.epilogue()

    def execute(
        self,
        actions: Action | list[Action],
        *,
        stdout: Stream = None,
        stderr: Stream = None,
    ) -> None:
        """Execute the specified action or list of actions.

        :param actions: An :class:`Action` object or list of :class:`Action`
           objects specifying steps to execute.

        :raises InvalidActionException: If the action parameters are invalid.
        """
        try:
            self._executor.execute(actions, stdout=stdout, stderr=stderr)
        finally:
            if self._executor._on_state_change is not None:  # noqa: SLF001
                self._executor._on_state_change()  # noqa: SLF001
