# Releasing onceover

Pushing a `vX.Y.Z` tag runs tests, builds and tests wheels, verifies the source
distribution, and publishes to PyPI and crates.io. Running the Release workflow
manually builds and checks artifacts without publishing. Release tooling uses
Python 3.11+; the package itself supports Python 3.10+.

## Registry setup

### PyPI

Create a [pending trusted publisher](https://pypi.org/manage/account/publishing/)
with these values:

| Field | Value |
|---|---|
| PyPI project | `onceover` |
| GitHub owner | `fcela` |
| Repository | `onceover` |
| Workflow filename | `release.yml` |
| Environment | `pypi` |

PyPI creates the project on its first successful publication. No PyPI API token
is needed. See the [PyPI instructions](https://docs.pypi.org/trusted-publishers/creating-a-project-through-oidc/).

### crates.io

The Rust crates are published in this order:

1. `onceover-report`
2. `onceover-core`
3. `onceover-deps`
4. `onceover-mines`
5. `onceover`

`onceover-py` is included only in Python distributions.

For the first release, create a crates.io API token authorized to publish the
five crates and add it as the repository Actions secret `CARGO_REGISTRY_TOKEN`:
https://github.com/fcela/onceover/settings/secrets/actions/new. The workflow
uses that token to create the crates. Do not put the token in a file or commit.

After the first release, configure a trusted publisher on each crate's
crates.io settings page: owner `fcela`, repository `onceover`, workflow
`release.yml`, environment `crates-io`. Remove the GitHub token secret and
revoke the bootstrap token; subsequent releases use OIDC automatically.
See [crates.io trusted publishing](https://crates.io/docs/trusted-publishing).

GitHub environments can be configured at
https://github.com/fcela/onceover/settings/environments. Their names must match
the registry configuration exactly.

## Publish a version

1. Set the version in `[workspace.package]` and all five local dependency
   constraints in `Cargo.toml`, `[project]` in `pyproject.toml`, and
   `__version__` in `python/onceover/__init__.py`.
2. Move the release notes. In `docs/book/appendix/release_notes.ipynb`,
   retitle the `Unreleased` section to `## Version X.Y.Z — <tag date>`,
   with the opening line `Version X.Y.Z was tagged and published on
   <tag date>. The main changes since <previous version> follow.`, and
   start a fresh `Unreleased` section above it (`Work merged since
   version X.Y.Z, not yet tagged.`). The date is the planned tag date.
   `python scripts/release.py check` fails until the new version's
   section exists.
3. Review the [packaged agent guide](python/onceover/agent_guide.md) against
   the changes since the previous tag. Update changed workflows, examples, and
   activation rules. Set its review line to `Reviewed for onceover X.Y.Z.`
   after reviewing the text. Keep the guide and capability entry points visible
   in the README, which also supplies the Python package description.
4. Run `cargo check --workspace` to update `Cargo.lock`. Build and install the
   release wheel, run `python scripts/capability_manifest.py` to regenerate the
   manifest, and run `python scripts/release.py check --tag vX.Y.Z` and the test
   suites. The metadata check requires the review line and manifest version to
   match. Wheel CI checks the full manifest against the installed registry and
   runs the packaged guide's hierarchy example.
5. Execute `python scripts/check_notebook.py` and run the
   [scale benchmark](benchmarks/README.md) against the release wheel. Check exact
   key counts and recovery of the relationships in the final columns before
   tagging.
6. Commit, push, and tag the same version:

   ```bash
   git push origin main
   git tag v0.1.0
   git push origin v0.1.0
   ```

   Replace `0.1.0` for subsequent releases. Tags must match the package version.

Both Linux architectures are required: manylinux 2.28 x86_64 and aarch64.
macOS x86_64/aarch64 and Windows x86_64 wheels are also built and tested.
The stable-ABI wheels target CPython 3.10+ and are tested on Python 3.10,
3.13, and 3.15. Free-threaded Python wheels are not included.

The PyPI and crates.io jobs wait for successful checks and all build artifacts.
If a registry upload fails, fix its configuration and rerun failed jobs.
Already published files and crate versions are skipped. Published versions
are immutable; use a new version to change their contents.

## Releasing onceover-kumo

Register a [pending PyPI Trusted Publisher](https://pypi.org/manage/account/publishing/)
for `onceover-kumo`, with GitHub owner `fcela`, repository `onceover`,
workflow filename `kumo.yml`, and environment `pypi-kumo`.

Set the same add-on version in `addons/kumo/pyproject.toml` and
`addons/kumo/Cargo.toml`. Run the **Kumo wheels** workflow against the
release commit to build and smoke-test all five wheels. To exercise CUDA
inference from the wheel's embedded kernels, install it on an NVIDIA machine
and run `ONCEOVER_KUMO_TEST_LIVE=1 ONCEOVER_KUMO_TEST_DEVICE=cuda python -m pytest -q addons/kumo/tests`.
The test loads the same Hugging Face checkpoint as `KumoModel()`. Once
verified, push `kumo-vX.Y.Z` from that commit to publish the wheels to PyPI.
Publish the add-on before the first `onceover` release that declares the
`kumo` extra so `pip install 'onceover[kumo]'` can resolve both packages.
