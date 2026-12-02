# -*- Mode:Python; indent-tabs-mode:nil; tab-width:4 -*-
#
# Copyright 2017-2021 Canonical Ltd.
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

import subprocess
from pathlib import Path

import pytest
import requests
from craft_parts.packages import errors, snaps
from requests import Response, exceptions

# pylint: disable=missing-class-docstring


class TestSnapPackageNormalization:
    @pytest.mark.parametrize(
        ("snap", "expected_channel"),
        [
            ("fake-snap", ""),
            ("fake-snap@stable", "latest/stable"),
            ("fake-snap@beta", "latest/beta"),
            ("fake-snap@candidate", "latest/candidate"),
            ("fake-snap@edge", "latest/edge"),
            ("fake-snap@beta/branch", "latest/beta/branch"),
            ("fake-snap@betamax/stable", "betamax/stable"),
            ("fake-snap@edge2/stable", "edge2/stable"),
            ("fake-snap@stable-track/candidate", "stable-track/candidate"),
            ("fake-snap@edge/branch", "latest/edge/branch"),
            ("fake-snap@track/candidate/branch", "track/candidate/branch"),
        ],
    )
    def test_normalization(self, snap, expected_channel):
        snap_pkg = snaps.SnapPackage(snap)
        assert snap_pkg.channel == expected_channel

    # Tests for _get_parsed_snap with @ and / separators.

    @pytest.mark.parametrize(
        ("snap", "expected_name", "expected_channel"),
        [
            # No channel
            ("curl", "curl", ""),
            # New "@" separator
            ("curl@latest/stable", "curl", "latest/stable"),
            ("curl@stable", "curl", "stable"),
            ("curl@1.17/stable", "curl", "1.17/stable"),
            # Legacy "/" separator (backwards compatible)
            ("curl/latest/stable", "curl", "latest/stable"),
            ("curl/stable", "curl", "stable"),
            ("curl/1.17/stable", "curl", "1.17/stable"),
        ],
    )
    def test_parsed(self, snap, expected_name, expected_channel):
        name, channel = snaps._get_parsed_snap(snap)
        assert name == expected_name
        assert channel == expected_channel

    @pytest.mark.parametrize(
        "snap",
        [
            "curl @ latest/stable",
            "curl@ latest/stable",
            "curl @latest/stable",
            "curl / latest/stable",
            "curl/ latest/stable",
            "curl /latest/stable",
        ],
    )
    def test_parsed_rejects_padding(self, snap):
        with pytest.raises(errors.SnapInvalidFormat):
            snaps._get_parsed_snap(snap)


class TestSnapPackageCurrentChannel:
    def assert_channels(self, *, snap, installed_snaps, expected, fake_snapd):
        fake_snapd.snaps_result = installed_snaps
        snap_pkg = snaps.SnapPackage(snap)
        assert snap_pkg.get_current_channel() == expected

    def test_risk(self, fake_snapd):
        self.assert_channels(
            snap="fake-snap-stable/stable",
            installed_snaps=[{"name": "fake-snap-stable", "channel": "stable"}],
            expected="latest/stable",
            fake_snapd=fake_snapd,
        )

    def test_risk_new_separator(self, fake_snapd):
        self.assert_channels(
            snap="fake-snap-stable@stable",
            installed_snaps=[{"name": "fake-snap-stable", "channel": "stable"}],
            expected="latest/stable",
            fake_snapd=fake_snapd,
        )

    def test_track_risk(self, fake_snapd):
        self.assert_channels(
            snap="fake-snap-stable/latest/stable",
            installed_snaps=[{"name": "fake-snap-stable", "channel": "stable"}],
            expected="latest/stable",
            fake_snapd=fake_snapd,
        )

    def test_track_risk_branch(self, fake_snapd):
        self.assert_channels(
            snap="fake-snap-branch/candidate/branch",
            installed_snaps=[
                {"name": "fake-snap-branch", "channel": "candidate/branch"}
            ],
            expected="latest/candidate/branch",
            fake_snapd=fake_snapd,
        )

    def test_tracking_channel_preferred_when_channel_empty(self, fake_snapd):
        self.assert_channels(
            snap="fake-snap-stable@latest/stable",
            installed_snaps=[
                {
                    "name": "fake-snap-stable",
                    "channel": "",
                    "tracking-channel": "latest/stable",
                }
            ],
            expected="latest/stable",
            fake_snapd=fake_snapd,
        )


