# -*- Mode:Python; indent-tabs-mode:nil; tab-width:4 -*-
#
# Copyright 2015-2021 Canonical Ltd.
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

import contextlib
import logging
import subprocess
import textwrap
from pathlib import Path
from subprocess import CalledProcessError, CompletedProcess
from unittest import mock
from unittest.mock import Mock, call

import pytest
import zstandard
from craft_parts import ProjectInfo, callbacks, packages
from craft_parts.infos import _get_host_architecture
from craft_parts.packages import deb, errors
from craft_parts.packages.deb import (
    Ubuntu,
    _dpkg_installed_version,
    _get_apt_get_error_package,
    _get_packages_marked_for_installation_apt_get,
)
from craft_parts.packages.deb_package import DebPackage
from pytest_mock import MockerFixture

# pylint: disable=line-too-long
# pylint: disable=missing-class-docstring
# pylint: disable=unused-argument


@pytest.fixture(autouse=True)
def mock_env_copy():
    with mock.patch("os.environ.copy", return_value={}) as m:
        yield m


def _fake_dpkg_installed_version(name: str) -> str | None:
    return {
        "package": "1.0",
        "package-installed": "1.0",
        "versioned-package": "2.0",
        "dependency-package": "1.0",
        "new-version": "3.0",
        "resolved-virtual-package": "1.0",
        "virtual-package": None,
    }.get(name)


@pytest.fixture
def mock_logger(mocker):
    return mocker.patch("craft_parts.packages.deb.logger", spec=logging.Logger)


@pytest.fixture
def fake_all_packages_installed(mocker):
    mocker.patch(
        "craft_parts.packages.deb.Ubuntu._check_if_all_packages_installed",
        return_value=False,
    )

    mocker.patch(
        "craft_parts.packages.deb._dpkg_installed_version",
        side_effect=_fake_dpkg_installed_version,
    )

    mocker.patch(
        "craft_parts.packages.deb._get_packages_marked_for_installation_apt_get",
        side_effect=lambda package_names, **_: {
            tuple(sorted(["package-installed", "package", "versioned-package=2.0"])): [
                ("package", "1.0"),
                ("package-installed", "1.0"),
                ("versioned-package", "2.0"),
                ("dependency-package", "1.0"),
            ],
            tuple(sorted(["package-installed"])): [
                ("package-installed", "1.0"),
            ],
            tuple(sorted(["package-installed=1.0"])): [
                ("package-installed", "1.0"),
            ],
            tuple(sorted(["new-version=3.0"])): [
                ("new-version", "3.0"),
            ],
            tuple(sorted(["virtual-package"])): [
                ("resolved-virtual-package", "1.0"),
            ],
            tuple(sorted(["package=1.0"])): [
                ("package", "1.0"),
            ],
            tuple(sorted(["package"])): [
                ("package", "1.0"),
            ],
        }.get(tuple(sorted(package_names)), []),
    )


@pytest.fixture
def fake_dumb_terminal(mocker):
    return mocker.patch(
        "craft_parts.utils.os_utils.is_dumb_terminal", return_value=True
    )


@pytest.fixture(autouse=True)
def apt_update_cache():
    deb.Ubuntu.refresh_packages_list.cache_clear()


@pytest.fixture(autouse=True)
def cache_dirs(mocker, tmpdir):
    stage_cache_path = Path(tmpdir, "stage-cache")
    debs_path = Path(tmpdir, "debs")
    debs_path.mkdir(parents=True, exist_ok=False)

    mocker.patch(
        "craft_parts.packages.deb.get_cache_dirs",
        return_value=(stage_cache_path, debs_path),
    )

    @contextlib.contextmanager
    def fake_tempdir(*, suffix: str, **kwargs):
        temp_dir = Path(tmpdir, suffix)
        temp_dir.mkdir(exist_ok=True, parents=True)
        yield str(temp_dir)

    mocker.patch(
        "craft_parts.packages.deb.tempfile.TemporaryDirectory",
        new=fake_tempdir,
    )


class _FakeUbuntu:
    def __init__(self) -> None:
        self.apt_called = False

    @deb._apt_cache_wrapper
    def call_apt(self) -> None:
        self.apt_called = True


def test_fake_wrapper_apt_available(monkeypatch):
    monkeypatch.setattr(deb, "_APT_CACHE_AVAILABLE", True)

    fake_ubuntu = _FakeUbuntu()
    fake_ubuntu.call_apt()

    assert fake_ubuntu.apt_called is True


def test_fake_wrapper_apt_unavailable(monkeypatch):
    monkeypatch.setattr(deb, "_APT_CACHE_AVAILABLE", False)

    fake_ubuntu = _FakeUbuntu()
    with pytest.raises(errors.PackageBackendNotSupported):
        fake_ubuntu.call_apt()

    assert fake_ubuntu.apt_called is False


