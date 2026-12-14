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

"""Generate golden fixtures for the Rust lifecycle port.

This script captures the exact output of the current Python implementation
for the value shapes and state serialization that the Rust port must
reproduce byte-for-byte:

- state classes' ``model_dump()`` dictionaries,
- the exact YAML bytes written by ``state.write()``, including PyYAML
  emitter details (``!!set``, ``null``, alphabetical key order, quoting),
- ``ProjectOptions`` / ``ProjectVarInfo`` round-trip shapes,
- ``PartSpec`` dumps, and
- ``SlicesState`` (``build_slices_state.yaml``).

Run from the repository root::

    uv run python tools/generate_golden_fixtures.py

The fixtures are written to ``tests/unit/fixtures/golden/`` and are
committed. Re-running this script must leave the working tree unchanged
(byte-identical regeneration); that invariant is the phase-0 safety net for
the Rust state codec.
"""

import json
from pathlib import Path
from typing import Any

import yaml
from craft_parts.infos import ProjectOptions, ProjectVarInfo
from craft_parts.packages.chisel import SlicesState
from craft_parts.parts import PartSpec
from craft_parts.state_manager.build_state import BuildState
from craft_parts.state_manager.overlay_state import OverlayState
from craft_parts.state_manager.prime_state import PrimeState
from craft_parts.state_manager.pull_state import PullState
from craft_parts.state_manager.stage_state import StageState
from craft_parts.state_manager.step_state import MigrationContents, MigrationState

REPO_ROOT = Path(__file__).parent.parent
GOLDEN_DIR = REPO_ROOT / "tests" / "unit" / "fixtures" / "golden"


def _project_options(**overrides: Any) -> Any:

    defaults: dict[str, Any] = {
        "application_name": "test",
        "arch_triplet": "x86_64-linux-gnu",
        "target_arch": "amd64",
        "project_vars": ProjectVarInfo(),
    }
    defaults.update(overrides)
    return ProjectOptions(**defaults)


def _jsonable(data: Any) -> Any:
    """Convert sets to sorted lists so the dump is JSON-serializable.

    Pydantic serializes Path sets to string sets via the PlainSerializer
    hooks; remaining raw ``set`` values (e.g. fields without serializers)
    are converted here for the JSON record only — the YAML record captures
    the true model_dump shape.
    """
    if isinstance(data, (set, frozenset)):
        return sorted(str(item) for item in data)
    if isinstance(data, dict):
        return {key: _jsonable(value) for key, value in data.items()}
    if isinstance(data, (list, tuple)):
        return [_jsonable(item) for item in data]
    return data


def _write(name: str, data: Any, *, yaml_bytes: bytes | None = None) -> None:
    """Write one golden fixture pair.

    ``<name>.json`` records the ``model_dump()`` dictionary (JSON, sorted
    keys); ``<name>.yaml`` records the exact bytes that ``state.write()``
    produces via ``yaml.safe_dump``.
    """
    out = GOLDEN_DIR / "state"
    out.mkdir(parents=True, exist_ok=True)
    (out / f"{name}.json").write_text(
        json.dumps(_jsonable(data), indent=2, sort_keys=True) + "\n"
    )
    if yaml_bytes is not None:
        (out / f"{name}.yaml").write_bytes(yaml_bytes)


def _value_repr(data: Any) -> Any:
    """Convert a model_dump() into the Rust emitter's Value shape.

    Sets become tagged objects the Rust test can reconstruct as Value::Set;
    everything else maps directly. The Rust side replays this description
    through its emitter and asserts byte-identity with the .yaml fixture.
    """
    if isinstance(data, (set, frozenset)):
        return {"__set__": sorted(str(item) for item in data)}
    if isinstance(data, dict):
        return {key: _value_repr(value) for key, value in data.items()}
    if isinstance(data, (list, tuple)):
        return [_value_repr(item) for item in data]
    if isinstance(data, bool):
        return {"__bool__": data}
    if isinstance(data, int) and not isinstance(data, bool):
        return {"__int__": data}
    if isinstance(data, float):
        return {"__float__": data}
    return data


def _dump_state_with_repr(state: Any, name: str) -> None:
    """Capture dump, YAML bytes, and the Value description for Rust tests."""
    dump = state.model_dump()
    yaml_bytes = yaml.safe_dump(dump).encode("utf-8")
    _write(name, dump, yaml_bytes=yaml_bytes)
    out = GOLDEN_DIR / "state"
    (out / f"{name}.value.json").write_text(
        json.dumps(_value_repr(dump), indent=2, sort_keys=True) + "\n"
    )