class TestPackageIsInstalled:
    def assert_installed(self, snap, installed_snaps, expected, fake_snapd):
        fake_snapd.snaps_result = installed_snaps
        snap_pkg = snaps.SnapPackage(snap)
        assert snap_pkg.installed is expected
        assert snaps.SnapPackage.is_snap_installed(snap) is expected

    def test_default(self, fake_snapd):
        self.assert_installed(
            snap="fake-snap-stable",
            installed_snaps=[{"name": "fake-snap-stable", "channel": "stable"}],
            expected=True,
            fake_snapd=fake_snapd,
        )

    def test_track_risk(self, fake_snapd):
        self.assert_installed(
            snap="fake-snap-stable/latest/stable",
            installed_snaps=[{"name": "fake-snap-stable", "channel": "stable"}],
            expected=True,
            fake_snapd=fake_snapd,
        )

    def test_default_not_installed(self, fake_snapd):
        self.assert_installed(
            snap="missing-snap",
            installed_snaps=[],
            expected=False,
            fake_snapd=fake_snapd,
        )

    def test_track_risk_not_installed(self, fake_snapd):
        self.assert_installed(
            snap="missing-snap/latest/stable",
            installed_snaps=[],
            expected=False,
            fake_snapd=fake_snapd,
        )


class TestPackageIsInStore:
    def assert_in_store(self, snap, find_result, expected, fake_snapd):
        fake_snapd.find_result = find_result
        snap_pkg = snaps.SnapPackage(snap)
        assert snap_pkg.in_store is expected

    def test_default(self, fake_snapd):
        self.assert_in_store(
            snap="fake-snap",
            find_result=[{"fake-snap": "dummy"}],
            expected=True,
            fake_snapd=fake_snapd,
        )

    def test_track_risk(self, fake_snapd):
        self.assert_in_store(
            snap="fake-snap/latest/stable",
            find_result=[{"fake-snap": "dummy"}],
            expected=True,
            fake_snapd=fake_snapd,
        )

    def test_default_not_in_store(self, fake_snapd):
        self.assert_in_store(
            snap="missing-snap", find_result=[], expected=False, fake_snapd=fake_snapd
        )

    def test_track_risk_not_in_store(self, fake_snapd):
        self.assert_in_store(
            snap="missing-snap/latest/stable",
            find_result=[],
            expected=False,
            fake_snapd=fake_snapd,
        )


class TestSnapPackageIsClassic:
    def assert_classic(self, snap, find_result, expected, fake_snapd):
        fake_snapd.find_result = find_result
        snap_pkg = snaps.SnapPackage(snap)
        assert snap_pkg.is_classic() is expected

    def test_classic(self, fake_snapd):
        self.assert_classic(
            snap="fake-snap/classic/stable",
            find_result=[
                {
                    "fake-snap": {
                        "channels": {"classic/stable": {"confinement": "classic"}}
                    }
                }
            ],
            expected=True,
            fake_snapd=fake_snapd,
        )

    def test_strict(self, fake_snapd):
        self.assert_classic(
            snap="fake-snap/strict/stable",
            find_result=[
                {
                    "fake-snap": {
                        "channels": {"strict/stable": {"confinement": "strict"}}
                    }
                }
            ],
            expected=False,
            fake_snapd=fake_snapd,
        )

    def test_devmode(self, fake_snapd):
        self.assert_classic(
            snap="fake-snap/devmode/stable",
            find_result=[
                {
                    "fake-snap": {
                        "channels": {"devmode/stable": {"confinement": "devmode"}}
                    }
                }
            ],
            expected=False,
            fake_snapd=fake_snapd,
        )


class TestSnapPackageIsValid:
    def assert_valid(self, snap, find_result, expected, fake_snapd):
        fake_snapd.find_result = find_result
        snap_pkg = snaps.SnapPackage(snap)
        assert snap_pkg.is_valid() is expected
        assert snaps.SnapPackage.is_valid_snap(snap) is expected

    def test_default(self, fake_snapd):
        self.assert_valid(
            snap="fake-snap",
            find_result=[
                {
                    "fake-snap": {
                        "channels": {"latest/stable": {"confinement": "strict"}}
                    }
                }
            ],
            expected=True,
            fake_snapd=fake_snapd,
        )

    def test_track_risk(self, fake_snapd):
        self.assert_valid(
            snap="fake-snap/strict/stable",
            find_result=[
                {
                    "fake-snap": {
                        "channels": {"strict/stable": {"confinement": "strict"}}
                    }
                }
            ],
            expected=True,
            fake_snapd=fake_snapd,
        )

    def test_invalid_track(self, fake_snapd):
        self.assert_valid(
            snap="fake-snap/non-existent/edge",
            find_result=[
                {
                    "fake-snap": {
                        "channels": {"strict/stable": {"confinement": "strict"}}
                    }
                }
            ],
            expected=False,
            fake_snapd=fake_snapd,
        )

    def test_missing_snap(self, fake_snapd):
        self.assert_valid(
            snap="missing-snap", find_result=[], expected=False, fake_snapd=fake_snapd
        )

    def test_installed(self):
        snap_pkg = snaps.SnapPackage("fake-snap/strict/stable/branch")
        snap_pkg.get_local_snap_info = lambda: {"channel": "strict/stable/branch"}
        assert snap_pkg.is_valid()

    def test_installed_stable(self):
        snap_pkg = snaps.SnapPackage("fake-snap")
        snap_pkg.get_local_snap_info = lambda: {"channel": "stable"}
        assert snap_pkg.is_valid()

    def test_404(self, fake_snapd):
        fake_snapd.find_code = 404
        self.assert_valid(
            snap="missing-snap", find_result=[], expected=False, fake_snapd=fake_snapd
        )