class TestPackages:
    def test_fetch_stage_packages(self, mocker, tmpdir, fake_apt_cache, fake_deb_run):
        # pylint: disable=unnecessary-dunder-call
        mocker.patch("os.geteuid", return_value=0)
        mocker.patch(
            "craft_parts.packages.deb._DEFAULT_FILTERED_STAGE_PACKAGES",
            {"filtered-pkg-1", "filtered-pkg-2"},
        )

        stage_cache_path, debs_path = deb.get_cache_dirs(tmpdir)
        fake_package = debs_path / "fake-package_1.0_all.deb"
        fake_package.touch()
        fake_apt_cache.return_value.__enter__.return_value.fetch_archives.return_value = [
            ("fake-package", "1.0", fake_package)
        ]

        fetched_packages = deb.Ubuntu.fetch_stage_packages(
            cache_dir=tmpdir,
            package_names=["fake-package"],
            stage_packages_path=Path(tmpdir),
            base="core",
            arch="amd64",
        )

        assert fake_deb_run.mock_calls == [call(["apt-get", "update"])]
        assert fake_apt_cache.mock_calls == [
            call(stage_cache=stage_cache_path, stage_cache_arch="amd64"),
            call().__enter__(),
            call().__enter__().mark_packages(["fake-package"]),
            call().__enter__().unmark_packages({"filtered-pkg-1", "filtered-pkg-2"}),
            call().__enter__().fetch_archives(debs_path),
            call().__exit__(None, None, None),
        ]

        assert fetched_packages == ["fake-package=1.0"]

    def test_fetch_stage_packages_marked_in_order(
        self, mocker, tmpdir, fake_apt_cache, fake_deb_run
    ):
        """Stage packages are marked for install in the user's order.

        The order in which packages are marked determines how apt resolves
        alternative dependencies (e.g. "locales | locales-all"), so it must
        match the order given by the user, without duplicates (GH#1751).
        """
        mocker.patch("os.geteuid", return_value=0)
        fake_apt_cache.return_value.__enter__.return_value.fetch_archives.return_value = []

        deb.Ubuntu.fetch_stage_packages(
            cache_dir=tmpdir,
            package_names=["z-package", "a-package", "z-package", "m-package"],
            stage_packages_path=Path(tmpdir),
            base="core",
            arch="amd64",
        )

        apt_cache_mock = fake_apt_cache.return_value.__enter__.return_value
        apt_cache_mock.mark_packages.assert_called_once_with(
            ["z-package", "a-package", "m-package"]
        )

    @pytest.mark.slow
    def test_fetch_stage_packages_alternative_dependency_order(
        self, mocker, tmpdir, fake_deb_run
    ):
        """Stage packages in user order resolve alternative dependencies.

        "postgresql" depends on "locales | locales-all", so the order in which
        packages are marked determines whether "locales" is staged. Listing
        "locales-all" first must satisfy the alternative dependency without
        staging "locales" (GH#1751).
        """
        mocker.patch("os.geteuid", return_value=0)
        marked_names = []

        def fake_fetch_archives(apt_cache, download_path):
            # Record what apt resolved instead of downloading the archives.
            marked_names.extend(
                name for name, _ in apt_cache.get_packages_marked_for_installation()
            )
            return []

        mocker.patch.object(
            deb.AptCache,
            "fetch_archives",
            autospec=True,
            side_effect=fake_fetch_archives,
        )
        deb.Ubuntu.configure("test_stage_packages")

        try:
            deb.Ubuntu.fetch_stage_packages(
                cache_dir=tmpdir,
                package_names=["locales-all", "postgresql"],
                stage_packages_path=Path(tmpdir, "stage"),
                base="bare",
                arch=_get_host_architecture(),
            )
        except errors.PackageNotFound:
            pytest.skip("postgresql is not available on this base")

        assert "locales-all" in marked_names
        assert "postgresql" in marked_names
        assert "locales" not in marked_names

    def test_fetch_virtual_stage_package(
        self, tmpdir, mocker, fake_apt_cache, fake_deb_run
    ):
        mocker.patch("os.geteuid", return_value=0)
        _, debs_path = deb.get_cache_dirs(tmpdir)
        fake_package = debs_path / "fake-package_1.0_all.deb"
        fake_package.touch()
        fake_apt_cache.return_value.__enter__.return_value.fetch_archives.return_value = [
            ("fake-package", "1.0", fake_package)
        ]

        fetched_packages = deb.Ubuntu.fetch_stage_packages(
            cache_dir=tmpdir,
            package_names=["virtual-fake-package"],
            stage_packages_path=Path(tmpdir),
            base="core",
            arch="amd64",
        )

        assert fake_deb_run.mock_calls == [call(["apt-get", "update"])]
        assert fetched_packages == ["fake-package=1.0"]

    def test_fetch_stage_package_with_deps(
        self, tmpdir, mocker, fake_apt_cache, fake_deb_run
    ):
        mocker.patch("os.geteuid", return_value=0)
        _, debs_path = deb.get_cache_dirs(tmpdir)
        fake_package = debs_path / "fake-package_1.0_all.deb"
        fake_package.touch()
        fake_package_dep = debs_path / "fake-package-dep_1.0_all.deb"
        fake_package_dep.touch()
        fake_apt_cache.return_value.__enter__.return_value.fetch_archives.return_value = [
            ("fake-package", "1.0", fake_package),
            ("fake-package-dep", "2.0", fake_package_dep),
        ]

        fetched_packages = deb.Ubuntu.fetch_stage_packages(
            cache_dir=tmpdir,
            package_names=["fake-package"],
            stage_packages_path=Path(tmpdir),
            base="core",
            arch="amd64",
        )

        assert fake_deb_run.mock_calls == [call(["apt-get", "update"])]
        assert sorted(fetched_packages) == sorted(
            ["fake-package=1.0", "fake-package-dep=2.0"]
        )

    def test_fetch_stage_package_with_deps_with_package_filters(
        self, mocker, tmpdir, fake_apt_cache, fake_deb_run
    ):
        # pylint: disable=unnecessary-dunder-call
        mocker.patch("os.geteuid", return_value=0)
        mocker.patch(
            "craft_parts.packages.deb._DEFAULT_FILTERED_STAGE_PACKAGES",
            {"filtered-pkg-1"},
        )
        stage_cache_path, debs_path = deb.get_cache_dirs(tmpdir)
        fake_package = debs_path / "fake-package_1.0_all.deb"
        fake_package.touch()
        fake_package_dep = debs_path / "fake-package-dep_2.0_all.deb"
        fake_package_dep.touch()
        other_fake_package = debs_path / "other-fake-package_1.0_all.deb"
        other_fake_package.touch()
        fake_apt_cache.return_value.__enter__.return_value.fetch_archives.return_value = [
            ("fake-package", "1.0", fake_package)
        ]

        package_names = ["fake-package", "other-fake-package"]

        fetched_packages = deb.Ubuntu.fetch_stage_packages(
            cache_dir=tmpdir,
            package_names=package_names,
            stage_packages_path=Path(tmpdir),
            base="core",
            arch="amd64",
            packages_filters={"fake-package-dep", "other-fake-package"},
        )

        assert fake_deb_run.mock_calls == [call(["apt-get", "update"])]
        assert fake_apt_cache.mock_calls == [
            call(stage_cache=stage_cache_path, stage_cache_arch="amd64"),
            call().__enter__(),
            call().__enter__().mark_packages(list(package_names)),
            call()
            .__enter__()
            .unmark_packages(
                {"filtered-pkg-1", "fake-package-dep", "other-fake-package"}
            ),
            call().__enter__().fetch_archives(debs_path),
            call().__exit__(None, None, None),
        ]

        assert fetched_packages == ["fake-package=1.0"]

    def test_fetch_stage_package_empty_list(self, tmpdir, fake_apt_cache):
        fake_apt_cache.return_value.__enter__.return_value.fetch_archives.return_value = []

        fetched_packages = deb.Ubuntu.fetch_stage_packages(
            cache_dir=tmpdir,
            package_names=[],
            stage_packages_path=Path(tmpdir),
            base="core",
            arch="amd64",
        )

        assert fetched_packages == []

    def test_get_package_fetch_error(
        self, tmpdir, mocker, fake_apt_cache, fake_deb_run
    ):
        mocker.patch("os.geteuid", return_value=0)
        fake_apt_cache.return_value.__enter__.return_value.fetch_archives.side_effect = errors.PackageFetchError(
            "http://example.com/mock.deb"
        )

        with pytest.raises(errors.PackageFetchError) as raised:
            deb.Ubuntu.fetch_stage_packages(
                cache_dir=tmpdir,
                package_names=["fake-package"],
                stage_packages_path=Path(tmpdir),
                base="core",
                arch="amd64",
            )

        assert raised.value.url == "http://example.com/mock.deb"
        assert fake_deb_run.mock_calls == [call(["apt-get", "update"])]

    def test_unpack_stage_packages_dont_normalize(self, tmpdir, mocker):
        packages_path = Path(tmpdir, "pkg")
        install_path = Path(tmpdir, "install")

        mock_normalize = mocker.patch("craft_parts.packages.normalize.normalize")

        # no packages in packages_path, no need to normalize
        packages_path.mkdir()
        install_path.mkdir()

        deb.Ubuntu.unpack_stage_packages(
            stage_packages_path=packages_path, install_path=install_path
        )

        assert mock_normalize.mock_calls == []

    def test_download_packages(self, fake_apt_cache, fake_deb_run, mocker):
        mocker.patch("os.geteuid", return_value=0)
        deb.Ubuntu.refresh_packages_list()
        deb.Ubuntu.download_packages(["package", "versioned-package=2.0"])

        assert fake_deb_run.mock_calls == [
            call(["apt-get", "update"]),
            call(
                [
                    "apt-get",
                    "--no-install-recommends",
                    "-y",
                    "-oDpkg::Use-Pty=0",
                    "--allow-downgrades",
                    "--download-only",
                    "install",
                    "package",
                    "versioned-package=2.0",
                ],
                env={
                    "DEBIAN_FRONTEND": "noninteractive",
                    "DEBCONF_NONINTERACTIVE_SEEN": "true",
                    "DEBIAN_PRIORITY": "critical",
                },
            ),
        ]