def _dump_aliased_state_with_repr(state: Any, name: str) -> None:
    """Capture a state using its hyphenated marshal aliases."""
    dump = state.marshal()
    _write(f"{name}-hyphenated", dump, yaml_bytes=yaml.safe_dump(dump).encode("utf-8"))
    out = GOLDEN_DIR / "state"
    (out / f"{name}-hyphenated.value.json").write_text(
        json.dumps(_value_repr(dump), indent=2, sort_keys=True) + "\n"
    )


def state_fixtures() -> None:
    """Capture all lifecycle state classes in representative shapes."""
    empty_opts = _project_options()
    var_opts = _project_options(
        project_vars={
            "version": {"part_name": "p1", "value": "1.0", "updated": False},
        }
    )
    nested_opts = _project_options(
        project_vars={"grp": {"sub": {"part_name": "p2", "updated": False}}}
    )
    full_properties = {
        "plugin": "nil",
        "source": "http://example.com/hello-2.3.tar.gz",
        "source-checksum": "md5/d9210476aac5f367b14e513bdefdee08",
        "source-branch": "release",
        "source-commit": "2514f9533ec9b45d07883e10a561b248497a8e3c",
        "source-depth": 3,
        "source-subdir": "src",
        "source-tag": "v2.3",
        "source-type": "tar",
        "disable-parallel": True,
        "after": ["bar"],
        "stage-snaps": ["stage-snap1", "stage-snap2"],
        "stage-packages": ["stage-pkg1", "stage-pkg2"],
        "build-snaps": ["build-snap1", "build-snap2"],
        "build-packages": ["build-pkg1", "build-pkg2"],
        "build-slices": ["base-files_base", "bash_bins"],
        "build-environment": [{"ENV1": "on"}, {"ENV2": "off"}],
        "build-attributes": ["attr1", "attr2"],
        "organize": {"src1": "dest1", "src2": "dest2"},
        "stage": ["-usr/docs"],
        "prime": ["*"],
        "override-pull": "override-pull",
        "override-build": "override-build",
        "override-stage": "override-stage",
        "override-prime": "override-prime",
    }

    # PullState: empty, populated with assets and outdated lists, and with
    # project vars (flat and nested).
    _dump_state_with_repr(
        PullState(part_properties={}, project_options=empty_opts),
        "pull-state-empty",
    )
    _dump_state_with_repr(
        PullState(
            part_properties=full_properties,
            project_options=var_opts,
            assets={
                "source-details": {"commit": "abc", "url": "https://example.com"},
                "stage-packages": ["pkg1", "pkg2"],
            },
            outdated_files=["src/a.c"],
            outdated_dirs=["src/old"],
        ),
        "pull-state-full",
    )
    _dump_state_with_repr(
        PullState(part_properties={}, project_options=nested_opts),
        "pull-state-nested-vars",
    )

    # OverlayState.
    _dump_state_with_repr(
        OverlayState(
            part_properties={"overlay-script": "ls", "overlay": ["*"]},
            project_options=empty_opts,
            files={"layer/1", "layer/2"},
            directories={"layer/d"},
        ),
        "overlay-state-full",
    )

    # BuildState: with and without overlay hash and machine manifest assets.
    _dump_state_with_repr(
        BuildState(part_properties={}, project_options=empty_opts),
        "build-state-empty",
    )
    _dump_state_with_repr(
        BuildState(
            part_properties=full_properties,
            project_options=var_opts,
            assets={
                "build-packages": ["build-pkg1"],
                "build-snaps": [],
                "build-slices": ["bash_bins"],
                "uname": "Linux",
                "installed-packages": ["curl"],
                "installed-snaps": ["core22"],
            },
            overlay_hash="6f7665726c61792d68617368",
        ),
        "build-state-full",
    )
    _dump_state_with_repr(
        BuildState(
            part_properties=full_properties,
            project_options=empty_opts,
            partitions_contents={
                "mypart": {"files": {"c"}, "directories": {"d"}},
            },
        ),
        "build-state-partitions",
    )

    # StageState: backstage sets, overlay hash, partition contents.
    _dump_state_with_repr(
        StageState(part_properties={}, project_options=empty_opts),
        "stage-state-empty",
    )
    _dump_state_with_repr(
        StageState(
            part_properties={"stage": ["-usr/docs"]},
            project_options=var_opts,
            files={"a/b/c", "d"},
            directories={"sub"},
            backstage_files={"bf"},
            backstage_directories={"bd"},
            overlay_hash="deadbeef",
        ),
        "stage-state-full",
    )
    _dump_state_with_repr(
        StageState(
            part_properties={"stage": ["-usr/docs"]},
            project_options=empty_opts,
            partitions_contents={
                "mypart": {"files": {"x"}, "directories": set()},
            },
        ),
        "stage-state-partitions",
    )

    # PrimeState.
    _dump_state_with_repr(
        PrimeState(part_properties={}, project_options=empty_opts),
        "prime-state-empty",
    )
    _dump_state_with_repr(
        PrimeState(
            part_properties={"prime": ["*"]},
            project_options=var_opts,
            dependency_paths={"p1/stage", "p2/stage"},
            primed_stage_packages={"pkg1", "pkg2"},
        ),
        "prime-state-full",
    )

    # MigrationState: the base class used for overlay migration bookkeeping.
    _dump_state_with_repr(
        MigrationState(
            partition="mypart",
            files={"f1", "f2"},
            directories={"d1"},
            partitions_contents={
                "default": {"files": {"g"}, "directories": {"gd"}},
            },
        ),
        "migration-state-partitions",
    )
    _dump_state_with_repr(
        MigrationState(files=set(), directories=set()),
        "migration-state-empty",
    )

    # MigrationContents appears nested in states; capture its standalone dump.
    _write(
        "migration-contents",
        MigrationContents(files={"a"}, directories={"b"}).model_dump(),
    )