@pytest.mark.usefixtures("new_dir")
class TestSnapPackageLifecycle:
    def test_install_classic(self, fake_snapd, fake_snap_command):
        fake_snapd.find_result = [
            {"fake-snap": {"channels": {"classic/stable": {"confinement": "classic"}}}}
        ]

        snap_pkg = snaps.SnapPackage("fake-snap/classic/stable")
        snap_pkg.install()
        assert fake_snap_command.calls == [
            [
                "snap",
                "install",
                "fake-snap",
                "--channel",
                "classic/stable",
                "--classic",
            ],
        ]

    def test_install_non_classic(self, fake_snapd, fake_snap_command):
        fake_snapd.find_result = [
            {"fake-snap": {"channels": {"strict/stable": {"confinement": "strict"}}}}
        ]

        snap_pkg = snaps.SnapPackage("fake-snap/strict/stable")
        snap_pkg.install()
        assert fake_snap_command.calls == [
            [
                "snap",
                "install",
                "fake-snap",
                "--channel",
                "strict/stable",
            ],
        ]

    @pytest.mark.parametrize(
        "snap_name_with_channel",
        [
            "fake-snap@strict/stable",
            "fake-snap/strict/stable",
        ],
    )
    def test_install_non_classic_new_separator(
        self, fake_snapd, fake_snap_command, snap_name_with_channel
    ):
        fake_snapd.find_result = [
            {"fake-snap": {"channels": {"strict/stable": {"confinement": "strict"}}}}
        ]

        snap_pkg = snaps.SnapPackage(snap_name_with_channel)
        snap_pkg.install()
        assert fake_snap_command.calls == [
            [
                "snap",
                "install",
                "fake-snap",
                "--channel",
                "strict/stable",
            ],
        ]

    def test_install_classic_not_on_channel(self, fake_snapd, fake_snap_command):
        fake_snapd.find_result = [{"fake-snap": {"channels": {}}}]

        snap_pkg = snaps.SnapPackage("fake-snap/classic/stable")
        snap_pkg.install()
        assert fake_snap_command.calls == [
            [
                "snap",
                "install",
                "fake-snap",
                "--channel",
                "classic/stable",
            ],
        ]

    def test_install_branch(self, fake_snap_command):
        snap_pkg = snaps.SnapPackage("fake-snap/strict/stable/branch")
        snap_pkg.install()
        assert fake_snap_command.calls == [
            [
                "snap",
                "install",
                "fake-snap",
                "--channel",
                "strict/stable/branch",
            ],
        ]

    def test_install_logged_in(self, fake_snapd, fake_snap_command):
        fake_snapd.find_result = [
            {"fake-snap": {"channels": {"strict/stable": {"confinement": "strict"}}}}
        ]

        fake_snap_command.login("user@email.com")
        snap_pkg = snaps.SnapPackage("fake-snap/strict/stable")
        snap_pkg.install()
        assert fake_snap_command.calls == [
            ["snap", "install", "fake-snap", "--channel", "strict/stable"],
        ]

    def test_install_fails(self, fake_snapd, fake_snap_command):
        fake_snap_command.install_success = False
        fake_snap_command.install_stderr = b"snap install failed\n"
        snap_pkg = snaps.SnapPackage("fake-snap/strict/stable")
        with pytest.raises(errors.SnapInstallError) as raised:
            snap_pkg.install()
        assert raised.value.details == "snap install failed"

    def test_refresh(self, fake_snapd, fake_snap_command):
        fake_snapd.find_result = [
            {"fake-snap": {"channels": {"strict/stable": {"confinement": "strict"}}}}
        ]

        snap_pkg = snaps.SnapPackage("fake-snap/strict/stable")
        snap_pkg.refresh()
        assert fake_snap_command.calls == [
            [
                "snap",
                "refresh",
                "fake-snap",
                "--channel",
                "strict/stable",
            ],
        ]

    def test_refresh_branch(self, fake_snap_command):
        snap_pkg = snaps.SnapPackage("fake-snap/strict/stable/branch")
        snap_pkg.refresh()
        assert fake_snap_command.calls == [
            [
                "snap",
                "refresh",
                "fake-snap",
                "--channel",
                "strict/stable/branch",
            ],
        ]

    def test_download(self, fake_snapd, fake_snap_command):
        fake_snapd.find_result = [
            {"fake-snap": {"channels": {"strict/stable": {"confinement": "strict"}}}}
        ]

        snap_pkg = snaps.SnapPackage("fake-snap")
        snap_pkg.download()
        assert fake_snap_command.calls == [["snap", "download", "fake-snap"]]

    @pytest.mark.parametrize(
        "snap_name_with_channel",
        [
            "fake-snap@strict/stable",
            "fake-snap/strict/stable",
        ],
    )
    def test_download_channel(
        self, fake_snapd, fake_snap_command, snap_name_with_channel
    ):
        fake_snapd.find_result = [
            {"fake-snap": {"channels": {"strict/edge": {"confinement": "strict"}}}}
        ]

        snap_pkg = snaps.SnapPackage(snap_name_with_channel)
        snap_pkg.download()
        assert fake_snap_command.calls == [
            ["snap", "download", "fake-snap", "--channel", "strict/stable"]
        ]

    def test_download_classic(self, fake_snapd, fake_snap_command):
        fake_snapd.find_result = [
            {"fake-snap": {"channels": {"classic/stable": {"confinement": "classic"}}}}
        ]

        snap_pkg = snaps.SnapPackage("fake-snap")
        snap_pkg.download()
        assert fake_snap_command.calls == [["snap", "download", "fake-snap"]]

    @pytest.mark.parametrize(
        "snap_name_with_channel",
        [
            "other-fake-snap@latest/stable",
            "other-fake-snap/latest/stable",
        ],
    )
    def test_download_snaps(
        self, fake_snapd, fake_snap_command, snap_name_with_channel
    ):
        fake_snapd.find_result = [
            {
                "fake-snap": {
                    "snap-id": "fake-snap-id",
                    "channels": {"latest/stable": {"confinement": "strict"}},
                }
            },
            {
                "other-fake-snap": {
                    "snap-id": "other-fake-snap-id",
                    "channels": {"latest/stable": {"confinement": "strict"}},
                }
            },
        ]

        downloaded = snaps.download_snaps(
            snaps_list=["fake-snap", snap_name_with_channel],
            directory=Path("fakedir"),
        )
        assert downloaded == [
            "fake-snap=42",
            "other-fake-snap@latest/stable=42",
        ]
        assert fake_snap_command.calls == [
            ["snap", "download", "fake-snap"],
            [
                "snap",
                "download",
                "other-fake-snap",
                "--channel",
                "latest/stable",
            ],
        ]

    def test_download_snaps_with_invalid(self, fake_snapd, fake_snap_command):
        fake_snapd.find_result = [
            {"fake-snap": {"channels": {"latest/stable": {"confinement": "strict"}}}},
        ]
        fake_snap_command.download_side_effect = [True, False]
        fake_snap_command.download_stderr = b"snap download failed\n"

        with pytest.raises(errors.SnapDownloadError) as raised:
            snaps.download_snaps(
                snaps_list=["fake-snap", "other-invalid"], directory=Path("fakedir")
            )
        assert raised.value.details == "snap download failed"

        assert fake_snap_command.calls == [
            ["snap", "download", "fake-snap"],
            ["snap", "download", "other-invalid"],
        ]

    def test_download_snaps_reads_revision_from_assertion(self, tmp_path):
        assertion = tmp_path / "fake-snap_123.assert"
        assertion.with_suffix(".snap").write_bytes(b"snap")
        assertion.write_text(
            "type: account-key\n"
            "account-id: developer-id\n\n"
            "type: snap-revision\n"
            "snap-id: snap-id\n"
            "snap-revision: 123\n\n"
            "signature\n"
        )

        assert (
            snaps._get_downloaded_snap_revision(
                snap_name="fake-snap", directory=tmp_path
            )
            == "123"
        )

    def test_download_snaps_reads_revision_for_store_snap_id(self, tmp_path):
        assertion = tmp_path / "downloaded_123.assert"
        assertion.with_suffix(".snap").write_bytes(b"snap")
        assertion.write_text(
            "type: snap-revision\n"
            "snap-id: expected-snap-id\n"
            "snap-revision: 123\n\n"
            "signature\n"
        )

        assert (
            snaps._get_downloaded_snap_revision(
                snap_name="fake-snap",
                snap_id="expected-snap-id",
                directory=tmp_path,
            )
            == "123"
        )

    def test_find_downloaded_snap_assertion_requires_matching_snap(self, tmp_path):
        assertion = tmp_path / "fake-snap_123.assert"
        assertion.write_text(
            "type: snap-revision\nsnap-id: snap-id\nsnap-revision: 123\n\nsignature\n"
        )

        with pytest.raises(errors.SnapDownloadError):
            snaps._find_downloaded_snap_assertion(
                snap_name="fake-snap", directory=tmp_path
            )

    def test_download_snaps_uses_assertion_from_current_download(
        self, fake_snapd, fake_snap_command, tmp_path
    ):
        fake_snapd.find_result = [
            {
                "fake-snap": {
                    "snap-id": "fake-snap-id",
                    "channels": {"latest/stable": {"confinement": "strict"}},
                }
            }
        ]
        old_assertion = tmp_path / "fake-snap_41.assert"
        old_assertion.with_suffix(".snap").write_bytes(b"old snap")
        old_assertion.write_text(
            "type: snap-revision\n"
            "snap-id: fake-snap-id\n"
            "snap-revision: 41\n\n"
            "signature\n"
        )

        downloaded = snaps.download_snaps(snaps_list=["fake-snap"], directory=tmp_path)

        assert downloaded == ["fake-snap=42"]

    def test_download_snaps_same_revision_again(
        self, fake_snapd, fake_snap_command, tmp_path
    ):
        fake_snapd.find_result = [
            {
                "fake-snap": {
                    "snap-id": "fake-snap-id",
                    "channels": {"latest/stable": {"confinement": "strict"}},
                }
            }
        ]
        for _ in range(2):
            downloaded = snaps.download_snaps(
                snaps_list=["fake-snap"], directory=tmp_path
            )
            assert downloaded == ["fake-snap=42"]

    def test_download_snaps_matches_channel_with_multiple_existing_revisions(
        self, mocker, tmp_path
    ):
        for revision in (41, 42):
            snap_path = tmp_path / f"fake-snap_{revision}.snap"
            snap_path.write_bytes(b"fake snap")
            (tmp_path / f"fake-snap_{revision}.assert").write_text(
                "type: snap-revision\n"
                "snap-id: fake-snap-id\n"
                f"snap-revision: {revision}\n\n"
                "signature\n"
            )

        def download(cmd, *, cwd, **kwargs):
            revision = "41" if "stable" in cmd else "42"
            snap_path = cwd / f"fake-snap_{revision}.snap"
            snap_path.write_bytes(b"fake snap")
            (cwd / f"fake-snap_{revision}.assert").write_text(
                "type: snap-revision\n"
                "snap-id: fake-snap-id\n"
                f"snap-revision: {revision}\n\n"
                "signature\n"
            )

        mocker.patch("craft_parts.packages.snaps.subprocess.run", side_effect=download)

        downloaded = snaps.download_snaps(
            snaps_list=["fake-snap@stable", "fake-snap@edge"], directory=tmp_path
        )

        assert downloaded == ["fake-snap@stable=41", "fake-snap@edge=42"]

    def test_download_snaps_does_not_query_store_after_download(
        self, fake_snap_command, mocker, tmp_path
    ):
        get_store_snap_info = mocker.patch.object(
            snaps.SnapPackage,
            "get_store_snap_info",
            side_effect=AssertionError("store lookup should not be needed"),
        )

        downloaded = snaps.download_snaps(snaps_list=["fake-snap"], directory=tmp_path)

        assert downloaded == ["fake-snap=42"]
        get_store_snap_info.assert_not_called()

    def test_refresh_to_classic(self, fake_snapd, fake_snap_command):
        fake_snapd.find_result = [
            {"fake-snap": {"channels": {"classic/stable": {"confinement": "classic"}}}}
        ]

        snap_pkg = snaps.SnapPackage("fake-snap/classic/stable")
        snap_pkg.refresh()
        assert fake_snap_command.calls == [
            [
                "snap",
                "refresh",
                "fake-snap",
                "--channel",
                "classic/stable",
                "--classic",
            ],
        ]

    def test_refresh_not_on_channel(self, fake_snapd, fake_snap_command):
        fake_snapd.find_result = [{"fake-snap": {"channels": {}}}]

        snap_pkg = snaps.SnapPackage("fake-snap/classic/stable")
        snap_pkg.refresh()
        assert fake_snap_command.calls == [
            [
                "snap",
                "refresh",
                "fake-snap",
                "--channel",
                "classic/stable",
            ],
        ]

    def test_refresh_logged_in(self, fake_snapd, fake_snap_command):
        fake_snapd.find_result = [
            {"fake-snap": {"channels": {"strict/stable": {"confinement": "strict"}}}}
        ]

        fake_snap_command.login("user@email.com")
        snap_pkg = snaps.SnapPackage("fake-snap/strict/stable")
        snap_pkg.refresh()
        assert fake_snap_command.calls == [
            ["snap", "refresh", "fake-snap", "--channel", "strict/stable"],
        ]

    def test_refresh_fails(self, fake_snapd, fake_snap_command):
        snap_pkg = snaps.SnapPackage("fake-snap/strict/stable")
        fake_snap_command.refresh_success = False
        fake_snap_command.refresh_stderr = b"snap refresh failed\n"
        with pytest.raises(errors.SnapRefreshError) as raised:
            snap_pkg.refresh()
        assert raised.value.details == "snap refresh failed"

    def test_refresh_uses_original_risk_channel(self, fake_snapd, fake_snap_command):
        fake_snapd.find_result = [
            {
                "fake-snap": {
                    "channel": "2.x/stable",
                    "channels": {"2.x/edge": {"confinement": "strict"}},
                }
            }
        ]

        snap_pkg = snaps.SnapPackage("fake-snap@edge")
        snap_pkg.refresh()
        assert fake_snap_command.calls == [
            ["snap", "refresh", "fake-snap", "--channel", "edge"]
        ]

    def test_install_snaps_returns_revision(self, fake_snapd):
        fake_snapd.find_result = [
            {
                "fake-snap": {
                    "channel": "stable",
                    "type": "app",
                    "channels": {"latest/stable": {"confinement": "strict"}},
                }
            }
        ]
        fake_snapd.snaps_result = [
            {
                "name": "fake-snap",
                "channel": "stable",
                "revision": "test-fake-snap-revision",
            }
        ]

        installed_snaps = snaps.install_snaps(["fake-snap"])
        assert installed_snaps == ["fake-snap=test-fake-snap-revision"]

    def test_install_snaps_refreshes_installed_snap_on_channel_change(
        self, fake_snapd, fake_snap_command
    ):
        fake_snapd.find_result = [
            {
                "fake-snap": {
                    "channel": "stable",
                    "type": "app",
                    "channels": {
                        "latest/stable": {"confinement": "strict"},
                        "2.x/stable": {"confinement": "strict"},
                    },
                }
            }
        ]
        fake_snapd.snaps_result = [
            {
                "name": "fake-snap",
                "channel": "2.x/stable",
                "revision": "test-fake-snap-revision",
            }
        ]

        installed_snaps = snaps.install_snaps(["fake-snap@latest/stable"], refresh=True)

        assert fake_snap_command.calls == [
            ["snap", "refresh", "fake-snap", "--channel", "latest/stable"]
        ]
        assert installed_snaps == ["fake-snap=test-fake-snap-revision"]

    def test_install_snaps_does_not_refresh_by_default(
        self, fake_snapd, fake_snap_command
    ):
        fake_snapd.find_result = [
            {
                "fake-snap": {
                    "channel": "stable",
                    "type": "app",
                    "channels": {
                        "latest/stable": {"confinement": "strict"},
                        "latest/candidate": {"confinement": "strict"},
                    },
                }
            }
        ]
        fake_snapd.snaps_result = [
            {
                "name": "fake-snap",
                "channel": "latest/candidate",
                "revision": "test-fake-snap-revision",
            }
        ]

        installed_snaps = snaps.install_snaps(["fake-snap@latest/stable"])

        assert fake_snap_command.calls == []
        assert installed_snaps == ["fake-snap=test-fake-snap-revision"]

    def test_install_snaps_does_not_refresh_local_snap(
        self, fake_snapd, fake_snap_command
    ):
        fake_snapd.find_result = [
            {
                "fake-snap": {
                    "channel": "stable",
                    "type": "app",
                    "channels": {"latest/stable": {"confinement": "strict"}},
                }
            }
        ]
        fake_snapd.snaps_result = [
            {
                "name": "fake-snap",
                "channel": "",
                "revision": "x1",
            }
        ]

        installed_snaps = snaps.install_snaps(["fake-snap@latest/stable"], refresh=True)

        assert fake_snap_command.calls == []
        assert installed_snaps == ["fake-snap=x1"]

    def test_install_snaps_resolves_risk_against_default_track(
        self, fake_snapd, fake_snap_command
    ):
        fake_snapd.find_result = [
            {
                "fake-snap": {
                    "channel": "2.x/stable",
                    "type": "app",
                    "channels": {"2.x/edge": {"confinement": "strict"}},
                }
            }
        ]
        fake_snapd.snaps_result = [
            {
                "name": "fake-snap",
                "channel": "2.x/edge",
                "revision": "test-fake-snap-revision",
            }
        ]

        installed_snaps = snaps.install_snaps(["fake-snap@edge"], refresh=True)

        assert fake_snap_command.calls == []
        assert installed_snaps == ["fake-snap=test-fake-snap-revision"]

    def test_install_snaps_refreshes_risk_against_default_track(
        self, fake_snapd, fake_snap_command
    ):
        fake_snapd.find_result = [
            {
                "fake-snap": {
                    "channel": "2.x/stable",
                    "type": "app",
                    "channels": {"2.x/edge": {"confinement": "strict"}},
                }
            }
        ]
        fake_snapd.snaps_result = [
            {
                "name": "fake-snap",
                "channel": "latest/edge",
                "revision": "test-fake-snap-revision",
            }
        ]

        installed_snaps = snaps.install_snaps(["fake-snap@edge"], refresh=True)

        assert fake_snap_command.calls == [
            ["snap", "refresh", "fake-snap", "--channel", "edge"]
        ]
        assert installed_snaps == ["fake-snap=test-fake-snap-revision"]

    def test_install_snaps_refreshes_installed_snap_to_default_store_channel(
        self, fake_snapd, fake_snap_command
    ):
        fake_snapd.find_result = [
            {
                "fake-snap": {
                    "channel": "stable",
                    "type": "app",
                    "channels": {
                        "latest/stable": {"confinement": "strict"},
                        "2.x/stable": {"confinement": "strict"},
                    },
                }
            }
        ]
        fake_snapd.snaps_result = [
            {
                "name": "fake-snap",
                "channel": "2.x/stable",
                "revision": "test-fake-snap-revision",
            }
        ]

        installed_snaps = snaps.install_snaps(["fake-snap"], refresh=True)

        assert fake_snap_command.calls == [
            ["snap", "refresh", "fake-snap", "--channel", "latest/stable"]
        ]
        assert installed_snaps == ["fake-snap=test-fake-snap-revision"]

    def test_install_snaps_does_not_refresh_when_channel_matches(
        self, fake_snapd, fake_snap_command
    ):
        fake_snapd.find_result = [
            {
                "fake-snap": {
                    "channel": "stable",
                    "type": "app",
                    "channels": {"latest/stable": {"confinement": "strict"}},
                }
            }
        ]
        fake_snapd.snaps_result = [
            {
                "name": "fake-snap",
                "channel": "stable",
                "revision": "test-fake-snap-revision",
            }
        ]

        installed_snaps = snaps.install_snaps(["fake-snap@latest/stable"], refresh=True)

        assert fake_snap_command.calls == []
        assert installed_snaps == ["fake-snap=test-fake-snap-revision"]

    def test_install_snaps_does_not_refresh_when_tracking_channel_matches(
        self, fake_snapd, fake_snap_command
    ):
        fake_snapd.find_result = [
            {
                "fake-snap": {
                    "channel": "stable",
                    "type": "app",
                    "channels": {"latest/stable": {"confinement": "strict"}},
                }
            }
        ]
        fake_snapd.snaps_result = [
            {
                "name": "fake-snap",
                "channel": "",
                "tracking-channel": "latest/stable",
                "revision": "test-fake-snap-revision",
            }
        ]

        installed_snaps = snaps.install_snaps(["fake-snap@latest/stable"], refresh=True)

        assert fake_snap_command.calls == []
        assert installed_snaps == ["fake-snap=test-fake-snap-revision"]

    def test_install_snaps_non_stable_base(self, fake_snapd):
        fake_snapd.find_result = [
            {
                "fake-base-snap": {
                    "channel": "beta",
                    "type": "base",
                    "channels": {"latest/beta": {"confinement": "strict"}},
                }
            }
        ]
        fake_snapd.snaps_result = [
            {
                "name": "fake-base-snap",
                "channel": "beta",
                "revision": "test-fake-base-snap-revision",
            }
        ]

        installed_snaps = snaps.install_snaps(["fake-base-snap"])
        assert installed_snaps == ["fake-base-snap=test-fake-base-snap-revision"]

    def test_install_snaps_store_query_http_error(self, mocker):
        mocker.patch("craft_parts.packages.snaps.time.sleep")
        mocker.patch("craft_parts.packages.snaps._wait_for_snapd_ready")
        response = Response()
        response.status_code = 500
        http_error = exceptions.HTTPError(response=response)
        get_store_snap_info = mocker.patch(
            "craft_parts.packages.snaps._get_store_snap_info",
            side_effect=http_error,
        )

        with pytest.raises(exceptions.HTTPError):
            snaps.install_snaps(["fake-snap"])

        assert get_store_snap_info.call_count == 5


