#!/usr/bin/env bash
# Lints the OpenAPI contracts with the redocly/cli image pinned in compose.yaml. Arguments go to `redocly lint`.

set -e

project_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." &> /dev/null && pwd)

pushd "$project_dir"

redocly=$(grep -m1 -oE 'redocly/cli:[^[:space:]"]+' compose.yaml)
docker run --rm -v "$PWD":/spec "$redocly" lint "$@"

popd
