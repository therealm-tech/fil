# Contributing

Bug reports and feature requests go to the
[issue tracker](https://github.com/therealm-tech/fil/issues), and vulnerabilities through
[SECURITY.md](SECURITY.md) instead. In short: set up with mise, keep `task lint` and `task test`
green, open a pull request.

## Development setup

Install [mise](https://mise.jdx.dev/installing-mise.html); it installs everything
[`mise.toml`](mise.toml) lists.

```sh
mise trust
```

```sh
mise install
```

```sh
task setup
```

`task setup` installs the git hooks, and deploys the agent skills [`pollen.yaml`](pollen.yaml)
declares into `.claude/skills/` and `.agents/skills/`. To add a skill, declare it in `pollen.yaml`:
[pollen](https://github.com/groupbees/pollen) manages both directories, and git ignores them.

The setup works when `task test` passes. See [README.md](README.md#getting-started) for running
fil. To try a change without touching your own topics, point `FIL_DATABASE` at another file.

## Running the tests

```sh
task test
```

A subset, by name:

```sh
task test -- assigns_the_calling_session
```

The tests need no service: each one gets a SQLite database of its own, and herdr and
herdr-core are mocked.
`task coverage` measures the coverage, and writes an HTML report to `target/llvm-cov/html/`.

Try a change to the herdr backend on a server of its own, never the one you work in: start it with
`herdr --session <name> server`, and point `HERDR_SOCKET_PATH` at its socket. For
herdr-core, set `HC_SESSION` to a name of your own, which gives a separate core.

New behaviour comes with tests, and a fix with a regression test.

## Pre-commit hooks

They must pass before a push. The whole repository:

```sh
task lint
```

One hook of [`.pre-commit-config.yaml`](.pre-commit-config.yaml):

```sh
pre-commit run cargo-clippy --all-files
```

A red hook is a finding: fix it rather than bypass it with `--no-verify` or `SKIP=`, since CI runs
the same hooks. `sqlfluff fix` and `cargo fmt` fix most formatting findings.

## Continuous integration

| Workflow | Purpose | Reproduce locally |
| --- | --- | --- |
| [`quality.yaml`](.github/workflows/quality.yaml) | hooks and tests | `task lint`, `task test` |
| [`build.yaml`](.github/workflows/build.yaml) | the binaries a release ships, and the tests on Windows; not on pull requests, since it takes five runners | `task build`, or `task build:static -- --target x86_64-unknown-linux-musl` on Linux |
| [`release.yaml`](.github/workflows/release.yaml) | publishes a release from a `v*` tag | — |
| [`security.yaml`](.github/workflows/security.yaml) | known vulnerabilities and secrets | `trivy fs --scanners vuln,secret --severity HIGH,CRITICAL --ignore-unfixed --exit-code 1 .` |
| [`renovate.yaml`](.github/workflows/renovate.yaml) | daily dependency pull requests, with the `RENOVATE_TOKEN` secret | — |
| [`coverage.yaml`](.github/workflows/coverage.yaml) | coverage report, not required | `task coverage` |
| [`scorecard.yaml`](.github/workflows/scorecard.yaml) | OpenSSF Scorecard grade, on `main` only | — |

`quality` and `security` must pass before a merge. `security` also runs every day, so it can
fail without a change to the code.

## Submitting a change

- Imperative, lowercase commit subjects, as in `git log --oneline`; the pull request title follows
  the same style.
- A pull request carries one change, with its tests and documentation, and a green CI.
- It has one label among the categories of [`.github/release.yaml`](.github/release.yaml), which
  sorts the release notes, and `breaking` as well when it breaks something.

## Releasing

A maintainer cuts a release from an up-to-date `main`:

```sh
task release -- app --minor
```

It takes a version, or one of `--major`, `--minor` and `--patch`; `--dry-run` only says what it
would do. It bumps `Cargo.toml`, commits, tags, and asks before pushing. The tag makes
[`release.yaml`](.github/workflows/release.yaml) build the binaries, attest them and create the
GitHub release with an SBOM, then publish the crate and the Homebrew formula. A prerelease such as
`1.0.0-rc1` stops at the binaries, kept as artifacts of the run. This script is the only supported
way to release.

The crate goes to [crates.io](https://crates.io/crates/fil) through
[trusted publishing](https://crates.io/docs/trusted-publishing), with no token to store. The trusted
publisher declared there is the repository `therealm-tech/fil`, the workflow `release.yaml` and the
environment `crates-io`, which only accepts `v*` tags.

The formula, written by [`scripts/homebrew-formula.sh`](scripts/homebrew-formula.sh), goes to
[`therealm-tech/homebrew-tap`](https://github.com/therealm-tech/homebrew-tap). A GitHub App allowed
to write there pushes it. The `homebrew` environment, which only accepts `v*` tags, holds its client
ID in the variable `RELEASE_APP_CLIENT_ID` and its private key in the secret
`RELEASE_APP_PRIVATE_KEY`.
