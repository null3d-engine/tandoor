# D-0022: First public release and versioning

- Date: 2026-12-26
- Status: accepted

## Decision

The first public release of tandoor is version 0.1.0. The workspace version is
set once in `[workspace.package]` in `Cargo.toml`, and each publishable crate
inherits it. The workspace path dependencies carry the matching version so that
the published crates resolve one another on crates.io.

The release uses two distribution channels:

- **crates.io.** `tandoor-core`, `tandoor-gpu`, `tandoor` and `tandoor-cli`
  publish in that dependency order. `tandoor-parity` stays `publish = false` in
  the workspace.
- **GitHub release archives.** One archive is built for each of
  `aarch64-apple-darwin`, `x86_64-unknown-linux-gnu` and
  `x86_64-pc-windows-msvc`. Each archive contains the `tandoor` binary,
  `LICENSE-APACHE`, `LICENSE-MIT`, `THIRD-PARTY-NOTICES.md`, `README.md` and
  `CHANGELOG.md`. A `SHA256SUMS` file lists every archive.

There are no npm packages. The repository's only npm manifests are the private
documentation and demo-site build.

The release workflow is `.github/workflows/release.yml`. A push of a tag that
matches `v*` builds the three archives, publishes the crates and then creates the
GitHub release. A manual dispatch is a dry run by default: it builds and checks
the archives and checksums on the three runners and keeps them as workflow
artifacts, with no release and no crate publish. A dispatch from a tag with the
dry-run switch off publishes that tag.

Nothing is published before two gates pass on the tagged commit:

- **Every CI job.** The workflow calls `.github/workflows/ci.yml` on the same
  commit: tests, lints, coverage, the encode round trip, the privacy check and
  the documentation check.
- **The release text.** `scripts/check_release.py` refuses a commit that is not
  part of `main`, a tag that differs from the workspace version, a changelog
  without a dated entry for that version, a public page that still marks a value
  as open, and a crate without its licence files or the notices that name it. A
  version on crates.io cannot be replaced, so an unfinished page or a commit
  outside `main` must not reach it.

## Versioning

The release uses semantic versioning. While the version is below 1.0, a minor
version may carry breaking API changes and a patch version carries fixes. The
version changes in `Cargo.toml` and `Cargo.lock` before the tag. The wgpu pin
stays exact (`=30.0.2`, D-0001). `CHANGELOG.md` follows Keep a Changelog, and
each release links its tag.

The install and cargo commands name the current version. A release updates
those commands, the changelog and the version together.

## Publishing and trusted publishing

The crates use crates.io trusted publishing from GitHub Actions. The publish
job grants `id-token: write` and exchanges the GitHub OIDC token for a
short-lived crates.io token through `rust-lang/crates-io-auth-action`. No
long-lived registry token is needed after the first publish.

The first publish of each crate cannot use trusted publishing, because
crates.io trusted publishing cannot create a crate that does not exist yet.
The publish job accepts an optional repository secret `CARGO_REGISTRY_TOKEN`
with the owner's first-publish token. When the secret is present, the job uses
it instead of OIDC; once the crates exist, each crate's trusted publisher names
the repository `null3d-engine/tandoor` and the workflow `release.yml`, and the
secret is removed. The publish loop skips a crate and version that is already
on crates.io, so an owner-run `cargo publish` before the tag also works.

The publish order is `tandoor-core`, `tandoor-gpu`, `tandoor`, `tandoor-cli`;
`cargo publish` waits for each package to appear in the index before the next
one starts.

The GitHub release waits for the crates, so the two channels cannot show
different versions. If the first-publish token is not available when the tag is
pushed, the crates job fails and no release is created. Add the token or publish
the crates by hand, then run the failed jobs again: the publish loop skips what
is already there.

## Reason

The release makes the product installable without a source build, gives the
library crates a stable version, and keeps the published binary and the
measured release binary on the same commit. One version source and versioned
path dependencies keep the four crates consistent. Trusted publishing removes
long-lived registry credentials after the unavoidable manual first publish.

## Consequence

The release preparation lands before the code head is frozen so that the
benchmark and the release archives come from the same 0.1.0 tree. The dry run
proves the archive layout and checksums on the three runner platforms before a
tag exists. It runs the CI jobs too, and lists what is still open in the release
text without failing. The tag, the GitHub release and the crates are
outward-facing steps, so they run after the owner or lead gives the go-ahead.

The install page links the release archive URLs for `v0.1.0`. Verify those
links, the checksum file and `cargo install tandoor-cli --version 0.1.0` after
the tag is pushed, and update the install page at release if a URL changes.
