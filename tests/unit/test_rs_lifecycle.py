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

"""Tests for the craft_parts._rs PyO3 extension surface.

The Rust extension is the compiled lifecycle engine; these tests pin the
public surface that Python code (and downstream craft apps) can rely on:
the module layout and the error base class contract.
"""

import pytest
from craft_parts import errors
from craft_parts._rs import errors as rs_errors


def test_rs_module_exposes_errors_submodule():
    assert hasattr(rs_errors, "PartsError")


def test_rs_parts_error_is_base_of_python_parts_error():
    assert issubclass(errors.PartsError, rs_errors.PartsError)


def test_rs_parts_error_is_an_exception():
    assert issubclass(rs_errors.PartsError, BaseException)


def test_python_error_hierarchy_chained_from_rs_base():
    # All public Python error classes must derive (transitively) from the
    # Rust-backed PartsError so Rust can raise any of them by type.
    for name in (
        "PartDependencyCycle",
        "FeatureError",
        "InvalidApplicationName",
        "InvalidPartName",
        "PluginBuildError",
        "ScriptletRunError",
    ):
        error_class = getattr(errors, name)
        assert issubclass(error_class, rs_errors.PartsError), name


def test_rs_error_attributes_accessible_through_subclass():
    err = errors.PartsError(
        brief="A brief description.", details="Details", resolution="Resolution"
    )
    assert err.brief == "A brief description."
    assert err.details == "Details"
    assert err.resolution == "Resolution"
    assert str(err) == "A brief description.\nDetails\nResolution"


def test_rs_error_raised_and_caught_via_python_subclass():
    with pytest.raises(errors.PartsError):
        raise errors.PartDependencyCycle