class TestBuildPackages:
    @pytest.mark.usefixtures("fake_all_packages_installed")
    def test_install_build_packages(self, fake_apt_cache, fake_deb_run, mocker):
        mocker.patch("os.geteuid", return_value=0)
        fake_apt_cache.return_value.__enter__.return_value.get_packages_marked_for_installation.return_value = [
            ("package", "1.0"),
            ("package-installed", "1.0"),
            ("versioned-package", "2.0"),
            ("dependency-package", "1.0"),
        ]

        deb.Ubuntu.refresh_packages_list()

        build_packages = deb.Ubuntu.install_packages(
            ["package-installed", "package", "versioned-package=2.0"]
        )

        assert build_packages == [
            "dependency-package=1.0",
            "package=1.0",
            "package-installed=1.0",
            "versioned-package=2.0",
        ]
        assert fake_deb_run.mock_calls == [
            call(["apt-get", "update"]),
            call(
                [
                    "apt-get",
                    "--no-install-recommends",
                    "-y",
                    "-oDpkg::Use-Pty=0",
                    "--allow-downgrades",
                    "install",
                    "package",
                    "package-installed",
                    "versioned-package=2.0",
                ],
                env={
                    "DEBIAN_FRONTEND": "noninteractive",
                    "DEBCONF_NONINTERACTIVE_SEEN": "true",
                    "DEBIAN_PRIORITY": "critical",
                },
                stdin=subprocess.DEVNULL,
            ),
        ]

    def test_install_packages_empty_list(self, fake_apt_cache, fake_deb_run):
        fake_apt_cache.return_value.__enter__.return_value.get_packages_marked_for_installation.return_value = []

        build_packages = deb.Ubuntu.install_packages([])

        assert build_packages == []
        assert fake_deb_run.mock_calls == []

    @pytest.mark.usefixtures("fake_all_packages_installed")
    def test_already_installed_no_specified_version(
        self, fake_apt_cache, fake_deb_run, mocker
    ):
        mocker.patch("os.geteuid", return_value=0)
        fake_apt_cache.return_value.__enter__.return_value.get_packages_marked_for_installation.return_value = [
            ("package-installed", "1.0")
        ]

        build_packages = deb.Ubuntu.install_packages(["package-installed"])

        assert build_packages == ["package-installed=1.0"]
        assert fake_deb_run.mock_calls == [
            call(["apt-get", "update"]),
            call(
                [
                    "apt-get",
                    "--no-install-recommends",
                    "-y",
                    "-oDpkg::Use-Pty=0",
                    "--allow-downgrades",
                    "install",
                    "package-installed",
                ],
                env={
                    "DEBIAN_FRONTEND": "noninteractive",
                    "DEBCONF_NONINTERACTIVE_SEEN": "true",
                    "DEBIAN_PRIORITY": "critical",
                },
                stdin=-3,
            ),
        ]

    @pytest.mark.usefixtures("fake_all_packages_installed")
    def test_already_installed_with_specified_version(
        self, fake_apt_cache, fake_deb_run, mocker
    ):
        mocker.patch("os.geteuid", return_value=0)
        fake_apt_cache.return_value.__enter__.return_value.get_packages_marked_for_installation.return_value = [
            ("package-installed", "1.0")
        ]

        build_packages = deb.Ubuntu.install_packages(["package-installed=1.0"])

        assert build_packages == ["package-installed=1.0"]
        assert fake_deb_run.mock_calls == [
            call(["apt-get", "update"]),
            call(
                [
                    "apt-get",
                    "--no-install-recommends",
                    "-y",
                    "-oDpkg::Use-Pty=0",
                    "--allow-downgrades",
                    "install",
                    "package-installed=1.0",
                ],
                env={
                    "DEBIAN_FRONTEND": "noninteractive",
                    "DEBCONF_NONINTERACTIVE_SEEN": "true",
                    "DEBIAN_PRIORITY": "critical",
                },
                stdin=-3,
            ),
        ]

    @pytest.mark.usefixtures("fake_all_packages_installed")
    def test_already_installed_with_different_version(
        self, fake_apt_cache, fake_deb_run, mocker
    ):
        mocker.patch("os.geteuid", return_value=0)
        fake_apt_cache.return_value.__enter__.return_value.get_packages_marked_for_installation.return_value = [
            ("new-version", "3.0")
        ]

        deb.Ubuntu.refresh_packages_list()

        build_packages = deb.Ubuntu.install_packages(["new-version=3.0"])

        assert build_packages == ["new-version=3.0"]
        assert fake_deb_run.mock_calls == [
            call(["apt-get", "update"]),
            call(
                [
                    "apt-get",
                    "--no-install-recommends",
                    "-y",
                    "-oDpkg::Use-Pty=0",
                    "--allow-downgrades",
                    "install",
                    "new-version=3.0",
                ],
                env={
                    "DEBIAN_FRONTEND": "noninteractive",
                    "DEBCONF_NONINTERACTIVE_SEEN": "true",
                    "DEBIAN_PRIORITY": "critical",
                },
                stdin=subprocess.DEVNULL,
            ),
        ]

    @pytest.mark.usefixtures("fake_all_packages_installed")
    def test_install_virtual_build_package(self, fake_apt_cache, fake_deb_run, mocker):
        mocker.patch("os.geteuid", return_value=0)
        fake_apt_cache.return_value.__enter__.return_value.get_packages_marked_for_installation.return_value = [
            ("resolved-virtual-package", "1.0")
        ]

        deb.Ubuntu.refresh_packages_list()

        build_packages = deb.Ubuntu.install_packages(["virtual-package"])

        assert build_packages == ["resolved-virtual-package=1.0"]
        assert fake_deb_run.mock_calls == [
            call(["apt-get", "update"]),
            call(
                [
                    "apt-get",
                    "--no-install-recommends",
                    "-y",
                    "-oDpkg::Use-Pty=0",
                    "--allow-downgrades",
                    "install",
                    "virtual-package",
                ],
                env={
                    "DEBIAN_FRONTEND": "noninteractive",
                    "DEBCONF_NONINTERACTIVE_SEEN": "true",
                    "DEBIAN_PRIORITY": "critical",
                },
                stdin=subprocess.DEVNULL,
            ),
        ]

    @pytest.mark.usefixtures("fake_all_packages_installed")
    def test_smart_terminal(
        self, fake_apt_cache, fake_deb_run, fake_dumb_terminal, mocker
    ):
        mocker.patch("os.geteuid", return_value=0)
        fake_dumb_terminal.return_value = False
        fake_apt_cache.return_value.__enter__.return_value.get_packages_marked_for_installation.return_value = [
            ("package", "1.0")
        ]

        deb.Ubuntu.refresh_packages_list()

        deb.Ubuntu.install_packages(["package"])

        assert fake_deb_run.mock_calls == [
            call(["apt-get", "update"]),
            call(
                [
                    "apt-get",
                    "--no-install-recommends",
                    "-y",
                    "-oDpkg::Use-Pty=0",
                    "--allow-downgrades",
                    "install",
                    "package",
                ],
                env={
                    "DEBIAN_FRONTEND": "noninteractive",
                    "DEBCONF_NONINTERACTIVE_SEEN": "true",
                    "DEBIAN_PRIORITY": "critical",
                },
                stdin=subprocess.DEVNULL,
            ),
        ]

    @pytest.mark.usefixtures("fake_all_packages_installed")
    def test_invalid_package_requested(self, fake_apt_cache, fake_deb_run, mocker):
        mocker.patch(
            "craft_parts.packages.deb._get_packages_marked_for_installation_apt_get",
            side_effect=subprocess.CalledProcessError(100, ["apt-get", "-s"]),
        )

        with pytest.raises(errors.BuildPackageNotFound):
            deb.Ubuntu.install_packages(["package-invalid"])

    @pytest.mark.usefixtures("fake_all_packages_installed")
    def test_broken_package_apt_install(self, fake_apt_cache, fake_deb_run, mocker):
        fake_apt_cache.return_value.__enter__.return_value.get_packages_marked_for_installation.return_value = [
            ("package", "1.0")
        ]
        mocker.patch("craft_parts.packages.deb.Ubuntu.refresh_packages_list")
        fake_deb_run.side_effect = CalledProcessError(100, "apt-get")

        with pytest.raises(errors.BuildPackagesNotInstalled) as raised:
            deb.Ubuntu.install_packages(["package=1.0"])
        assert raised.value.packages == ["package=1.0"]

    def test_refresh_packages_list(self, fake_deb_run, mocker):
        mocker.patch("os.geteuid", return_value=0)
        deb.Ubuntu.refresh_packages_list()

        assert fake_deb_run.mock_calls == [call(["apt-get", "update"])]

    def test_refresh_packages_list_fails(self, fake_deb_run, mocker):
        mocker.patch("os.geteuid", return_value=0)
        fake_deb_run.side_effect = CalledProcessError(
            returncode=1, cmd=["apt-get", "update"]
        )

        with pytest.raises(errors.PackageListRefreshError):
            deb.Ubuntu.refresh_packages_list()

        assert fake_deb_run.mock_calls == [call(["apt-get", "update"])]


