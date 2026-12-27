.. meta::
    :description: See the features and bug fixes added in each release of Craft Parts.

Changelog
=========

.. changelog template:

  .. _release-X.Y.Z:

  X.Y.Z (YYYY-MM-DD)
  ------------------

  New features:

  Bug fixes:

  Documentation:

  For a complete list of commits, check out the `X.Y.Z`_ release on GitHub.

.. _release-3.0.0:

3.0.0 (2026-MM-DD)
------------------

New features:

- Stage snap pull assets now include the revision read from the downloaded
  assertion.

- Partitions are now always handled internally. Projects that don't define
  partitions use a single ``default`` partition, so projects with and without
  partitions share the same code path. The ``enable_partitions`` feature flag
  is still accepted. It now only controls the partition-specific environment
  variables, such as ``CRAFT_DEFAULT_STAGE``, and the warning for partition
  names that aren't wrapped in parentheses.

- For projects that don't define partitions, paths in the ``organize``,
  ``stage``, ``prime``, and ``overlay`` keys that start with a directory name in
  parentheses, such as ``(etc)/foo``, are deprecated and produce a warning.
  These paths still work as before, but won't be supported in a future
  version, as names in parentheses are reserved for partitions. The ``(build)``
  and ``(overlay)`` prefixes in the ``organize`` key aren't affected.

- Warn when a part's ``source`` is an absolute path or a relative path that
  leads out of the project directory, as these may not exist in a managed
  build environment.

Bug fixes:

- Track staged and primed files in step state when using ``craftctl default``
  in ``override-stage`` or ``override-prime``. This ensures that downstream
  processing of tracked files (such as ELF patching in Snapcraft and Python
  path handling in Rockcraft) also applies to override parts.

For a complete list of commits, check out the `3.0.0`_ release on GitHub.


.. _release-2.38.3:

2.38.3 (2026-12-03)
-------------------

Bug fixes:

