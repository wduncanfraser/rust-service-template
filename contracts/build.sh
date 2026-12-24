#!/usr/bin/env bash
# Bundles contracts/ into one file with the redocly/cli image pinned in compose.yaml.

set -e

project_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." &> /dev/null && pwd)

pushd "$project_dir"

redocly=$(grep -m1 -oE 'redocly/cli:[^[:space:]"]+' compose.yaml)
docker run --rm -v "$PWD":/spec "$redocly" bundle contracts/todo/openapi.yaml -o api/openapi/todo.yaml

popd