@pytest.mark.parametrize(
    ("source_type", "pkgs"),
    [
        ("bzr", {"bzr"}),
        ("git", {"git"}),
        ("hg", {"mercurial"}),
        ("mercurial", {"mercurial"}),
        ("rpm2cpio", {"rpm2cpio"}),
        ("rpm", {"rpm"}),
        ("subversion", {"subversion"}),
        ("svn", {"subversion"}),
        ("tar", {"tar"}),
        ("deb", set()),
        ("whatever-unknown", set()),
    ],
)
def test_packages_for_source_type(source_type, pkgs):
    assert deb.Ubuntu.get_packages_for_source_type(source_type) == pkgs


@pytest.mark.parametrize("source_type", ["7z", "7zip"])
@pytest.mark.parametrize(
    ("version", "expected_pkg"),
    [
        ("20.04", "p7zip-full"),
        ("22.04", "p7zip-full"),
        ("24.04", "p7zip-full"),
        ("25.04", "7zip"),
        ("26.04", "7zip"),
    ],
)
def test_packages_for_sevenzip(
    mocker: MockerFixture, source_type: str, version: str, expected_pkg: str
):
    mocker.patch(
        "craft_parts.utils.os_utils.OsRelease.version_id", return_value=version
    )
    assert deb.Ubuntu.get_packages_for_source_type(source_type) == {expected_pkg}


@pytest.fixture
def fake_dpkg_query(mocker):
    def dpkg_query(*args, **kwargs):
        # dpkg-query -S file_path
        if args[0][2] == "/bin/bash":
            return b"bash: /bin/bash\n"

        if args[0][2] == "/bin/sh":
            return (
                b"diversion by dash from: /bin/sh\n"
                b"diversion by dash to: /bin/sh.distrib\n"
                b"dash: /bin/sh\n"
            )

        raise CalledProcessError(
            1,
            f"dpkg-query: no path found matching pattern {args[0][2]}",
        )

    mocker.patch("subprocess.check_output", side_effect=dpkg_query)


def test_extract_deb_name_version_keeps_architecture(mocker, tmpdir):
    deb_path = Path(tmpdir, "libc6-i386.deb")
    deb_path.touch()

    mock_check_output = mocker.patch(
        "subprocess.check_output",
        return_value=b"libc6:i386=2.39-0ubuntu8.6\n",
    )

    result = deb.Ubuntu._extract_deb_name_version(deb_path)

    assert result == "libc6:i386=2.39-0ubuntu8.6"
    assert mock_check_output.mock_calls == [
        call(
            [
                "dpkg-deb",
                "--show",
                "--showformat=${binary:Package}=${Version}",
                deb_path,
            ]
        )
    ]