def alias_state_fixtures() -> None:
    """Capture equivalent underscore and hyphenated state representations."""
    common = {
        "files": {"migrated-file"},
        "directories": {"migrated-directory"},
        "partitions_contents": {
            "other": {
                "files": {"partition-file"},
                "directories": {"partition-directory"},
            }
        },
        "part_properties": {"plugin": "nil", "override-build": "echo changed"},
        "project_options": _project_options(
            project_vars={
                "version": {"part_name": "p1", "value": "1.0", "updated": True}
            }
        ),
    }
    cases = [
        (
            PullState(
                **common,
                assets={"source-details": {"commit": "abc"}},
                outdated_dirs=["source-directory"],
                outdated_files=["source-file"],
            ),
            "pull-state-aliases",
        ),
        (OverlayState(**common), "overlay-state-aliases"),
        (
            BuildState(
                **common,
                assets={"machine-manifest": {"arch": "amd64"}},
                overlay_hash="deadbeef",
            ),
            "build-state-aliases",
        ),
        (
            StageState(
                **common,
                backstage_files={"backstage-file"},
                backstage_directories={"backstage-directory"},
                overlay_hash="deadbeef",
            ),
            "stage-state-aliases",
        ),
        (
            PrimeState(
                **common,
                dependency_paths={"usr/lib/example.so"},
                primed_stage_packages={"package==1.0"},
            ),
            "prime-state-aliases",
        ),
    ]
    for state, name in cases:
        _dump_state_with_repr(state, name)
        _dump_aliased_state_with_repr(state, name)


def slices_state_fixtures() -> None:
    """Capture SlicesState, the build_slices_state.yaml model."""
    state = SlicesState(slices={"bash_bins", "base-files_base"})
    dump = state.model_dump()
    out = GOLDEN_DIR / "slices"
    out.mkdir(parents=True, exist_ok=True)
    (out / "build_slices_state.yaml").write_bytes(yaml.safe_dump(dump).encode("utf-8"))
    (out / "build_slices_state.json").write_text(
        json.dumps(_jsonable(dump), indent=2, sort_keys=True) + "\n"
    )
    empty = SlicesState()
    (out / "build_slices_state_empty.yaml").write_bytes(
        yaml.safe_dump(empty.model_dump()).encode("utf-8")
    )


def project_options_fixtures() -> None:
    """Capture ProjectOptions and ProjectVarInfo dump shapes."""
    opts = _project_options()
    _write(
        "project-options-empty",
        opts.model_dump(),
        yaml_bytes=yaml.safe_dump(opts.model_dump()).encode("utf-8"),
    )
    var_opts = _project_options(
        project_vars={
            "version": {"part_name": "p1", "value": "1.0", "updated": False},
        }
    )
    _write(
        "project-options-with-vars",
        var_opts.model_dump(),
        yaml_bytes=yaml.safe_dump(var_opts.model_dump()).encode("utf-8"),
    )
    info = ProjectVarInfo.unmarshal(
        {
            "version": {"part_name": "p1", "value": "1.0", "updated": False},
            "grp": {"sub": {"part_name": "p2", "updated": False}},
        }
    )
    _write(
        "project-var-info",
        info.marshal(),
        yaml_bytes=yaml.safe_dump(info.marshal()).encode("utf-8"),
    )
    _write(
        "project-var-info-part-names",
        info.marshal("part_name"),
        yaml_bytes=yaml.safe_dump(info.marshal("part_name")).encode("utf-8"),
    )


