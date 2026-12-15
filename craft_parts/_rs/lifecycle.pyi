"""Type stubs for the craft_parts._rs.lifecycle PyO3 submodule."""

from typing import Any

def plan_actions(
    parts: list[Any],
    target_step: str,
    project_vars_part_name: str | None,
    project_vars: str,
    state_files: list[tuple[str, str, str, int]],
    overlay_enabled: bool,
    rerun: bool = ...,
    part_names: list[str] | None = ...,
    base_layer_hash: list[int] | None = ...,
    state_dir: str | None = ...,
    source_specs: list[tuple[str, str, str | None, list[str]]] | None = ...,
    session_id: str = ...,
) -> list[Any]: ...
def collect_state_files(state_dir: str) -> list[tuple[str, str, str, int]]: ...
def invalidate_session(session_id: str) -> None: ...
def compute_source_outdated(
    work_dir: str,
    source_specs: list[tuple[str, str, str | None, list[str]]],
) -> list[tuple[str, list[str], list[str]]]: ...