class TestGetPackagesInBase:
    HARDCODED_BASES = ["core", "core16", "core18"]
    DPKG_BASES = ["core20", "core22", "core24"]
    # assuming core28+ bases are chiseled
    CHISELED_BASES = ["core26", "core28", "core30"]

    @pytest.mark.parametrize("base", HARDCODED_BASES)
    def test_hardcoded_bases(self, base):
        pkgs = [
            DebPackage.from_unparsed(p) for p in deb._DEFAULT_FILTERED_STAGE_PACKAGES
        ]
        assert deb.get_packages_in_base(base=base) == pkgs

    @pytest.mark.parametrize("base", DPKG_BASES)
    def test_package_list_from_dpkg_list(self, base, tmpdir, mocker):
        dpkg_list_path = Path(tmpdir, "dpkg.list")
        mocker.patch(
            "craft_parts.packages.deb._get_dpkg_list_path", return_value=dpkg_list_path
        )
        with dpkg_list_path.open("w") as dpkg_list_file:
            dpkg_list_file.write(
                textwrap.dedent(
                    """\
            Desired=Unknown/Install/Remove/Purge/Hold
            | Status=Not/Inst/Conf-files/Unpacked/halF-conf/Half-inst/trig-aWait/Trig-pend
            |/ Err?=(none)/Reinst-required (Status,Err: uppercase=bad)
            ||/ Name                          Version                    Architecture Description
            +++-=============================-==========================-============-===========
            ii  adduser                       3.118ubuntu1               all          add and rem
            ii  apparmor                      2.13.3-7ubuntu2            amd64        user-space
            ii  apt                           2.0.1                      amd64        commandline
            ii  base-files                    11ubuntu4                  amd64        Debian base
            ii  base-passwd                   3.5.47                     amd64        Debian base
            ii  zlib1g:amd64                  1:1.2.11.dfsg-2ubuntu1     amd64        compression
            """
                ),
            )

        assert deb.get_packages_in_base(base=base) == [
            DebPackage("adduser"),
            DebPackage("apparmor"),
            DebPackage("apt"),
            DebPackage("base-files"),
            DebPackage("base-passwd"),
            DebPackage("zlib1g", arch="amd64"),
        ]

    @pytest.mark.parametrize("base", DPKG_BASES)
    def test_package_empty_list_no_manifests(self, base, tmp_path, mock_logger, mocker):
        """Return an empty list if there is no dpkg list or chisel manifest."""
        mocker.patch(
            "craft_parts.packages.deb._get_dpkg_list_path",
            return_value=tmp_path / "dpkg.list",
        )
        mocker.patch(
            "craft_parts.packages.deb._get_chisel_manifest_path",
            return_value=tmp_path / "manifest.wall",
        )

        assert deb.get_packages_in_base(base=base) == []
        assert mock_logger.debug.mock_calls == [
            call(
                "Skipping stage package filtering: no package manifest found for base %r.",
                base,
            )
        ]

    def test_package_list_from_chisel_manifest(self, tmp_path, mocker):
        manifest_path = tmp_path / "manifest.wall"
        # a few lines from core26's manifest
        entries = textwrap.dedent(
            """
            {"jsonwall":"1.0","schema":"1.0","count":16092}
            {"kind":"content","slice":"base-files_bin","path":"/bin"}
            {"kind":"content","slice":"base-files_bin","path":"/sbin"}
            {"kind":"content","slice":"base-files_bin","path":"/usr/bin/"}
            {"kind":"content","slice":"base-files_bin","path":"/usr/sbin/"}
            {"kind":"package","name":"base-files","version":"14ubuntu5","sha256":"cf62a9888dd4c3526856b9e9696062e7c9a84784abc5de06a426578aa33464f4","arch":"amd64"}
            {"kind":"package","name":"bash","version":"5.3-2ubuntu1","sha256":"82d4aba3490578089d399921bf6444ad848468a23f2cb37262625b28e3615a76","arch":"amd64"}
            {"kind":"path","path":"/bin","mode":"0777","slices":["base-files_bin"],"link":"usr/bin"}
            {"kind":"path","path":"/etc/","mode":"0755","slices":["base-files_etc"]}
            """
        ).encode()
        cctx = zstandard.ZstdCompressor()
        manifest_path.write_bytes(cctx.compress(entries))
        mocker.patch(
            "craft_parts.packages.deb._get_dpkg_list_path",
            return_value=tmp_path / "dpkg.list",
        )
        mocker.patch(
            "craft_parts.packages.deb._get_chisel_manifest_path",
            return_value=manifest_path,
        )

        packages = deb.get_packages_in_base(base="core26")

        assert packages == [
            DebPackage("base-files"),
            DebPackage("bash"),
        ]

    @pytest.mark.parametrize(
        ("entry", "package"),
        [
            pytest.param(
                '{"kind":"package","name":123}',
                123,
                id="package-name-is-int",
            ),
            pytest.param(
                '{"kind":"package"}',
                None,
                id="package-name-missing",
            ),
        ],
    )
    def test_chisel_manifest_ignore_invalid_packages(
        self, tmp_path, mock_logger, mocker, entry, package
    ):
        """Skip invalid package entries."""
        manifest_path = tmp_path / "manifest.wall"
        entries = textwrap.dedent(
            """
            {"jsonwall":"1.0","schema":"1.0","count":16092}
            {"kind":"package","name":"base-files","version":"14ubuntu5","sha256":"deadbeef"}
            """
            + entry
        ).encode()
        cctx = zstandard.ZstdCompressor()
        manifest_path.write_bytes(cctx.compress(entries))
        mocker.patch(
            "craft_parts.packages.deb._get_dpkg_list_path",
            return_value=tmp_path / "dpkg.list",
        )
        mocker.patch(
            "craft_parts.packages.deb._get_chisel_manifest_path",
            return_value=manifest_path,
        )

        packages = deb.get_packages_in_base(base="core26")

        assert packages == [DebPackage("base-files")]
        assert mock_logger.debug.mock_calls[-1] == call(
            "Ignoring package entry with invalid name: %r",
            package,
        )

    @pytest.mark.parametrize(
        "manifest_bytes",
        [
            pytest.param(
                b"invalid data",
                id="invalid-zstd",
            ),
            pytest.param(
                zstandard.ZstdCompressor().compress(b"not json\n"),
                id="invalid-json",
            ),
        ],
    )
    def test_chisel_manifest_error(self, tmp_path, mocker, manifest_bytes: bytes):
        """Error if the manifest can't be decompressed or parsed."""
        manifest_path = tmp_path / "manifest.wall"
        manifest_path.write_bytes(manifest_bytes)
        mocker.patch(
            "craft_parts.packages.deb._get_dpkg_list_path",
            return_value=tmp_path / "dpkg.list",
        )
        mocker.patch(
            "craft_parts.packages.deb._get_chisel_manifest_path",
            return_value=manifest_path,
        )

        with pytest.raises(errors.BaseManifestError):
            deb.get_packages_in_base(base="core26")


