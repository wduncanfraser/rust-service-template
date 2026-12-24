# Continuous integration

`.github/workflows/delivery.yml` runs:

- yamllint, actionlint and the Redocly contract lint;
- the API [breaking-change check](api.md#versioning) against `main`;
- rustfmt and clippy (warnings are errors);
- unit and integration tests in one run with coverage ([cargo-llvm-cov](https://github.com/taiki-e/cargo-llvm-cov);
  the generated API code is left out), uploaded to Codecov (`codecov.yml`; needs a `CODECOV_TOKEN` secret);
- API codegen drift: re-bundle the contracts, regenerate, then `git diff`;
- DB drift: run the migrations image against Postgres (re-dumping `db/schema.sql`), check `.sqlx/` against the
  migrated schema with `cargo sqlx prepare --check`, then `git diff`;
- image pin drift: `scripts/check-image-pins.sh`;
- dependency checks with [cargo-deny](https://github.com/EmbarkStudios/cargo-deny) (`deny.toml`): licences (permissive
  only), banned crates (OpenSSL: TLS is rustls) and sources (crates.io only) as a required check, and RustSec
  advisories in a separate job that isn't required, so a newly published advisory doesn't block unrelated PRs;
- Docker builds of the service and migrations images (layers cached in the GitHub Actions cache), each with a Trivy
  scan.

`required-pr-checks` aggregates the results for branch protection and Mergify. Dependabot covers Cargo (root and
`tools/`), the Rust toolchain, Actions, Docker and compose; it updates `Cargo.lock` in the same PR.

Merges go through a [Mergify](https://mergify.com/) merge queue (`.mergify.yml`): each PR is re-tested against the
latest `main` before it lands. Dependabot PRs that state a patch or minor update queue automatically once green; major
updates, updates without that metadata (such as compose image bumps) and all other PRs are queued with
`@mergifyio queue`. The queue needs the Mergify GitHub App installed on the repository
([GitHub Marketplace](https://github.com/marketplace/mergify)); without it, `.mergify.yml` is inert and PRs merge by
hand.

Container images are pinned in `compose.yaml` and the Dockerfiles, which Dependabot updates (the contract tooling image
`redocly/cli` too, as a `compose.yaml` service under a `tools` profile that `docker compose up` never starts;
`contracts/lint.sh` and `contracts/build.sh` read its tag from there), and copied into integration tests (`tests/`) and
the workflow's `services:`, which it can't see. `scripts/check-image-pins.sh` fails CI (`lint-image-pins`) when a copy's
tag differs. On Dependabot PRs, `.github/workflows/dependabot-fixups.yml` runs it with `--fix` and pushes the result to
the PR branch, so CI tests the new image. It pushes with a token stored as the Dependabot secret `DEPENDABOT_PUSH_TOKEN`
(Settings → Secrets and variables → Dependabot; a fine-grained token with **Contents: read and write** on this repo),
because a push made with the default `GITHUB_TOKEN` doesn't re-run CI. Without the secret the workflow skips with a
warning; run `scripts/check-image-pins.sh --fix` on the PR branch and push instead.
