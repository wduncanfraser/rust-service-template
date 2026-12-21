#!/usr/bin/env bash
# Regenerates .sqlx/, the offline cache of query metadata that the sqlx macros check queries against
# when compiling. Builds always use the cache (SQLX_OFFLINE in .cargo/config.toml); this script is
# the only step that needs a live, migrated database.
#
# Usage: scripts/prepare-queries.sh [--check]
#   --check  fail if .sqlx/ is out of date instead of rewriting it (CI)
#
# DATABASE_URL defaults to the compose database (docker compose up db dbmate).
set -euo pipefail
cd "$(dirname "$0")/.."

# sqlx publishes no lockfile since 0.9, so sqlx-cli installs without --locked: pinned to its version only.
scripts/install-tool.sh sqlx-cli sqlx --no-default-features --features postgres,rustls >/dev/null
export DATABASE_URL=${DATABASE_URL:-postgres://todo:todo@localhost:5432/todo}
PATH="$PWD/.tools/bin:$PATH" SQLX_OFFLINE=false cargo sqlx prepare --workspace "$@" -- --all-targets