class TestStagePackagesFilters:
    def setup_method(self):
        callbacks.unregister_all()
        packages.Repository.stage_packages_filters = None

    def teardown_class(self):
        callbacks.unregister_all()
        packages.Repository.stage_packages_filters = None

    def test_fetch_stage_packages_with_filtering(
        self, mocker, tmpdir, fake_apt_cache, fake_deb_run
    ):
        mocker.patch("os.geteuid", return_value=0)
        callbacks.register_stage_packages_filter(lambda x: ["base-pkg-1"])
        callbacks.register_stage_packages_filter(lambda x: ["base-pkg-2", "base-pkg-3"])

        # this is set in the execution prologue
        project_info = ProjectInfo(application_name="test", cache_dir=tmpdir)
        packages.Repository.stage_packages_filters = (
            callbacks.get_stage_packages_filters(project_info)
        )

        stage_cache_path, debs_path = deb.get_cache_dirs(tmpdir)
        fake_package = debs_path / "fake-package_1.0_all.deb"
        fake_package.touch()
        fake_apt_cache.return_value.__enter__.return_value.fetch_archives.return_value = [
            ("fake-package", "1.0", fake_package)
        ]

        fetched_packages = deb.Ubuntu.fetch_stage_packages(
            cache_dir=tmpdir,
            package_names=["fake-package"],
            stage_packages_path=Path(tmpdir),
            base="core",
            arch="amd64",
        )

        # pylint: disable=unnecessary-dunder-call

        assert fake_deb_run.mock_calls == [call(["apt-get", "update"])]
        assert fake_apt_cache.mock_calls == [
            call(stage_cache=stage_cache_path, stage_cache_arch="amd64"),
            call().__enter__(),
            call().__enter__().mark_packages(["fake-package"]),
            call()
            .__enter__()
            .unmark_packages({"base-pkg-1", "base-pkg-2", "base-pkg-3"}),
            call().__enter__().fetch_archives(debs_path),
            call().__exit__(None, None, None),
        ]

        # pylint: enable=unnecessary-dunder-call

        assert fetched_packages == ["fake-package=1.0"]


def test_get_filtered_stage_package_restricts_core20_ignore_filter(mocker):
    mock_get_packages_in_base = mocker.patch.object(deb, "get_packages_in_base")
    mock_get_packages_in_base.return_value = [
        DebPackage(name="foo"),
        DebPackage(name="foo2"),
        DebPackage(name="python3-attr"),
        DebPackage(name="python3-blinker"),
        DebPackage(name="python3-certifi"),
        DebPackage(name="python3-cffi-backend"),
        DebPackage(name="python3-chardet"),
        DebPackage(name="python3-configobj"),
        DebPackage(name="python3-cryptography"),
        DebPackage(name="python3-idna"),
        DebPackage(name="python3-importlib-metadata"),
        DebPackage(name="python3-jinja2"),
        DebPackage(name="python3-json-pointer"),
        DebPackage(name="python3-jsonpatch"),
        DebPackage(name="python3-jsonschema"),
        DebPackage(name="python3-jwt"),
        DebPackage(name="python3-lib2to3"),
        DebPackage(name="python3-markupsafe"),
        DebPackage(name="python3-more-itertools"),
        DebPackage(name="python3-netifaces"),
        DebPackage(name="python3-oauthlib"),
        DebPackage(name="python3-pyrsistent"),
        DebPackage(name="python3-pyudev"),
        DebPackage(name="python3-requests"),
        DebPackage(name="python3-requests-unixsocket"),
        DebPackage(name="python3-serial"),
        DebPackage(name="python3-six"),
        DebPackage(name="python3-urllib3"),
        DebPackage(name="python3-urwid"),
        DebPackage(name="python3-yaml"),
        DebPackage(name="python3-zipp"),
    ]

    filtered_names = deb._get_filtered_stage_package_names(
        base="core20",
        package_list=[],
        base_package_names=None,
    )

    assert filtered_names == {"foo", "foo2"}


def test_get_filtered_stage_package_empty_ignore_filter(mocker):
    mock_get_packages_in_base = mocker.patch.object(deb, "get_packages_in_base")
    mock_get_packages_in_base.return_value = [
        DebPackage(name="some-base-pkg"),
        DebPackage(name="some-other-base-pkg"),
    ]

    filtered_names = deb._get_filtered_stage_package_names(
        base="core00",
        package_list=[],
        base_package_names=None,
    )

    assert filtered_names == {"some-base-pkg", "some-other-base-pkg"}


def test_get_filtered_stage_package_core24(mocker):
    mock_get_packages_in_base = mocker.patch.object(deb, "get_packages_in_base")
    mock_get_packages_in_base.return_value = [
        DebPackage(name="some-package"),
        DebPackage(name="python3-cffi"),
        DebPackage(name="python3-cffi-backend"),
        DebPackage(name="python3-jsonschema"),
        DebPackage(name="python3-attr"),
    ]

    filtered_names = deb._get_filtered_stage_package_names(
        base="core24",
        package_list=[
            DebPackage(name="python3-cffi"),
            DebPackage(name="python3-jsonschema"),
        ],
        base_package_names=None,
    )

    # python3-cffi-backend and python3-attr must NOT be on the list of filtered
    # names, even though they are present in the core24 base.
    assert filtered_names == {"some-package"}


@pytest.mark.parametrize(
    ("side_effect", "message"),
    [
        pytest.param(
            PermissionError, "Cannot chown '{}' to '_apt'", id="PermissionError"
        ),
        pytest.param(LookupError, "Cannot chown '{}' to '_apt'", id="LookupError"),
        pytest.param(None, "Set ownership of '{}' to '_apt'", id="happy-path"),
    ],
)
@pytest.mark.usefixtures("fake_deb_run")
def test_chown_stage_packages(
    mocker: MockerFixture,
    tmp_path: Path,
    fake_apt_cache: Mock,
    caplog: pytest.LogCaptureFixture,
    side_effect: Exception | None,
    message: str,
) -> None:
    """Ensure an attempt is made to set file ownership permissions for the stage packages cache."""
    caplog.set_level(logging.DEBUG)
    mocker.patch("os.geteuid", return_value=0)

    mock_chown = mocker.patch("shutil.chown", side_effect=side_effect)

    _, deb_cache_dir = deb.get_cache_dirs(tmp_path)
    fake_package = deb_cache_dir / "fake-package_1.0_all.deb"
    fake_package.touch()
    fake_apt_cache.return_value.__enter__.return_value.fetch_archives.return_value = [
        ("fake-package", "1.0", fake_package)
    ]

    deb.Ubuntu.fetch_stage_packages(
        cache_dir=tmp_path,
        package_names=["fake-package"],
        stage_packages_path=tmp_path,
        base="core",
        arch="amd64",
    )

    # Make sure chown was called properly
    mock_chown.assert_called_once_with(deb_cache_dir, user="_apt")
    assert message.format(deb_cache_dir) in caplog.text


def test_dpkg_installed_version_nonzero_returncode(monkeypatch):
    def fake_run(*args, **kwargs):
        return CompletedProcess(
            args=["dpkg-query"], returncode=1, stdout="", stderr="nope"
        )

    monkeypatch.setattr(subprocess, "run", fake_run)
    assert _dpkg_installed_version("bash") is None


def test_dpkg_installed_version_empty_stdout(monkeypatch):
    def fake_run(*args, **kwargs):
        return CompletedProcess(
            args=["dpkg-query"], returncode=0, stdout="\n", stderr=""
        )

    monkeypatch.setattr(subprocess, "run", fake_run)
    assert _dpkg_installed_version("bash") is None


