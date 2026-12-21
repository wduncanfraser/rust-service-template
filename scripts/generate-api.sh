#!/usr/bin/env bash
# Regenerates api/src/generated/ from the bundled spec, api/openapi/todo.yaml.
#
# Installs the openapi-to-rust release pinned in tools/Cargo.toml into .tools/ (once per version), then
# generates from a copy of the spec in which the ProblemDetails schema is renamed to ApiProblem.
# openapi-to-rust 0.26 defines its own ProblemDetails type for request-validation errors, and it
# shadows a spec schema of the same name, so error responses would use the wrong type
# (https://github.com/gpu-cli/openapi-to-rust/issues/140). Schema names never reach the wire, so the
# API is unchanged. Remove the rename once that issue is fixed.
set -euo pipefail
cd "$(dirname "$0")/.."

version=$(sed -nE 's/^openapi-to-rust = "=([^"]+)"$/\1/p' tools/Cargo.toml)
[[ -n "$version" ]] || { echo "No exact openapi-to-rust version in tools/Cargo.toml" >&2; exit 1; }
bin=.tools/bin/openapi-to-rust
if [[ "$("$bin" --version 2>/dev/null)" != "openapi-to-rust $version" ]]; then
  echo "Installing openapi-to-rust $version into .tools/"
  cargo install --locked --quiet openapi-to-rust --version "$version" --root .tools
fi

mkdir -p target/codegen
sed -E \
  -e 's/^    ProblemDetails:$/    ApiProblem:/' \
  -e "s|'#/components/schemas/ProblemDetails'|'#/components/schemas/ApiProblem'|g" \
  api/openapi/todo.yaml > target/codegen/todo.yaml
if grep -n 'ProblemDetails' target/codegen/todo.yaml; then
  echo "ProblemDetails is still in the spec copy: update the rename in $0" >&2
  exit 1
fi

rm -rf api/src/generated
# The generator prints usage tips on success; show its output only on failure.
if ! output=$("$bin" generate --config api/openapi-to-rust.toml 2>&1); then
  echo "$output" >&2
  exit 1
fi
cargo fmt -p todo-api