class TestStoreQueryRetries:
    """Store queries through snapd wait for snapd to be ready between retries."""

    @staticmethod
    def _transient_error():
        response = requests.Response()
        response.status_code = 500
        return requests.exceptions.HTTPError(response=response)

    def test_get_store_snap_info_retries_transient_errors(self, mocker):
        """Transient HTTP errors are retried after waiting for snapd."""
        fake_sleep = mocker.patch("craft_parts.packages.snaps.time.sleep")
        fake_wait = mocker.patch("craft_parts.packages.snaps._wait_for_snapd_ready")
        store_info = {"channel": "stable", "type": "app"}
        mocker.patch(
            "craft_parts.packages.snaps._get_store_snap_info",
            side_effect=[self._transient_error(), self._transient_error(), store_info],
        )
        snap_pkg = snaps.SnapPackage("fake-snap")
        assert snap_pkg.get_store_snap_info() == store_info
        assert fake_sleep.call_count == 2
        assert fake_wait.call_count == 2

    def test_get_store_snap_info_gives_up_after_retries(self, mocker):
        """After exhausting all attempts the last error is raised."""
        mocker.patch("craft_parts.packages.snaps.time.sleep")
        fake_wait = mocker.patch("craft_parts.packages.snaps._wait_for_snapd_ready")
        mocker.patch(
            "craft_parts.packages.snaps._get_store_snap_info",
            side_effect=self._transient_error(),
        )
        snap_pkg = snaps.SnapPackage("fake-snap")
        with pytest.raises(requests.exceptions.HTTPError):
            snap_pkg.get_store_snap_info()
        # No wait after the final attempt.
        assert fake_wait.call_count == 4