@pytest.mark.parametrize(
    ("status", "expected"),
    [
        ("install ok installed", "5.2.15-2ubuntu1"),
        ("hold ok installed", "5.2.15-2ubuntu1"),
        ("deinstall ok config-files", None),
    ],
)
def test_dpkg_installed_version_status(monkeypatch, status, expected):
    def fake_run(*args, **kwargs):
        out = f"{status}\t5.2.15-2ubuntu1\n"
        return CompletedProcess(
            args=["dpkg-query"], returncode=0, stdout=out, stderr=""
        )

    monkeypatch.setattr(subprocess, "run", fake_run)
    assert _dpkg_installed_version("bash") == expected


def test_get_packages_marked_for_installation_apt_get_uses_simulate(monkeypatch):
    def fake_run(cmd, check, capture_output, text):
        assert cmd[:2] == ["apt-get", "--simulate"]
        assert "--no-install-recommends" in cmd
        assert check is True
        assert capture_output is True
        assert text is True
        return CompletedProcess(
            args=cmd,
            returncode=0,
            stdout="Inst package (1.0 Ubuntu:24.04/noble [amd64])\n",
            stderr="",
        )

    monkeypatch.setattr(subprocess, "run", fake_run)

    assert _get_packages_marked_for_installation_apt_get(["package"]) == [
        ("package", "1.0")
    ]


def test_get_packages_marked_for_installation_apt_get_includes_recommends(
    monkeypatch,
):
    def fake_run(cmd, check, capture_output, text):
        assert cmd[:2] == ["apt-get", "--simulate"]
        assert "--no-install-recommends" not in cmd
        assert check is True
        assert capture_output is True
        assert text is True
        return CompletedProcess(
            args=cmd,
            returncode=0,
            stdout="Inst package (1.0 Ubuntu:24.04/noble [amd64])\n",
            stderr="",
        )

    monkeypatch.setattr(subprocess, "run", fake_run)

    assert _get_packages_marked_for_installation_apt_get(
        ["package"], include_recommends=True
    ) == [("package", "1.0")]


def test_get_packages_marked_for_installation_apt_get_parses_upgrade(monkeypatch):
    def fake_run(cmd, check, capture_output, text):
        return CompletedProcess(
            args=cmd,
            returncode=0,
            stdout=(
                "Inst systemd [255.4-1ubuntu8.14] "
                "(255.4-1ubuntu8.15 Ubuntu:24.04/noble-updates [amd64])\n"
            ),
            stderr="",
        )

    monkeypatch.setattr(subprocess, "run", fake_run)

    assert _get_packages_marked_for_installation_apt_get(["systemd"]) == [
        ("systemd", "255.4-1ubuntu8.15")
    ]


def test_get_apt_get_error_package_uses_package_reported_by_apt_get():
    err = subprocess.CalledProcessError(
        100,
        ["apt-get", "--simulate", "install"],
        stderr="E: Unable to locate package missing-package\n",
    )

    assert (
        _get_apt_get_error_package(["valid-package", "missing-package"], err)
        == "missing-package"
    )


@pytest.mark.parametrize("reported_package", ["libdbus-1-3", "python3-dbus"])
def test_get_apt_get_error_package_does_not_match_package_name_substring(
    reported_package,
):
    err = subprocess.CalledProcessError(
        100,
        ["apt-get", "--simulate", "install"],
        stderr=f"E: Unable to locate package {reported_package}\n",
    )

    assert (
        _get_apt_get_error_package(["dbus", reported_package], err) == reported_package
    )


def test_get_apt_get_error_package_falls_back_to_first_package_name():
    err = subprocess.CalledProcessError(
        100,
        ["apt-get", "--simulate", "install"],
        stderr="E: Something went wrong\n",
    )

    assert (
        _get_apt_get_error_package(["fallback-package=1.0"], err) == "fallback-package"
    )


def test_get_installed_packages_uses_dpkg_query_when_available(monkeypatch):
    def fake_check_output(cmd, text=False, stderr=None):
        assert cmd[:2] == ["dpkg-query", "-W"]
        return (
            "bash\tinstall ok installed\t5.2.15-2ubuntu1\n"
            "grep\thold ok installed\t3.11-4build1\n"
            "coreutils\tinstall ok installed\t9.4-3ubuntu6\n"
            "bash\tinstall ok installed\t5.2.15-2ubuntu1\n"
            "removed\tdeinstall ok config-files\t1.0\n"
            "\n"
        )

    monkeypatch.setattr(subprocess, "check_output", fake_check_output)

    pkgs = Ubuntu.get_installed_packages()
    assert pkgs == [
        "bash=5.2.15-2ubuntu1",
        "coreutils=9.4-3ubuntu6",
        "grep=3.11-4build1",
    ]


def test_get_installed_packages_dpkg_query_ignores_malformed_lines(monkeypatch):
    def fake_check_output(cmd, text=False, stderr=None):
        assert cmd[:2] == ["dpkg-query", "-W"]
        # Missing fields / wrong separators should be ignored.
        return (
            "bash install ok installed 5.2\n"
            "ok\tinstall ok installed\t1.2.3\n"
            "nover\tinstall ok installed\t\n"
        )

    monkeypatch.setattr(subprocess, "check_output", fake_check_output)

    pkgs = Ubuntu.get_installed_packages()
    assert pkgs == ["ok=1.2.3"]


def test_get_installed_packages_fallback_parses_dpkg_status_and_flushes_last_stanza(
    monkeypatch, tmp_path
):
    # Force dpkg-query path to fail
    def boom(*a, **kw):
        raise subprocess.CalledProcessError(1, "dpkg-query")

    monkeypatch.setattr(subprocess, "check_output", boom)

    # Fake /var/lib/dpkg/status with NO trailing blank line on last stanza
    status = (
        "Package: aaa\n"
        "Status: install ok installed\n"
        "Version: 1.0\n"
        "\n"
        "Package: zzz\n"
        "Status: install ok installed\n"
        "Version: 9.9\n"
    )
    fake_status = tmp_path / "status"
    fake_status.write_text(status, encoding="utf-8")

    # Redirect Path('/var/lib/dpkg/status') to our temp file
    real_path = Path

    def fake_path(p):
        if p == "/var/lib/dpkg/status":
            return fake_status
        return real_path(p)

    monkeypatch.setattr("craft_parts.packages.deb.Path", fake_path)

    pkgs = Ubuntu.get_installed_packages()
    assert pkgs == ["aaa=1.0", "zzz=9.9"]