def part_spec_fixtures() -> None:
    """Capture PartSpec model_dump(by_alias=True) for representative parts."""
    # Lazy import: the Features singleton is reset between scenarios, and
    # PartSpec validation reads it at unmarshal time.
    from craft_parts.features import Features

    plain = {
        "plugin": "nil",
        "source": "http://example.com/hello-2.3.tar.gz",
        "source-checksum": "md5/d9210476aac5f367b14e513bdefdee08",
        "source-depth": 3,
        "source-subdir": "src",
        "disable-parallel": True,
        "after": ["bar"],
        "stage-packages": ["stage-pkg1"],
        "build-packages": ["build-pkg1"],
        "build-environment": [{"ENV1": "on"}],
        "build-attributes": ["attr1"],
        "organize": {"src1": "dest1"},
        "stage": ["-usr/docs"],
        "prime": ["*"],
        "override-build": "override-build",
    }
    out = GOLDEN_DIR / "parts"
    out.mkdir(parents=True, exist_ok=True)
    _capture_part_spec(out, "spec-plain", plain)

    Features.reset()
    Features(enable_overlay=True)
    overlay = {
        "plugin": "nil",
        "overlay": ["*"],
        "overlay-packages": ["overlay-pkg"],
        "overlay-recommended-packages": ["rec-pkg"],
        "overlay-script": "ls",
        "organize": {"foo": "(overlay)/bar"},
    }
    _capture_part_spec(out, "spec-overlay", overlay)

    Features.reset()
    Features(enable_build_slices=True)
    slices = {
        "plugin": "nil",
        "build-slices": ["base-files_base", "bash_bins"],
        "stage-slices": ["bash_bins"],
    }
    _capture_part_spec(out, "spec-slices", slices)
    Features.reset()


def _capture_part_spec(out: Path, name: str, data: dict[str, Any]) -> None:

    spec = PartSpec.unmarshal(data)
    dump = spec.marshal()
    (out / f"{name}.json").write_text(json.dumps(dump, indent=2, sort_keys=True) + "\n")
    (out / f"{name}.yaml").write_bytes(yaml.safe_dump(dump).encode("utf-8"))


def scalar_emitter_fixtures() -> None:
    r"""Capture PyYAML emitter edge cases the Rust codec must reproduce.

    These are the scalar quoting/folding/tagging rules that state round-trips
    depend on: `yes`-like scalars quoted single, non-ASCII/tabs double-quoted
    with \\xNN escapes, width-80 folding, ``!!set`` mappings, and ``null``.
    """
    cases: dict[str, Any] = {
        "bool-likes": ["yes", "no", "on", "off", "true", "y", "n", "Y", "null"],
        "numeric-strings": ["0755", "0x1f", "1_000", "+12", "1.5e-3", "1e3", "12"],
        "special-indicators": [
            "*",
            "-x",
            "a: b",
            "#x",
            "x #y",
            "@x",
            "!x",
            "|x",
            ">x",
            "'x",
            '"x',
            "x:",
            "---",
            "...",
            "~",
        ],
        "whitespace": [" lead", "trail ", "tab\there", "line\nbreak", "end\n"],
        "non-ascii": ["café", "日本", "ﬁ"],
        "control-chars": ["a\rb", "a\x7fb"],
        "long-fold": "word " * 30,
        "long-word": "a" * 120,
        "empty-string": "",
    }
    dump = {name: yaml.safe_dump(value) for name, value in cases.items()}
    out = GOLDEN_DIR / "yaml-emitter"
    out.mkdir(parents=True, exist_ok=True)
    (out / "scalar-cases.json").write_text(
        json.dumps(dump, indent=2, sort_keys=True) + "\n"
    )
    set_cases = {
        "empty": set(),
        "single": {"x"},
        "sorted": {"b", "a", "c"},
        "special-keys": {"a b", "x:y", "yes", "0755", "café"},
    }
    set_dump = {
        name: yaml.safe_dump({"files": value}) for name, value in set_cases.items()
    }
    (out / "set-cases.json").write_text(
        json.dumps(set_dump, indent=2, sort_keys=True) + "\n"
    )


def main() -> None:
    """Generate all golden fixtures."""
    GOLDEN_DIR.mkdir(parents=True, exist_ok=True)
    scalar_emitter_fixtures()
    project_options_fixtures()
    state_fixtures()
    alias_state_fixtures()
    slices_state_fixtures()
    part_spec_fixtures()
    print(f"golden fixtures written to {GOLDEN_DIR}")


if __name__ == "__main__":
    main()