class TestWaitForSnapdReady:
    WAIT_CMD = ["snap", "wait", "system", "seed.loaded"]

    @staticmethod
    def _not_ready():
        return subprocess.CalledProcessError(
            returncode=1, cmd="snap", stderr=b"daemon is stopping"
        )

    def test_ready(self, mocker):
        fake_run = mocker.patch("craft_parts.packages.snaps.subprocess.run")
        fake_sleep = mocker.patch("craft_parts.packages.snaps.time.sleep")

        snaps._wait_for_snapd_ready()

        assert fake_run.call_count == 1
        assert fake_run.call_args.args[0] == self.WAIT_CMD
        fake_sleep.assert_not_called()

    def test_retries_until_ready(self, mocker):
        fake_run = mocker.patch(
            "craft_parts.packages.snaps.subprocess.run",
            side_effect=[self._not_ready(), self._not_ready(), None],
        )
        fake_sleep = mocker.patch("craft_parts.packages.snaps.time.sleep")

        snaps._wait_for_snapd_ready()

        assert fake_run.call_count == 3
        assert fake_sleep.call_count == 2

    def test_gives_up_after_timeout(self, mocker):
        # Each check of the clock advances it by 4 seconds: attempts at 4, 8, 12.
        clock = iter(range(0, 100, 4))
        mocker.patch(
            "craft_parts.packages.snaps.time.monotonic", side_effect=lambda: next(clock)
        )
        fake_run = mocker.patch(
            "craft_parts.packages.snaps.subprocess.run", side_effect=self._not_ready()
        )
        mocker.patch("craft_parts.packages.snaps.time.sleep")

        snaps._wait_for_snapd_ready(timeout=15)  # does not raise

        assert fake_run.call_count == 3

    def test_gives_up_if_snap_wait_hangs(self, mocker):
        fake_run = mocker.patch(
            "craft_parts.packages.snaps.subprocess.run",
            side_effect=subprocess.TimeoutExpired(cmd="snap", timeout=15),
        )

        snaps._wait_for_snapd_ready(timeout=15)  # does not raise

        assert fake_run.call_count == 1
        assert 0 < fake_run.call_args.kwargs["timeout"] <= 15


class TestInstalledSnaps:
    def test_get_installed_snaps(self, fake_snapd):
        fake_snapd.snaps_result = [
            {"name": "test-snap-1", "revision": "test-snap-1-revision"},
            {"name": "test-snap-2", "revision": "test-snap-2-revision"},
        ]
        installed_snaps = snaps.get_installed_snaps()
        assert installed_snaps == [
            "test-snap-1=test-snap-1-revision",
            "test-snap-2=test-snap-2-revision",
        ]


class TestSnapdNotInstalled:
    def test_get_installed_snaps(self, mocker):
        mocker.patch(
            "craft_parts.packages.snaps.get_snapd_socket_path_template",
            return_value="http+unix://nonexisting",
        )

        installed_snaps = snaps.get_installed_snaps()
        assert installed_snaps == []