- Operations on the overlay no longer discard generated certificates data (#1830).

For a complete list of commits, check out the `2.38.3`_ release on GitHub.


.. _release-2.38.2:

2.38.2 (2026-11-23)
-------------------

Documentation:

- Fix the "scriptlet" typo in the overlay parameters documentation.

For a complete list of commits, check out the `2.38.2`_ release on GitHub.

.. _release-2.38.1:

2.38.1 (2026-11-18)
-------------------

Bug fixes:

- When a snap store query through snapd fails, wait for snapd to be ready
  before retrying the query. This reduces transient failures to install
  build snaps, such as while snapd is restarting shortly after a build
  instance is created.


For a complete list of commits, check out the `2.38.1`_ release on GitHub.


.. _release-2.38.0:

2.38.0 (2026-11-17)
-------------------

New features:

- Support ``craftctl default`` in ``override-build`` for parts that declare
  ``build-slices``. Other ``craftctl`` commands are not supported.

- If any part declares ``build-slices``, Craft Parts will validate that the
  resulting build environment contains ``/bin/bash``.

- The Python plugin (v2) now rewrites the shebangs of pip-installed console
  scripts to a runtime-valid interpreter path, instead of leaving the
  build-time path that pip embeds. Applications can override the target
  interpreter by subclassing the plugin.

- Changes to a part's ``build-slices`` now invalidate its build step, as the
  value is tracked in the part's build state.

Bug fixes:

- Fail fast when the snap store retries are exhausted while fetching snaps
  declared in ``build-snaps``.

- The Colcon plugin no longer requires the ``colcon`` :vale-ignore:`metapackage`,
  which is unavailable on some Ubuntu releases. The ``python3-colcon-core``
  package provides the executable and verbs the plugin uses.

- Already-installed snaps required to build a part are now refreshed when the
  requested channel changes. This includes snaps declared in ``build-snaps`` and
  snaps supplied by plugins or sources. Risk-only channels are resolved against
  the snap's default track. Application-provided snaps, such as ``chisel`` when
  slices are used, and locally installed snaps without store assertions are left
  untouched if already installed.

- Organizing a directory to a path inside itself, such as ``app: app/app/``,
  now fails with an error instead of silently producing an empty part. Use a
  glob key like ``app/*: app/app/`` to move the contents of ``app`` into
  ``app/app``. If ``app/app`` already exists, the glob behavior merges into it
  instead of nesting it again.

- Stage packages are now marked in the order they are declared, making the
  resolution of alternative dependencies deterministic. For example,
  ``locales-all`` listed before ``postgresql`` is staged without also
  staging ``locales``.

- When using the ``rust-deps`` part to provision the Rust toolchain,
  setting ``rust-channel: "none"`` is no longer required.

- A path-like source that does not exist now raises ``SourceNotFound``
  instead of ``InvalidSourceType`` error.

- Fix a quadratic slowdown when the ``stage`` or ``prime`` keys exclude many
  directories, such as ``-**/__pycache__`` in a large Python environment.

Documentation:

- Group the plugins in the :ref:`plugins` reference by the kind of sources they
  build.

For a complete list of commits, check out the `2.38.0`_ release on GitHub.

.. _release-2.37.3:

2.37.3 (2026-11-10)
-------------------

Bug fixes:

- Pass the host's release to Chisel with ``--release`` when cutting slices, as
  Chisel can no longer infer it on Ubuntu 26.10 and newer, which don't ship
  ``/etc/lsb-release``.

For a complete list of commits, check out the `2.37.3`_ release on GitHub.

.. _release-2.37.2:

2.37.2 (2026-10-08)
-------------------

Bug fixes:

- Fix performance regressions in fileset migration.

For a complete list of commits, check out the `2.37.2`_ release on GitHub.


.. _release-2.35.2:

2.35.2 (2026-10-08)
-------------------

- Fix performance regressions in fileset migration.

For a complete list of commits, check out the `2.35.2`_ release on GitHub.


.. _release-2.37.1:

2.37.1 (2026-09-25)
-------------------

Bug fixes:

- Update a log message about resetting Features from Warning to Debug.

- Installs the chisel snap if any build-slices are declared.

For a complete list of commits, check out the `2.37.1`_ release on GitHub.

.. _release-2.37.0:

2.37.0 (2026-09-23)
-------------------

New features:

- Verify conflicts between namespaced part names during parts validation.

- Update the ``uv``, ``poetry``, and ``npm`` plugins to use native TLS
  certificates.

- Craft Parts now always ignores Ubuntu's phased updates when installing
  build packages or fetching stage packages, so the latest available version
  of each package is used.

- Support for ``build-slices``, where a set of Chisel slices defines the root system
  where the part's Build step is executed.

Bug fixes:

- The ``qmake`` plugin recognizes ``source-subdir`` if the part declares it,
  keeping compatibility in cases where ``qmake-project-file`` was also set.

- Add ``build-environment`` values to the build state to rebuild parts when the
  environment declaration changes.

- The JSON schema for parts now includes the regex pattern for the ``stage``, ``prime``,
  ``build-slices``, and ``stage-slices`` keys.

- Fix a line continuation issue in a ``tar`` call done by the ``npm`` plugin.

- Fix a Permission denied error when accessing a non-existing ``/etc/apt/sources.list``.

- Fix quoting of ``python-packages`` names on the ``python`` plugin v2.

- Fix the schema for paths and slice keys.

Documentation changes:

- Update ``rustc`` and ``cargo`` provisioning in the reference docs for the ``rust`` plugin.

For a complete list of commits, check out the `2.37.0`_ release on GitHub.

.. _release-2.36.0:

2.36.0 (2026-08-31)
-------------------

New features:

- Allow ``stage-snaps`` and ``build-snaps`` to use the ``@`` separator between the
  snap name and channel.

- Allow ``stage-packages`` and ``build-packages`` to use the ``@`` separator
  between a deb package name and its version, in addition to the existing
  ``=`` separator.

- Add ``overlay-recommended-packages`` key to install overlay packages with their
  recommended dependencies.

- The ``colcon`` plugin now passes ``-DBUILD_TESTING=OFF`` to CMake by default,
  disabling test targets that are not useful inside a rock or snap and would
  otherwise pull in large test-only dependencies. Users can opt back in by
  passing ``-DBUILD_TESTING=ON`` in ``colcon-cmake-args``.

- Add a ``stage-slices`` key to declare Chisel slices separately from the
  ``stage-packages`` key.

- Add a ``stage_packages_slice_support`` parameter to the ``LifecycleManager``
  so applications can control whether Chisel slices can be declared in the
  ``stage-packages`` key. Defaults to True for backward compatibility, but new apps
  should set this to False and use the ``stage-slices`` key instead.

- Add the request URL to the error message for package download errors.

- Add part name and resolution to error message for source checksum mismatch.

Bug fixes:

- Generalize the ``PartitionUsageError`` resolution message to cover invalid
  partition usage beyond invalid partition names.

- The Overlay and Build steps of parts that organize content to the overlay
  are executed before these steps in other parts, even when ``after`` is
  used.

- Skip organization when the resolved destination path and the source path
  are the same.
- Refresh the APT cache before marking packages for installation, ensuring
  the correct package versions are resolved.
- Use fork context for chroot operations to fix execution on Python 3.14.
- Check out the commit before updating submodules, preventing errors when
  the submodule state does not match the checked-out commit.
- Preserve package architecture information in primed stage packages.

For a complete list of commits, check out the `2.36.0`_ release on GitHub.

.. _release-2.35.1:

2.35.1 (2026-08-27)
-------------------

Bug fixes:

- (Poetry plugin) Don't install the Poetry export plugin if a ``poetry-deps`` part
  is provided.
- `#1458 <https://github.com/canonical/craft-parts/issues/1458>`_ Build step fails on
  special files
- The Overlay and Build steps of parts that organize content to the overlay
  are executed before these steps in other parts, even when ``after`` is used.
- Fix the ``colcon`` plugin to declare ``make`` and
  ``python3-colcon-recursive-crawl`` as explicit build packages. Both are only
  *recommended* (not depended on) by ``cmake`` and ``colcon`` respectively, so
  they were absent when packages are installed with ``--no-install-recommends``,
  causing builds to fail.
- Set ``DEBIAN_FRONTEND=noninteractive`` in the global execution environment,
  so all steps run non-interactively by default.
- Add git source mutual exclusivity to JSON schema.
- Normalize leading slashes in migration paths, fixing application of permissions
  and ownership in files specified with absolute paths.

For a complete list of commits, check out the `2.35.1`_ release on GitHub.

.. _release-2.34.1:

2.34.1 (2026-07-09)
-------------------

Bug fixes:

- (Poetry plugin) Don't install the Poetry export plugin if a ``poetry-deps`` part
  is provided.

For a complete list of commits, check out the `2.34.1`_ release on GitHub.

.. _release-2.33.1:

2.33.1 (2026-06-17)
-------------------

Bug fixes:

- Always migrate overlay files to Stage and Prime first, even if the part being staged
  or primed also has contents coming from the install directory.

For a complete list of commits, check out the `2.33.1`_ release on GitHub.

.. _release-2.35.0:

2.35.0 (2026-06-17)
-------------------

New features:

- Applications can define default parameters for autoconf and make when subclassing
  the plugins.
- The plus sign is allowed in partition names. More restrictive rules must be
  enforced at application level.

Bug fixes:

- Always migrate overlay files to Stage and Prime first, even if the part being staged
  or primed also has contents coming from the install directory.

For a complete list of commits, check out the `2.35.0`_ release on GitHub.

.. _release-2.34.0:

2.34.0 (2026-06-10)
-------------------

New features:

- Plugins can now define overlay commands.
- Add support for organizing files from the build directory using the ``(build)``
  pseudo-partition.
- Add a ``gradle-use`` plugin for publishing Gradle artifacts to a local Maven
  repository.
- For explicit typing of file system operations, switch to the `pathlib module
  <https://docs.python.org/3/library/pathlib.html>`_. All uses of ``str`` for paths are
  replaced with ``pathlib.Path``. In the public APIs, this change only impacts the
  ``files`` and ``directories`` variables of the ``MigrationState`` class.
- Allow applications to set up build environment variables when creating the
  lifecycle manager.

Bug fixes:

- Reject organize source entries that resolve outside the part install directory.
- Fix edge cases when organizing files to the overlay partition.
- Track ``override-overlay`` changes in part state.
- Wrap streaming request errors for file sources in ``NetworkRequestError``.

For a complete list of commits, check out the `2.34.0`_ release on GitHub.

.. _release-2.33.0:

2.33.0 (2026-04-15)
-------------------

Bug fixes:

- Reverts the feature from :ref:`2.31.0 <release-2.31.0>` allowing parts to organize
  files directly from the build directory.

For a complete list of commits, check out the `2.33.0`_ release on GitHub.

.. _release-2.32.0:

2.32.0 (2026-04-10)
-------------------

New features:

- Add support for parsing
  `Chisel manifests <https://documentation.ubuntu.com/chisel/latest/reference/manifest/>`__
  in core26 bases when filtering stage packages.

For a complete list of commits, check out the `2.32.0`_ release on GitHub.

.. _release-2.31.0:

2.31.0 (2026-04-09)
-------------------

New features:

- Allow parts to organize files directly from the build directory.

Documentation:

- Clarify the compatibility of the :ref:`craft_parts_dotnet_v2_plugin` self-provisioned
  .NET SDK with different Ubuntu releases, with an example of how to override this
  behavior to use a custom user-provided SDK instead.

For a complete list of commits, check out the `2.31.0`_ release on GitHub.

.. _release-2.30.1:

2.30.1 (2026-03-31)
-------------------

Bug fixes:

- Fix the Poetry plugin being unable to call ``poetry export`` on Ubuntu 25.04 or later.
- Accept ``7z`` as a ``source-type``.
- Correctly handle host sources on ``override-overlay`` scripts.

For a complete list of commits, check out the `2.30.1`_ release on GitHub.

.. _release-2.30.0:

2.30.0 (2026-03-18)
-------------------

New features:

- Add support for the ``self-contained`` build attribute for parts using the
  :ref:`craft_parts_npm_plugin`.
- Circular dependency errors now show the actual part processing order,
  making it easier to identify and fix dependency cycles in complex projects.
- Add :ref:`craft_parts_npm_use_plugin` to export npm dependencies to a
  shared local cache for ``self-contained`` builds.
- Add support for the ``override-overlay`` key, which runs a script
  inside a chroot environment during the overlay step.
- The Go-use plugin returns an error if a ``go.mod`` file doesn't exist.
  This prevents the error going unnoticed & appearing at build-time (when the
  module doesn't appear in the Go workspace)
- Add support for copying Apt configuration from the host into the overlay system
  using a new ``use_host_sources`` parameter for the ``LifecycleManager``.

Documentation:

- Update documentation system to Canonical's Sphinx Starter Pack 1.4.0.

Bug fixes:

- Fix ``mark_packages`` failing with ``PackageNotFound`` when versioned packages
  have interdependencies on each other. The method now sets all candidate
  versions before calling ``mark_install``, so the resolver sees the correct
  candidates for all dependencies.
- The Ruby plugin will now build the Ruby source tree in the part's
  build directory instead of the source directory when the
  ``self-contained`` key is true and ``ruby-use-bundler`` key is false.
  This resolves an issue where changes made by an ``override-build``
  script were effectively ignored.

For a complete list of commits, check out the `2.30.0`_ release on GitHub.

.. _release-2.28.1:

2.28.1 (2026-02-25)
-------------------

Bug fixes:

- Setting ``source-commit`` with a full-length commit hash would force a shallow
  clone, regardless of the value of ``source-depth``. Parts will now only pull
  a shallow clone if ``source-depth`` is non-zero.

For a complete list of commits, check out the `2.28.1`_ release on GitHub.


.. _release-2.29.0:

2.29.0 (2026-02-03)
-------------------

New features:

- Add support for mid-step callbacks.
- Add a colcon plugin for building parts that use the colcon build tool. Requires
  core24 or higher.
- Add self-contained support for parts using the Gradle plugin.
- The Gradle daemon is now disabled by default when using the Gradle plugin. You can
  control this behaviour with the new ``gradle-use-daemon`` key.

For a complete list of commits, check out the `2.29.0`_ release on GitHub.

.. _release-2.28.0:

2.28.0 (2026-01-08)
-------------------

New features:

- The entire set of active plugins can now be replaced by using :py:func:`craft_parts.plugins.set_plugin_group`.
  All plugin groups should contain at least the plugins from the :py:data:`craft_parts.plugins.PluginGroup.MINIMAL` group.
- A new :ref:`craft_parts_ruby_plugin` allows convenient building of Ruby projects, including bundling Ruby interpreters.
- The ``uv`` plugin now compiles Python bytecode. Use ``UV_COMPILE_BYTECODE=0`` to disable this feature.

Bug fixes:

- The Maven-use plugin now correctly infers a ``groupId`` when there is a parent pom to
  infer from.
- The ``make clean`` command now deletes ``docs/reference/gen``, which fixes
  documentation builds that break because of outdated and leftover files in that
  directory.

For a complete list of commits, check out the `2.28.0`_ release on GitHub.

.. _release-2.27.0:

2.27.0 (2025-11-28)
-------------------

New features:

- Add new ``jlink-multi-release`` and ``jlink-modules`` keys to the JLink plugin.
- The Meson plugin now calls ``meson setup`` during build.

Bug fixes:

- Shallow clones of git sources are now possible when using ``source-commit`` with
  ``source-depth``.
- Ignored outdated files are now still 'pulled', otherwise git will always consider
  the repository dirty.

For a complete list of commits, check out the `2.27.0`_ release on GitHub.

.. _release-2.26.0:

2.26.0 (2025-10-22)
-------------------

New features:

- Chisel slices can be staged on unmaintained or unstable releases. (Requires
  chisel 1.3.0 or higher.)

Bug fixes:

- Trim down debug logs to make the output more useful when handling numerous
  overlay files.
- Suppress detached HEAD warnings when cloning Git remotes.
- `#1366 <https://github.com/canonical/craft-parts/issues/1366>`_ When organizing a
  file to a directory, detect collisions with existing files in the directory. If a
  collision occurs, an error is produced with a message listing the colliding paths.

For a complete list of commits, check out the `2.26.0`_ release on GitHub.

.. _release-2.25.0:

2.25.0 (2025-10-06)
-------------------

New features:

- Validate that filesystem mounts are ordered in increasing ``mount`` nesting.
  A ``mount`` value cannot be a parent of any preceding ``mount`` values.

Bug fixes:

- When installing packages with ``overlay-packages``, the prepared
  chroot now correctly handles mounts added during installation.

Documentation:

- The Git submodule containing documentation components has been renamed to
  ``sphinx-docs-starter-pack`` to match its parent repository.

  If you're a returning contributor to the project, after you pull the latest commits,
  run the following commands in your local repository to sync the submodule change:

  .. code-block::

      git submodule sync
      git submodule update --init --recursive
      git clean -ffd

For a complete list of commits, check out the `2.25.0`_ release on GitHub.


.. _release-2.24.0:

2.24.0 (2025-09-26)
-------------------

New features:

- Add a new ``PythonPlugin``. This new version is not registered by default and has
  a different set of requirements and behaviors than the default plugin for Python
  projects.

  .. caution::

     This new plugin is experimental and does not currently come with any stability or
     backwards compatibility guarantees.

Bug fixes:

- When partitions are enabled, the default partition name is now added to the
  default prime fileset entry.
- Relative symbolic links produced during the build step are now correctly checked for
  collisions with absolute symbolic links from the overlay during the stage step.

Documentation:

- Add a :ref:`python_v2_plugin` reference.


.. _release-2.23.0:

2.23.0 (2025-09-15)
-------------------

New features:

- Add a new ``LifecycleManager`` creation parameter to control whether parts should have
  a merged ``/usr`` directory scheme in their install directories.

- Add two new build attributes, ``enable-usrmerge`` and ``disable-usrmerge``, to control
  the creation of a merged ``/usr`` directory scheme in a part's install directory.
- The package cache layer can be placed higher in the overlay stack, allowing overlay
  packages to be installed on top of a system created by another part.

Bug fixes:

- The package cache layer is cleaned when an underlying layer is cleaned.

.. _release-2.22.1:

2.22.1 (2025-09-10)
-------------------

Bug fixes:

- The wheel once again includes ``craft_parts_docs``.

.. _release-2.22.0:

2.22.0 (2025-09-09)
-------------------

New features:

- Dynamically detect the repository type used by the operating system. This allows
  parts to use different package managers if the system is changed by a preceding part.

- Parts can now move files to the project's overlay filesystem with the ``organize``
  key. This is done by prefixing the file's destination path with the ``(overlay)``
  pseudo-partition. To make use of this feature, the project must support both overlays
  and partitions.

Bug fixes:

- The ``organize`` key now works with character and block device nodes.

Documentation:
- The Autotools plugin now supports the ``disable-parallel`` key.

For a complete list of commits, check out the `2.22.0`_ release on GitHub.

.. _release-2.21.0:

2.21.0 (2025-08-29)
-------------------

New features:

- Previously, when the Maven-use plugin updated ``pom.xml`` for self-contained projects,
  it wouldn't reliably find the correct dependency versions on the host. It could
  unpredictably declare the wrong package version, or select a vastly different version
  despite a similar one being available.

  With Craft Parts 2.21.0, the plugin now deterministically detects and matches the
  dependency versions available on the host, aligning with how Maven normally behaves.
  This change makes the plugin a drop-in replacement for Maven in private networks.

- Add support for nested project variables, which can be referenced with
  craftctl using dot notation. For example, ``craftctl set var.subvar=foo`` sets the
  nested project variable ``var.subvar`` to ``foo``.

- Previously, all project variables had to be set by the same part. Now, each project
  variable can be set by a different part.

Bug fixes:

- `#1007 <https://github.com/canonical/craft-parts/issues/1007>`_ When wild cards
  were used in an ``organize`` source path, an error would occur if files mapped to
  themselves. These cases are now ignored.
- Set the right directory permissions so that APT no longer emits a warning when
  downloading to the stage package cache.

For a complete list of commits, check out the `2.21.0`_ release on GitHub.

.. _release 2.20.1:

2.20.1 (2025-08-20)
-------------------

Bug fixes:

- `#1207 <https://github.com/canonical/craft-parts/issues/1207>`_ Overlay directory is
  not removed on a clean

For a complete list of commits, check out the `2.20.1`_ release on GitHub.

.. _release 2.20.0:

2.20.0 (2025-08-04)
-------------------

New features:

- The jlink plugin now has a ``jlink-extra-modules`` parameter to add additional
  modules to OpenJDK image.

Bug fixes:

- Files and directories produced during the build step are now correctly checked for
  collisions with overlay contents during the staging step. Conflicts can be resolved
  with the :ref:`stage <reference-part-properties-stage>` and
  :ref:`overlay <reference-part-properties-overlay>` keys.
- When content is staged to partitions from the overlay of the default partition,
  properly ignore content already migrated.

Documentation:

- Add a reference page for the :ref:`craft_parts_maven_use_plugin`.
- Add an explanation of how hidden files are handled in :ref:`filesets_explanation`.
- Remove all intralinking in the ``PartSpec`` model's docstrings. This allows
  downstream apps that consume these docstrings to provide their own internal
  references.

For a complete list of commits, check out the `2.20.0`_ release on GitHub.

.. _release-2.19.0:

2.19.0 (2025-07-24)
-------------------

New features:

- When the default partition is aliased, create symlinks in the ``partitions``
  directory to the lifecycle directories in the working directory. The links are
  intended to help users during debugging. For example,
  ``/root/partitions/<partition-id>/stage`` in the container filesystem is linked
  to ``/root/stage``.

Bug fixes:

- The ``--recurse-submodules`` link in the ``source-submodules`` docstring
  no longer produces a linkcheck error.
- ``CRAFT_DEFAULT_*`` environment variables are set when the default partition
  is aliased.

For a complete list of commits, check out the `2.19.0`_ release on GitHub.

.. _release-2.18.0:

2.18.0 (2025-07-14)
-------------------

New features:

- Add the ``get_prime_state_timestamp`` method to the
  :doc:`lifecycle manager </reference/lifecycle_manager>`. This method provides
  the timestamp at which the prime directory was last modified.

Bug fixes:

- Properly apply top-level whiteout opaque directory files (``.wh..wh..opq``) when
  staging content.
- Partitions other than the default one are not applied on a base layer, so remove
  all whiteout files in them.

For a complete list of commits, check out the `2.18.0`_ release on GitHub.

.. _release-2.17.0:

2.17.0 (2025-07-11)
-------------------

New features:

- The maven-use plugin now processes Maven artifacts placed in the source's top-level
  ``maven-use`` directory.
- Add support for multi-module Maven projects with the Maven or maven-use plugin.

Documentation:

- Remove all intralinking in common docs. This prevents issues where downstream apps
  that reuse these docs run into page dependency issues when a linked doc isn't
  published.
- Remove instances of "Craft Parts" in common docs and replace with substitution strings
  where appropriate.

.. _release-2.16.0:

2.16.0 (2025-07-04)
-------------------

New features:

- Add the ``self-contained`` build attribute, which constrains a part's build to the
  local build environment. This attribute requires explicit plugin support and can
  currently be declared for parts using the Maven and Maven-use plugins.
- Add methods to let MavenPlugin subclasses extend the default behavior of the plugin.
- Accept a custom name as the first partition in the partition list provided
  to the lifecycle, and use it to name the default partition.

Bug fixes:

- With the maven-use plugin in Craft Parts, fix versioning errors caused by native Maven
  plugins when the project indirectly depends on one.
- Don't expose :class:`~craft_parts.FilesystemMount` or its related classes and
  functions in the top-level module. It is unused outside of Craft Parts and adds
  ~150-200ms to the import time of downstream applications.

Documentation:

- Update the documentation on part properties using pydantic-kitbash.

For a complete list of commits, check out the `2.16.0`_ release on GitHub.

.. _release-2.15.0:

2.15.0 (2025-07-02)
-------------------

New features:

- Make the error message more detailed and traceable when the maven-use plugin
  encounters invalid XML in the software's ``pom.xml`` file.
- Add support for the ``parent`` tag on a ``pom.xml`` file with the maven-use
  plugin.

Bug fixes:

- With the maven-use plugin, don't raise errors if dependency versions aren't specified
  in the software's ``pom.xml`` file.
- With the maven-use plugin, don't create ``pom.xml`` files with duplicate
  ``<distributionManagement>`` tags.
- Fix content migration when using :class:`~craft_parts.FilesystemMount` during the
  prime step. Instead of relying on the content of the overlay, gather the list of
  files and directories from the stage directory and the state of the stage
  migration.

For a complete list of commits, check out the `2.15.0`_ release on GitHub.

Documentation:

- Document the updated and rewritten ``PartSpec`` model in the
  :ref:`reference-part-properties` reference.

.. _release-2.14.0:

2.14.0 (2025-06-20)
-------------------

New features:

- Use the default :class:`~craft_parts.FilesystemMount` to distribute content
  between partitions when migrating content from the overlay.
- Track migrated content per partition in the default state file via a new
  ``partitions_contents`` field in :class:`~craft_parts.MigrationState`.
- Support source types that list snaps as requirements.

Bug fixes:

- Rely on the migrated content tracked per partition in state files to properly
  clean shared areas (stage and prime directories) in partitions. Also make sure
  to account for content coming from the overlay.

Documentation:

- Update the contribution guidelines and move them to ``CONTRIBUTING.md``.

2.14.0 includes changes from the 2.10.1 release.

For a complete list of commits, check out the `2.14.0`_ release on GitHub.

.. _release-2.10.1:

2.10.1 (2025-06-18)
-------------------

Documentation:

- Document the fields in the ``PartSpec`` and ``Permissions`` models.

For a complete list of commits, check out the `2.10.1`_ release on GitHub.

.. _release-2.13.0:

2.13.0 (2025-06-18)
-------------------

New features:

- Add the maven-use plugin.

Documentation:

- Expand the :ref:`uv plugin reference <craft_parts_uv_plugin>`
  to include more details on how to install uv.

For a complete list of commits, check out the `2.13.0`_ release on GitHub.

.. _release-2.12.0:

2.12.0 (2025-06-06)
-------------------

New features:

- Add a :class:`~craft_parts.FilesystemMount` model and a ``filesystem_mounts``
  parameter to the :doc:`/reference/lifecycle_manager`. A future release will use
  filesystem mounts to distribute content between partitions when migrating from the
  overlay step.

For a complete list of commits, check out the `2.12.0`_ release on GitHub.

.. _release-2.11.0:

2.11.0 (2025-06-04)
-------------------

New features:

- Add the :ref:`craft_parts_dotnet_v2_plugin`.
- The :ref:`craft_parts_go_use_plugin` uses the ``backstage`` directory.

Documentation:

- Move :ref:`how-to-use-parts` out of the common directory.

For a complete list of commits, check out the `2.11.0`_ release on GitHub.

.. _release-2.10.0:

2.10.0 (2025-05-06)
-------------------

Documentation:

- Revise the :doc:`craftctl how-to guide
  </common/craft-parts/how-to/customise-the-build-with-craftctl>` to better reflect how
  it can be used to override parts in apps.

For a complete list of commits, check out the `2.10.0`_ release on GitHub.

.. _release-2.4.4:

2.4.4 (2025-05-01)
------------------

Bug fixes:

- Fix the uv plugin breaking with uv 0.7

For a complete list of commits, check out the `2.4.4`_ release on GitHub.

.. _release-2.9.1:

2.9.1 (2025-05-01)
------------------

Bug fixes:

- Update the uv plugin to work with uv 0.7.0 and up.

For a complete list of commits, check out the `2.9.1`_ release on GitHub.

.. _release-2.9.0:

2.9.0 (2025-04-28)
------------------

New features:

- Add a :ref:`Gradle plugin <craft_parts_gradle_plugin>`.
- Add ``backstage`` and ``part/export`` directories for plugin use.

Documentation:

- Fix an issue where the documentation was hosting pages at URLs that contained the
  ``.html`` extension. This regression was causing links to the site to break.

For a complete list of commits, check out the `2.9.0`_ release on GitHub.

.. _release-2.8.0:

2.8.0 (2025-04-10)
-------------------

New features:

- With the new ``maven-use-wrapper`` key in the Maven plugin, you can enable
  your project's ``mvnw`` wrapper script.
- Add a :ref:`cargo-use plugin<craft_parts_cargo_use_plugin>` that creates
  a local Cargo registry for :ref:`rust plugin<craft_parts_rust_plugin>`.

.. _release-2.7.1:

2.7.1 (2025-05-01)
------------------

Bug fixes:

- Fix the uv plugin breaking with uv 0.7

For a complete list of commits, check out the `2.7.1`_ release on GitHub.

.. _release-2.7.0:

2.7.0 (2025-03-18)
------------------

New features:

- Previously, ``source-commit`` could only accept full length (40 character)
  hashes. Now, ``source-commit`` can accept short hashes.
- Allow usage of the overlay and partitions features simultaneously.

Bug fixes:

- Fix the default behavior of the :ref:`jlink plugin <craft_parts_jlink_plugin>`
  only finding JAR files in the top-level directory. It now searches all
  subdirectories too.

.. note::

    2.7.0 includes changes from the 2.4.3 release.

.. _release-2.4.3:

2.4.3 (2025-03-11)
------------------

Bug fixes:

- Address race condition when collecting subprocess output.
- Update jinja2 dependency to address CVE-2025-27516

For a complete list of commits, check out the `2.4.3`_ release on GitHub.

.. _release-2.4.2:

2.4.2 (2025-03-04)
------------------

Bug fixes:

- Allow for a non-specific system Python interpreter when using the
  :ref:`uv plugin<craft_parts_uv_plugin>`.

For a complete list of commits, check out the `2.4.2`_ release on GitHub.

.. _release-2.6.2:

2.6.2 (2025-02-20)
------------------

Bug fixes:

- Fix handling and propagation of Python plugin error messages.

.. _release-2.6.1:

2.6.1 (2025-02-12)
------------------

Bug fixes:

- Fix CPATH variable scope in the :ref:`jlink plugin<craft_parts_jlink_plugin>`.
- Fix ``jdeps`` parameter ordering in the :ref:`jlink plugin<craft_parts_jlink_plugin>`.

.. _release-2.3.1:

2.3.1 (2025-02-07)
------------------

Bug fixes:

- Allow for a non-specific system Python interpreter when using the
  :ref:`uv plugin<craft_parts_uv_plugin>`.

For a complete list of commits, check out the `2.3.1`_ release on GitHub.

.. _release-2.6.0:

2.6.0 (2025-02-06)
------------------

New features:

- Partition names can include slashes.

Bug fixes:

- Allow for a non-specific system Python interpreter when using the
  :ref:`uv plugin<craft_parts_uv_plugin>`.

.. _release-2.5.0:

2.5.0 (2025-01-30)
------------------

New features:

- Add the :ref:`jlink plugin<craft_parts_jlink_plugin>` for setting up
  Java runtime.

.. _release-2.4.1:

2.4.1 (2025-01-24)
------------------

Bug fixes:

- Preserve the ``pcfiledir`` tag in ``pkgconfig`` files.

Documentation:

- Reorganise and improve the :ref:`craft_parts_step_execution_environment`
  reference, including example values and documentation of additional
  environment variables.

.. _release-2.4.0:

2.4.0 (2025-01-23)
------------------

New features:

- Add new PartSpec property ``source-channel``.

Bug fixes:

- Correctly handle ``source-subdir`` values on the Go-use plugin.

Documentation:

- Add missing links to GitHub releases.

For a complete list of commits, check out the `2.4.0`_ release on GitHub.

.. _release-2.3.0:

2.3.0 (2025-01-20)
------------------

New features:

- Change craftctl communication mechanism to Unix sockets to consolidate
  the ctl server and output stream processing selector loops.
- Get the error output from step scriptlet execution and surface it when
  raising ScriptletRunError.

Bug fixes:

- Make sure the :ref:`uv plugin<craft_parts_uv_plugin>` is re-entrant on
  source changes.

Documentation:

- Correct the Maven plugin docstring to refer to Maven from Go.

For a complete list of commits, check out the `2.3.0`_ release on GitHub.

.. _release-2.2.2:

2.2.2 (2025-01-13)
------------------

Documentation:

- Add a cross-reference target for Poetry external links.

For a complete list of commits, check out the `2.2.2`_ release on GitHub.

.. _release-2.2.1:

2.2.1 (2024-12-19)
------------------

Bug fixes:

- Fix how extras and groups are parsed for the
  :ref:`uv plugin<craft_parts_uv_plugin>`.

For a complete list of commits, check out the `2.2.1`_ release on GitHub.

.. _release-2.2.0:

2.2.0 (2024-12-16)
------------------

New features:

- Add a :ref:`uv plugin<craft_parts_uv_plugin>` for projects that use the `uv
  <https://docs.astral.sh/uv/>`_ build system.
- Add a :ref:`Go-use plugin<craft_parts_go_use_plugin>` for setting up a
  `workspace <https://go.dev/ref/mod#workspaces>`_ for Go modules.
- Add new ``poetry-export-extra-args`` and ``poetry-pip-extra-args`` keys
  to the :ref:`poetry plugin<craft_parts_poetry_plugin>`.
- Add an API for :ref:`registering custom source types
  <how_to_add_a_source_handler>`.
- Prefer ``craft.git`` as the binary to handle git sources, in environments
  where it's available.
- Set ``JAVA_HOME`` environment variable in Java-based plugins. The plugin will
  try to detect the latest available JDK.
- Add a ``part_has_slices`` function to determine if a part has slices in its
  ``stage-packages`` key.
- Add a ``part_has_chisel_as_build_snap`` function to determine if a part
  lists ``chisel`` as a ``build-snap``.
- Add ``chisel`` as a ``build-snap`` if any part has slices and ``chisel``
  isn't already listed as a ``build-snap``.
- Split stdout and stderr from ``subprocess`` calls for better presentation of
  build errors.

Bug fixes:

- Remove redundant ``Captured standard error:`` text from plugin build errors.
- Fix dependency validation for the ``rust`` plugin when a ``rust-deps`` part
  exists.

Documentation:

- Add labels to the :ref:`ant plugin<craft_parts_ant_plugin>` and
  :ref:`maven plugin<craft_parts_maven_plugin>` reference pages.
- Add a link to common part properties from the :ref:`npm
  plugin<craft_parts_npm_plugin>` reference page.

For a complete list of commits, check out the `2.2.0`_ release on GitHub.

.. _release-2.1.4:

2.1.4 (2024-12-04)
------------------

Bug fixes:

- Fix a regression where trying to use the poetry plugin without poetry
  installed on the system would give an error.

For a complete list of commits, check out the `2.1.4`_ release on GitHub.

.. _release-2.1.3:

2.1.3 (2024-11-20)
------------------

Bug fixes:

- Fix an issue where the ``poetry`` plugin would still try to install poetry
  from the package repositories when ``poetry-deps`` was declared as a
  dependency

Documentation:

- Add some missing references in the
  :doc:`Poetry plugin</common/craft-parts/reference/plugins/poetry_plugin>` and
  :doc:`Python plugin</common/craft-parts/reference/plugins/python_plugin>` pages.
- Fix a broken link in the :doc:`Tutorial examples</tutorials/examples>`.

For a complete list of commits, check out the `2.1.3`_ release on GitHub.

.. _release-2.1.2:

2.1.2 (2024-10-04)
------------------

- Replace the dependency on requests-unixsocket with requests-unixsocket2

Bug Fixes:

- Fixed an issue where the ``python`` plugin would fail to build if the part
  had no Python scripts.

Documentation:

- Update the :doc:`Rust
  plugin</common/craft-parts/reference/plugins/rust_plugin>` doc with recent
  changes to the Rust toolchain.

For a complete list of commits, check out the `2.1.2`_ release on GitHub.

.. _release-1.25.3:

1.25.3 (2024-09-27)
-------------------

- Replace requests-unixsocket with requests-unixsocket2
- Bump minimum Python version to 3.8 (required for requests-unixsocket2)

For a complete list of commits, check out the `1.25.3`_ release on GitHub.

.. _release-2.1.1:

2.1.1 (2024-09-13)
------------------

- This release brings the bug fix from ``1.33.1`` into the ``2.1.x`` series.

For a complete list of commits, check out the `2.1.1`_ release on GitHub.

.. _release-1.33.1:

1.33.1 (2024-09-13)
-------------------

- Fix npm plugin to be stateless, allowing lifecycle steps to be
  executed in separate runs.

For a complete list of commits, check out the `1.33.1`_ release on GitHub.

.. _release-2.1.0:

2.1.0 (2024-09-09)
------------------

New features:

- Add a :doc:`Poetry plugin</common/craft-parts/reference/plugins/poetry_plugin>`
  for Python projects that use the `Poetry`_ build system.
- Add a new error message when getting a directory for a non-existent partition.

Bug fixes:

- Fix a regression where numeric part properties could not be parsed.
- Fix a bug where stage-packages tracking would fail when files were organized
  into a non-default partition.

For a complete list of commits, check out the `2.1.0`_ release on GitHub.

.. _release-2.0.0:

2.0.0 (2024-08-08)
------------------

Breaking changes:

- Set minimum Python version to 3.10
- Plugin models are restructured
- Migrate to Pydantic 2
- API uses Debian architecture names rather than Python platform names

New features:

- Plugin models can use Pydantic JSON schema export
- Partition names can include hyphens

Bug fixes:

- Xattrs raise FileNotFoundError when appropriate
- Partition names are more strictly checked.

For a complete list of commits, check out the `2.0.0`_ release on GitHub.

.. _release-1.34.0:

1.34.0 (2024-08-01)
-------------------
- Allow numbers in partitions, partition namespaces, and namespaced partitions.
- Add documentation for chisel and the overlay step
- Improve README onboarding

.. _release-1.33.0:

1.33.0 (2024-07-02)
-------------------

- Add doc slugs for errors during build, linking to plugin docs
- Add docs for partitions

.. _release-1.32.0:

1.32.0 (2024-06-24)
-------------------

- Add support for 7z sources
- Add reference documentation for the qmake plugin
- Improve logging output when fetching packages
- Improve errors for when sources cannot be fetched
- Fix a behavior where apt packages would be fetched when the user was
  not a superuser
- Fix list of ignored packages in core24 bases when fetching stage-packages

.. _release-1.31.0:

1.31.0 (2024-05-16)
-------------------

- Refactor npm plugin
  - npm-node-version option now accepts a NVM-style version identifier
  - Move Node.js download to pull commands
  - Verify SHA256 checksums after node.js download
  - Use new-style npm-install commands if npm version is newer than 8.x
  - Set NODE_ENV to production by default
- New and improved documentation
  - Add go plugin reference
  - Add nil plugin reference
  - Add make plugin reference
  - Add autotools plugin reference
  - Add cmake plugin reference
  - Add scons plugin reference
  - Add ant plugin reference
  - Add dotnet plugin reference
  - Add meson plugin reference
  - Documentation fixes

.. _release-1.30.1:

1.30.1 (2024-06-21)
-------------------

- Fix list of ignored packages in core24 bases when fetching stage-packages

.. _release-1.30.0:

1.30.0 (2024-05-16)
-------------------

- Add support for armv8l
- Add support for unregistering plugins

.. _release-1.29.0:

1.29.0 (2024-03-20)
-------------------

- Add maven plugin documentation
- Add documentation linters
- Rework bundling of shared docs

.. _release-1.28.1:

1.28.1 (2024-03-19)
-------------------

- Fix organize directories

.. _release-1.28.0:

1.28.0 (2024-03-13)
-------------------

- Add namespaced partitions support

.. _release-1.27.0:

1.27.0 (2024-03-07)
-------------------

- Add base layer data to ProjectInfo
- Add qmake plugin
- Add proxy support to ant plugin
- Use rustup snap in the Rust plugin
- Update documentation

.. _release-1.26.2:

1.26.2 (2024-02-07)
-------------------

- Fix default setting in aliased part fields
- Fix proxy setting in ant plugin

.. _release-1.26.1:

1.26.1 (2023-12-13)
-------------------

- Fix chisel slice normalization
- Address sphinx warnings

.. _release-1.26.0:

1.26.0 (2023-11-21)
-------------------

- Documentation updates
- Build system, requirements and CI updates
- Misc unit test fixes and updates

.. _release-1.25.2:

1.25.2 (2023-10-24)
-------------------

- Fix compiler plugin priming in Rust plugin
- Fix redundant channel override in Rust plugin
- Fix validation of part dependency names
- Fix expansion of environment variables

.. _release-1.25.1:

1.25.1 (2023-09-12)
-------------------

- Remove direct dependency to python-apt tarball

.. _release-1.25.0:

1.25.0 (2023-09-08)
-------------------

- Add rustup support to the Rust plugin
- Add the ability to specify ``no-default-features`` for the Rust plugin
- Add the ability to install virtual workspace crates for the Rust plugin
- Add the option to enable LTO for the Rust plugin

.. _release-1.24.1:

1.24.1 (2023-08-25)
-------------------

- Don't write log information in overlays (workaround for `craft-cli
  issue #172`_)

.. _release-1.24.0:

1.24.0 (2023-08-24)
-------------------

- Add support to partitions
- Add lifecycle prologue log messages
- Add build-on/for architecture environment variables
- Add bootstrap parameters to autotools plugin
- Documentation updates

.. _release-1.23.1:

1.23.1 (2023-08-15)
-------------------

- Only load project variables in adopting part

.. _release-1.23.0:

1.23.0 (2023-07-06)
-------------------

- Improve interpreter version detection in the Python plugin
- Fix and improve documentation
- Pin Pydantic to version 1.x

.. _release-1.22.0:

1.22.0 (2023-06-25)
-------------------

- Add helper to query overlay use
- Improve architecture mapping
- Forward unmatched snap source parameters
- Build system updates
- Documentation updates

.. _release-1.21.1:

1.21.1 (2023-06-09)
-------------------

- Revert subdirectory changes in pull and build steps

.. _release-1.21.0:

1.21.0 (2023-05-20)
-------------------

- Add callback to explicitly list base packages
- Add callback to configure overlay package layer

.. _release-1.20.0:

1.20.0 (2023-05-15)
-------------------

- Add initial support for dnf-based distributions
- Add support for pyproject.toml projects in Python plugin
- Improve interpreter detection in Python plugin
- Fix subdirectories in pull and build steps
- Tox and packaging updates
- Documentation updates

.. _release-1.19.8:

1.19.8 (2024-09-24)
-------------------

- Replace requests-unixsocket with requests-unixsocket2
- Bump minimum Python version to 3.8 (required for requests-unixsocket2)

.. _release-1.19.7:

1.19.7 (2023-08-09)
-------------------

- Only load project variables in adopting part

.. _release-1.19.6:

1.19.6 (2023-06-09)
-------------------

- Revert subdirectory changes in pull and build steps

.. _release-1.19.5:

1.19.5 (2023-05-23)
-------------------

- Revert pyproject.toml change (breaks semantic versioning)

.. _release-1.19.4:

1.19.4 (2023-05-19)
-------------------

- Backport support for pyproject.toml projects from 1.20.0
- Backport pull and build steps subdirectories from 1.20.0

.. _release-1.19.3:

1.19.3 (2023-04-30)
-------------------

- Fix plugin properties state in planning phase

.. _release-1.19.2:

1.19.2 (2023-04-24)
-------------------

- Fix ignored files exclusion in local source

.. _release-1.19.1:

1.19.1 (2023-04-18)
-------------------

- Allow git+ssh in git source type
- Loosen pydantic dependency

.. _release-1.19.0:

1.19.0 (2023-03-20)
-------------------

- Initial support for offline plugins
- Initial support for yum and CentOS
- Introduce feature selection, make overlay support optional
- Check if plugin-specific properties are dirty when computing
  lifecycle actions
- Add source handler for rpm packages
- Ignore unreadable files in /etc/apt
- Documentation updates
- OsRelease code cleanup

.. _release-1.18.4:

1.18.4 (2023-03-09)
-------------------

- Make ``chroot /dev mount`` private

.. _release-1.18.3:

1.18.3 (2023-02-27)
-------------------

- Fix pip path in Python plugin

.. _release-1.18.2:

1.18.2 (2023-02-24)
-------------------

- Refactor Python plugin for subclassing

.. _release-1.18.1:

1.18.1 (2023-02-10)
-------------------

- Fix ignore patterns in local sources

.. _release-1.18.0:

1.18.0 (2023-01-19)
-------------------

- Add SCons plugin
- Add Ant plugin
- Add Maven plugin
- Fix lifecycle work directory cleaning
- Make stage package tracking optional
- Improve chisel error handling
- Improve missing local source error message
- Documentation fixes and updates

.. _release-1.17.1:

1.17.1 (2022-11-23)
-------------------

- Allow plus symbol in git url scheme

.. _release-1.17.0:

1.17.0 (2022-11-14)
-------------------

- Fix go plugin mod download in jammy
- Remove hard-coded ubuntu version in chisel call
- Add plain file source handler
- Pass build attributes and state to post-step callback

.. _release-1.16.0:

1.16.0 (2022-10-20)
-------------------

- Add file permission setting
- Take permissions into account when checking file collisions
- Only refresh overlay packages if necessary
- Generate separate environment setup file
- Make changed file list available to plugins

.. _release-1.15.1:

1.15.1 (2022-10-14)
-------------------

- Fix device nodes in overlay base image

.. _release-1.15.0:

1.15.0 (2022-10-11)
-------------------

- Add support to chisel slices
- Add ``go-generate`` key to the go plugin

.. _release-1.14.2:

1.14.2 (2022-09-22)
-------------------

- Fix PyPI release package

.. _release-1.14.1:

1.14.1 (2022-09-21)
-------------------

- Fix stage/prime filter combination

.. _release-1.14.0:

1.14.0 (2022-09-09)
-------------------

- Add API call to validate parts

.. _release-1.13.0:

1.13.0 (2022-09-05)
-------------------

- Add go generate support to go plugin
- Add support for deb sources
- Add source download request timeout
- Remove unnecessary overlay whiteout files

.. _release-1.12.1:

1.12.1 (2022-08-19)
-------------------

- Revert changes to install prefix in cmake plugin to prevent
  stable base incompatibilities

.. _release-1.12.0:

1.12.0 (2022-08-12)
-------------------

- Set install prefix in the cmake plugin
- Fix prefix path in the cmake plugin

.. _release-1.11.0:

1.11.0 (2022-08-12)
-------------------

- Add API call to list registered plugins

.. _release-1.10.2:

1.10.2 (2022-08-03)
-------------------

- Fix git source format error when cloning using depth
- Use host architecture when installing stage packages

.. _release-1.10.1:

1.10.1 (2022-07-29)
-------------------

- Change staged snap pkg-config prefix normalization to be predictable
  regardless of the path used for destructive mode packing

.. _release-1.10.0:

1.10.0 (2022-07-28)
-------------------

- Add plugin class method to check for out of source builds
- Normalize file copy functions signatures
- Fix pkg-config prefix in staged snaps

.. _release-1.9.0:

1.9.0 (2022-07-14)
------------------

- Prevent wildcard symbol conflict in stage and prime filters
- Apt installer changed to collect installed package versions after the
  installation

.. _release-1.8.1:

1.8.1 (2022-07-05)
------------------

- Fix execution of empty scriptlets
- List primed stage packages only if deb stage packages are defined

.. _release-1.8.0:

1.8.0 (2022-06-30)
------------------

- Add list of primed stage packages to prime state
- Add lifecycle manager methods to obtain pull state assets and the list
  of primed stage packages

.. _release-1.7.2:

1.7.2 (2022-06-14)
------------------

- Fix git repository updates
- Fix stage packages removal on build update

.. _release-1.7.1:

1.7.1 (2022-05-21)
------------------

- Fix stdout leak during snap package installation
- Fix plugin validation dependencies

.. _release-1.7.0:

1.7.0 (2022-05-20)
------------------

- Add support for application-defined environment variables
- Add package filter for core22
- Refresh packages list before installing packages
- Expand global variables in parts definition
- Adjust prologue/epilogue callback parameters
- Make plugin options available in plugin environment validator
- Fix readthedocs documentation generation

.. _release-1.6.1:

1.6.1 (2022-05-02)
------------------

- Fix stage package symlink normalization

.. _release-1.6.0:

1.6.0 (2022-04-29)
------------------

- Add zip source handler
- Clean up source provisioning
- Fix project variable setting for skipped parts

.. _release-1.5.1:

1.5.1 (2022-04-25)
------------------

- Fix extra build snaps installation

.. _release-1.5.0:

1.5.0 (2022-04-25)
------------------

- Add rust plugin
- Add npm plugin
- Add project name argument to LifecycleManager and set ``CRAFT_PROJECT_NAME``
- Export symbols needed by application-defined plugins
- Refactor plugin environment validation

.. _release-1.4.2:

1.4.2 (2022-04-01)
------------------

- Fix craftctl error handling
- Fix long recursions in dirty step verification

.. _release-1.4.1:

1.4.1 (2022-03-30)
------------------

- Fix project variable adoption scope

.. _release-1.4.0:

1.4.0 (2022-03-24)
------------------

- Add cmake plugin
- Mount overlays using fuse-overlayfs
- Send execution output to user-specified streams
- Update craftctl commands
- Update step execution environment variables

.. _release-1.3.0:

1.3.0 (2022-03-05)
------------------

- Add meson plugin
- Adjustments in git source tests

.. _release-1.2.0:

1.2.0 (2022-03-01)
------------------

- Make git submodules fetching configurable
- Fix source type specification
- Fix testing in Python 3.10
- Address issues found by linters

.. _release-1.1.2:

1.1.2 (2022-02-07)
------------------

- Do not refresh already installed snaps
- Fix URL in setup.py
- Fix pydantic validation error handling
- Unpin pydantic and pydantic-yaml dependency versions
- Unpin pylint dependency version
- Remove unused requirements files

.. _release-1.1.1:

1.1.1 (2022-01-05)
------------------

- Pin pydantic and pydantic-yaml dependency versions

.. _release-1.1.0:

1.1.0 (2021-12-08)
------------------

- Add support to overlay step
- Use bash as step scriptlet interpreter
- Add plugin environment validation
- Add go plugin
- Add dotnet plugin

.. _release-1.0.4:

1.0.4 (2021-11-10)
------------------

- Declare additional public API names
- Add git source handler

.. _release-1.0.3:

1.0.3 (2021-10-19)
------------------

- Properly declare public API names
- Allow non-snap applications running on non-apt systems to invoke parts
  processing on build providers
- Use Bash as script interpreter instead of /bin/sh to stay compatible
  with Snapcraft V2 plugins

.. _release-1.0.2:

1.0.2 (2021-09-16)
------------------

- Fix local source updates causing removal of build artifacts and new
  files created in ``override-pull``

.. _release-1.0.1:

1.0.1 (2021-09-13)
------------------

- Fix plugin properties test
- Use local copy of mutable source handler ignore patterns
- Use host state for apt cache and remove stage package refresh
- Add information to parts error in CLI tool
- Change CLI tool ``--debug`` option to ``--trace`` to be consistent
  with craft tools


.. _release-1.0.0:

1.0.0 (2021-08-05)
------------------

- Initial release


.. _craft-cli issue #172: https://github.com/canonical/craft-cli/issues/172
.. _Poetry: https://python-poetry.org

.. _3.0.0: https://github.com/canonical/craft-parts/releases/tag/3.0.0
.. _2.38.3: https://github.com/canonical/craft-parts/releases/tag/2.38.3
.. _2.38.2: https://github.com/canonical/craft-parts/releases/tag/2.38.2
.. _2.38.1: https://github.com/canonical/craft-parts/releases/tag/2.38.1
.. _2.38.0: https://github.com/canonical/craft-parts/releases/tag/2.38.0
.. _2.37.3: https://github.com/canonical/craft-parts/releases/tag/2.37.3
.. _2.37.2: https://github.com/canonical/craft-parts/releases/tag/2.37.2
.. _2.37.1: https://github.com/canonical/craft-parts/releases/tag/2.37.1
.. _2.37.0: https://github.com/canonical/craft-parts/releases/tag/2.37.0
.. _2.36.0: https://github.com/canonical/craft-parts/releases/tag/2.36.0
.. _2.35.2: https://github.com/canonical/craft-parts/releases/tag/2.35.2
.. _2.35.1: https://github.com/canonical/craft-parts/releases/tag/2.35.1
.. _2.35.0: https://github.com/canonical/craft-parts/releases/tag/2.35.0
.. _2.34.1: https://github.com/canonical/craft-parts/releases/tag/2.34.1
.. _2.34.0: https://github.com/canonical/craft-parts/releases/tag/2.34.0
.. _2.33.1: https://github.com/canonical/craft-parts/releases/tag/2.33.1
.. _2.33.0: https://github.com/canonical/craft-parts/releases/tag/2.33.0
.. _2.32.0: https://github.com/canonical/craft-parts/releases/tag/2.32.0
.. _2.31.0: https://github.com/canonical/craft-parts/releases/tag/2.31.0
.. _2.30.1: https://github.com/canonical/craft-parts/releases/tag/2.30.1
.. _2.30.0: https://github.com/canonical/craft-parts/releases/tag/2.30.0
.. _2.29.0: https://github.com/canonical/craft-parts/releases/tag/2.29.0
.. _2.28.1: https://github.com/canonical/craft-parts/releases/tag/2.28.1
.. _2.28.0: https://github.com/canonical/craft-parts/releases/tag/2.28.0
.. _2.27.0: https://github.com/canonical/craft-parts/releases/tag/2.27.0
.. _2.26.0: https://github.com/canonical/craft-parts/releases/tag/2.26.0
.. _2.25.0: https://github.com/canonical/craft-parts/releases/tag/2.25.0
.. _2.24.0: https://github.com/canonical/craft-parts/releases/tag/2.24.0
.. _2.23.0: https://github.com/canonical/craft-parts/releases/tag/2.23.0
.. _2.22.1: https://github.com/canonical/craft-parts/releases/tag/2.22.1
.. _2.22.0: https://github.com/canonical/craft-parts/releases/tag/2.22.0
.. _2.21.0: https://github.com/canonical/craft-parts/releases/tag/2.21.0
.. _2.20.1: https://github.com/canonical/craft-parts/releases/tag/2.20.1
.. _2.20.0: https://github.com/canonical/craft-parts/releases/tag/2.20.0
.. _2.19.0: https://github.com/canonical/craft-parts/releases/tag/2.19.0
.. _2.18.0: https://github.com/canonical/craft-parts/releases/tag/2.18.0
.. _2.17.0: https://github.com/canonical/craft-parts/releases/tag/2.17.0
.. _2.16.0: https://github.com/canonical/craft-parts/releases/tag/2.16.0
.. _2.15.0: https://github.com/canonical/craft-parts/releases/tag/2.15.0
.. _2.14.0: https://github.com/canonical/craft-parts/releases/tag/2.14.0
.. _2.13.0: https://github.com/canonical/craft-parts/releases/tag/2.13.0
.. _2.12.0: https://github.com/canonical/craft-parts/releases/tag/2.12.0
.. _2.11.0: https://github.com/canonical/craft-parts/releases/tag/2.11.0
.. _2.10.1: https://github.com/canonical/craft-parts/releases/tag/2.10.1
.. _2.10.0: https://github.com/canonical/craft-parts/releases/tag/2.10.0
.. _2.9.1: https://github.com/canonical/craft-parts/releases/tag/2.9.1
.. _2.9.0: https://github.com/canonical/craft-parts/releases/tag/2.9.0
.. _2.7.1: https://github.com/canonical/craft-parts/releases/tag/2.7.1
.. _2.4.4: https://github.com/canonical/craft-parts/releases/tag/2.4.4
.. _2.4.3: https://github.com/canonical/craft-parts/releases/tag/2.4.3
.. _2.4.2: https://github.com/canonical/craft-parts/releases/tag/2.4.2
.. _2.4.0: https://github.com/canonical/craft-parts/releases/tag/2.4.0
.. _2.3.1: https://github.com/canonical/craft-parts/releases/tag/2.3.1
.. _2.3.0: https://github.com/canonical/craft-parts/releases/tag/2.3.0
.. _2.2.2: https://github.com/canonical/craft-parts/releases/tag/2.2.2
.. _2.2.1: https://github.com/canonical/craft-parts/releases/tag/2.2.1
.. _2.2.0: https://github.com/canonical/craft-parts/releases/tag/2.2.0
.. _2.1.4: https://github.com/canonical/craft-parts/releases/tag/2.1.4
.. _2.1.3: https://github.com/canonical/craft-parts/releases/tag/2.1.3
.. _2.1.2: https://github.com/canonical/craft-parts/releases/tag/2.1.2
.. _2.1.1: https://github.com/canonical/craft-parts/releases/tag/2.1.1
.. _1.25.3: https://github.com/canonical/craft-parts/releases/tag/1.25.3
.. _1.33.1: https://github.com/canonical/craft-parts/releases/tag/1.33.1
.. _2.1.0: https://github.com/canonical/craft-parts/releases/tag/2.1.0
.. _2.0.0: https://github.com/canonical/craft-parts/releases/tag/2.0.0