def test_get_installed_packages_fallback_ignores_not_installed(monkeypatch, tmp_path):
    def boom(*a, **kw):
        raise subprocess.CalledProcessError(1, "dpkg-query")

    monkeypatch.setattr(subprocess, "check_output", boom)

    status = (
        "Package: keep\n"
        "Status: install ok installed\n"
        "Version: 2.0\n"
        "\n"
        "Package: held\n"
        "Status: hold ok installed\n"
        "Version: 3.0\n"
        "\n"
        "Package: gone\n"
        "Status: deinstall ok config-files\n"
        "Version: 1.0\n"
        "\n"
    )
    fake_status = tmp_path / "status"
    fake_status.write_text(status, encoding="utf-8")

    real_path = Path

    def fake_path(p):
        if p == "/var/lib/dpkg/status":
            return fake_status
        return real_path(p)

    monkeypatch.setattr("craft_parts.packages.deb.Path", fake_path)

    pkgs = Ubuntu.get_installed_packages()
    assert pkgs == ["held=3.0", "keep=2.0"]


def test_install_packages_already_satisfied_uses_empty_marked_manifest(
    fake_deb_run, mocker
):
    """Use the simulated marked set even when requested packages are satisfied."""
    mark_packages = mocker.patch(
        "craft_parts.packages.deb._get_packages_marked_for_installation_apt_get",
        return_value=[],
    )
    get_versions = mocker.patch(
        "craft_parts.packages.deb.Ubuntu._get_installed_package_versions",
        return_value=[],
    )
    mocker.patch(
        "craft_parts.packages.deb.Ubuntu._check_if_all_packages_installed",
        return_value=True,
    )

    build_packages = deb.Ubuntu.install_packages(["package"])

    mark_packages.assert_called_once_with(["package"], include_recommends=False)
    get_versions.assert_called_once_with([])
    fake_deb_run.assert_not_called()
    assert build_packages == []


def test_install_packages_host_path_uses_marked_packages_for_manifest(
    fake_deb_run, mocker
):
    mark_packages = mocker.patch(
        "craft_parts.packages.deb._get_packages_marked_for_installation_apt_get",
        return_value=[("package", "1.0")],
    )
    get_versions = mocker.patch(
        "craft_parts.packages.deb.Ubuntu._get_installed_package_versions",
        return_value=["package=1.0"],
    )
    mocker.patch(
        "craft_parts.packages.deb.Ubuntu._check_if_all_packages_installed",
        return_value=True,
    )

    build_packages = deb.Ubuntu.install_packages(["package"])

    mark_packages.assert_called_once_with(["package"], include_recommends=False)
    get_versions.assert_called_once_with(["package"])
    fake_deb_run.assert_not_called()
    assert build_packages == ["package=1.0"]


def test_refresh_called_before_mark(mocker: MockerFixture) -> None:
    """Refresh the apt index before packages are resolved for installation."""
    call_order: list[str] = []

    def record_refresh() -> None:
        call_order.append("refresh")

    def record_mark(
        _package_names: list[str], *, include_recommends: bool = False
    ) -> list[tuple[str, str]]:
        assert include_recommends is False
        call_order.append("mark")
        return []

    mocker.patch.object(
        deb.Ubuntu,
        "_check_if_all_packages_installed",
        return_value=False,
    )
    mocker.patch.object(
        deb.Ubuntu,
        "refresh_packages_list",
        side_effect=record_refresh,
    )
    mocker.patch(
        "craft_parts.packages.deb._get_packages_marked_for_installation_apt_get",
        side_effect=record_mark,
    )
    mocker.patch.object(deb.Ubuntu, "_install_packages")
    mocker.patch.object(
        deb.Ubuntu,
        "_get_installed_package_versions",
        return_value=[],
    )

    deb.Ubuntu.install_packages(["foo"])

    assert call_order == ["refresh", "mark"]


def test_refresh_not_called_when_disabled(mocker: MockerFixture) -> None:
    """Do not refresh the apt index when cache refresh is disabled."""
    mock_refresh = mocker.patch.object(deb.Ubuntu, "refresh_packages_list")

    mocker.patch.object(
        deb.Ubuntu,
        "_check_if_all_packages_installed",
        return_value=False,
    )
    mock_mark = mocker.patch(
        "craft_parts.packages.deb._get_packages_marked_for_installation_apt_get",
        return_value=[],
    )
    mocker.patch.object(deb.Ubuntu, "_install_packages")
    mocker.patch.object(
        deb.Ubuntu,
        "_get_installed_package_versions",
        return_value=[],
    )

    deb.Ubuntu.install_packages(["foo"], refresh_package_cache=False)

    mock_refresh.assert_not_called()
    mock_mark.assert_called_once_with(["foo"], include_recommends=False)


def test_install_packages_skips_install_when_nothing_marked(
    fake_deb_run, mocker: MockerFixture
) -> None:
    """Skip apt-get install when simulation marks no packages (e.g. satisfied virtual package)."""
    mocker.patch.object(
        deb.Ubuntu,
        "_check_if_all_packages_installed",
        return_value=False,
    )
    mocker.patch.object(deb.Ubuntu, "refresh_packages_list")
    mocker.patch(
        "craft_parts.packages.deb._get_packages_marked_for_installation_apt_get",
        return_value=[],
    )

    build_packages = deb.Ubuntu.install_packages(["p7zip-full"])

    assert build_packages == []
    fake_deb_run.assert_not_called()


class TestIncludeRecommends:
    def test_download_with_recommends(self, fake_deb_run):
        deb.Ubuntu.download_packages(["pkg"], include_recommends=True)
        assert "--no-install-recommends" not in fake_deb_run.mock_calls[-1].args[0]

    def test_download_with_recommends_default(self, fake_deb_run):
        deb.Ubuntu.download_packages(["pkg"])
        assert "--no-install-recommends" in fake_deb_run.mock_calls[-1].args[0]

    def test_install_with_recommends(self, fake_deb_run, mocker):
        mocker.patch(
            "craft_parts.packages.deb.Ubuntu._check_if_all_packages_installed",
            return_value=False,
        )
        mocker.patch(
            "craft_parts.packages.deb._get_packages_marked_for_installation_apt_get",
            return_value=[("pkg", "1.0")],
        )
        mocker.patch(
            "craft_parts.packages.deb.Ubuntu._get_installed_package_versions",
            return_value=["pkg=1.0"],
        )
        mocker.patch("craft_parts.packages.deb.Ubuntu.refresh_packages_list")

        deb.Ubuntu.install_packages(["pkg"], include_recommends=True)

        assert "--no-install-recommends" not in fake_deb_run.mock_calls[-1].args[0]

    def test_install_with_recommends_default(self, fake_deb_run, mocker):
        mocker.patch(
            "craft_parts.packages.deb.Ubuntu._check_if_all_packages_installed",
            return_value=False,
        )
        mocker.patch(
            "craft_parts.packages.deb._get_packages_marked_for_installation_apt_get",
            return_value=[("pkg", "1.0")],
        )
        mocker.patch(
            "craft_parts.packages.deb.Ubuntu._get_installed_package_versions",
            return_value=["pkg=1.0"],
        )
        mocker.patch("craft_parts.packages.deb.Ubuntu.refresh_packages_list")

        deb.Ubuntu.install_packages(["pkg"])

        assert "--no-install-recommends" in fake_deb_run.mock_calls[-1].args[0]
